use super::{BundledSkills, SKILL_RECORD, mirror, publish_bundle, rpc};
use cate_model::AgentProvider;
use cate_protocol::{Reply, RpcErrorCode, RpcMethod, file_rpc::FilePath, trust_rpc::TrustChange};
use cate_test_support::TestRun;
use cate_transport::RpcRequest;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
};

const OWNED: &str = "cate/owned";
const COMMIT: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

struct Workspace {
    runtime: crate::LocalRuntime,
    root: PathBuf,
    fixture: TestRun,
}

impl Workspace {
    async fn start() -> Self {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap().join("project");
        fs::create_dir(&root).unwrap();
        let runtime = crate::EngineConfig::new(&root, &fixture.root().join("data"))
            .unwrap()
            .start_local_terminals()
            .await
            .unwrap();
        let trust = runtime.trust();
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        Self {
            runtime,
            root,
            fixture,
        }
    }

    async fn call<M: RpcMethod>(&self, catalog: &Arc<BundledSkills>, params: &M::Params) -> Reply {
        catalog
            .call(
                &self.runtime.trust(),
                RpcRequest {
                    id: 1,
                    method: M::SPEC.name,
                    params: serde_json::to_value(params).unwrap(),
                },
            )
            .await
    }
}

fn target(provider: AgentProvider) -> rpc::BundledSkillTarget {
    rpc::BundledSkillTarget {
        id: OWNED.into(),
        provider,
    }
}

fn files(name: &str, body: &str) -> BTreeMap<String, Vec<u8>> {
    BTreeMap::from([(
        "SKILL.md".into(),
        format!("---\nname: {name}\n---\n{body}\n").into_bytes(),
    )])
}

async fn bundled(body: &str) -> Arc<BundledSkills> {
    let mut catalog = BundledSkills::open(None).await.unwrap();
    catalog.skills.insert(OWNED.into(), files("owned", body));
    Arc::new(catalog)
}

fn bundle_path(root: &Path, provider: AgentProvider, name: &str) -> PathBuf {
    root.join(provider.definition().project_skills).join(name)
}

fn snapshot(destination: &Path, record: &str) -> (String, Value) {
    (
        fs::read_to_string(destination.join("SKILL.md")).unwrap(),
        serde_json::from_slice(&fs::read(destination.join(record)).unwrap()).unwrap(),
    )
}

#[tokio::test]
async fn different_catalog_skill_cannot_claim_an_installed_codex_destination() {
    let workspace = Workspace::start().await;
    let trust = workspace.runtime.trust();
    let provider = AgentProvider::Codex;
    assert!(
        trust
            .write_project_skill(false, move |_, writer| {
                publish_bundle(
                    &writer,
                    "a/review",
                    provider,
                    "review",
                    Some(COMMIT),
                    &files("review", "body"),
                    false,
                )
            })
            .await
            .unwrap()
    );
    let destination = bundle_path(&workspace.root, provider, "review");
    let before = snapshot(&destination, SKILL_RECORD);
    assert!(before.0.contains("body"));
    assert_eq!(before.1["id"], "a/review");

    for update in [false, true] {
        let error = trust
            .write_project_skill(false, move |_, writer| {
                publish_bundle(
                    &writer,
                    "b/review",
                    provider,
                    "review",
                    Some(COMMIT),
                    &files("review", "other"),
                    update,
                )
            })
            .await
            .unwrap_err();
        assert_eq!(error.code, RpcErrorCode::Conflict);
        assert_eq!(snapshot(&destination, SKILL_RECORD), before);
        eprintln!(
            "update={update} rejected competing ownership: {}",
            error.message
        );
    }
}

#[tokio::test]
#[ignore = "gap: skill-install-keeps-unknown-legacy-manifest-target"]
async fn grok_install_prunes_unknown_targets_from_legacy_manifest() {
    let workspace = Workspace::start().await;
    let manifest = workspace.root.join(".cate/skills.json");
    fs::create_dir_all(manifest.parent().unwrap()).unwrap();
    fs::write(&manifest, serde_json::to_vec(&json!({"skills": [
        {"skillId": "owner/repo/demo", "name": "Demo Skill", "targetId": "antigravity", "path": "/x", "origin": "local"},
        {"skillId": "owner/repo/demo", "name": "Demo Skill", "targetId": "claude-code", "path": "/claude", "origin": "local"},
    ]})).unwrap()).unwrap();
    let provider = AgentProvider::Grok;
    let reply = workspace
        .call::<rpc::InstallBundled>(&bundled("body").await, &target(provider))
        .await;
    assert!(
        matches!(reply, Reply::Ok(_)),
        "Grok installation: {reply:?}"
    );
    let (body, ownership) = snapshot(
        &bundle_path(&workspace.root, provider, "owned"),
        SKILL_RECORD,
    );
    assert!(body.contains("body"));
    assert_eq!(ownership["id"], OWNED);

    let document: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    let targets: Vec<_> = document["skills"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["targetId"].as_str().unwrap())
        .collect();
    assert_eq!(
        targets,
        ["claude-code", "grok"],
        "successful Grok installation should preserve Claude and remove the unknown legacy target"
    );
}

#[tokio::test]
#[ignore = "gap: skill-install-intent-failure-leaves-updated-bundle"]
async fn failed_skill_intent_publication_preserves_previous_bundle_and_receipt() {
    let workspace = Workspace::start().await;
    let provider = AgentProvider::Codex;
    let target = target(provider);
    let reply = workspace
        .call::<rpc::InstallBundled>(&bundled("v1").await, &target)
        .await;
    assert!(
        matches!(reply, Reply::Ok(_)),
        "initial installation: {reply:?}"
    );
    let destination = bundle_path(&workspace.root, provider, "owned");
    let before = snapshot(&destination, SKILL_RECORD);
    assert!(before.0.contains("v1"));

    let marker = workspace.root.join(".cate/bundled-skill-seeds/codex/owned");
    assert_eq!(fs::read(&marker).unwrap(), b"wanted-v1\n");
    fs::remove_file(&marker).unwrap();
    fs::create_dir(&marker).unwrap();
    let reply = workspace
        .call::<rpc::UpdateBundled>(&bundled("v2").await, &target)
        .await;
    let Reply::Error(error) = reply else {
        panic!("blocked seed-intent update unexpectedly succeeded: {reply:?}");
    };
    assert_eq!(error.code, RpcErrorCode::Conflict);
    assert_eq!(error.message, "skill seeding state could not be verified");
    assert!(marker.is_dir());
    assert_eq!(
        snapshot(&destination, SKILL_RECORD),
        before,
        "failed seed-intent update must preserve the previous bundle and ownership receipt"
    );
}

fn git(root: &Path, arguments: &[&str]) {
    let output = Command::new("/usr/bin/git")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .current_dir(root)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
        ])
        .args(arguments)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {arguments:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

struct ReadOnlyDirectory {
    path: PathBuf,
    permissions: fs::Permissions,
}

impl ReadOnlyDirectory {
    fn set(path: &Path) -> Self {
        let permissions = fs::metadata(path).unwrap().permissions();
        fs::set_permissions(path, fs::Permissions::from_mode(0o500)).unwrap();
        Self {
            path: path.into(),
            permissions,
        }
    }
}

impl Drop for ReadOnlyDirectory {
    fn drop(&mut self) {
        fs::set_permissions(&self.path, self.permissions.clone()).unwrap();
    }
}

#[tokio::test]
#[ignore = "gap: skill-mirror-publication-does-not-roll-back-canonical-root"]
async fn blocked_linked_skill_publication_rolls_back_both_consumer_roots() {
    let workspace = Workspace::start().await;
    git(&workspace.root, &["init", "-q"]);
    fs::write(workspace.root.join("fixture.txt"), b"private fixture\n").unwrap();
    git(&workspace.root, &["add", "--", "fixture.txt"]);
    git(
        &workspace.root,
        &["commit", "-m", "fixture", "--", "fixture.txt"],
    );
    let checkout = workspace
        .fixture
        .root()
        .canonicalize()
        .unwrap()
        .join("mirror-checkout");
    git(
        &workspace.root,
        &[
            "worktree",
            "add",
            "--detach",
            checkout.to_str().unwrap(),
            "HEAD",
        ],
    );

    let provider = AgentProvider::Codex;
    let target = target(provider);
    let sync = rpc::WorktreeSkillRequest {
        registration: FilePath::Utf8("mirror-checkout".into()),
        target: target.clone(),
    };
    let v1 = bundled("v1").await;
    let reply = workspace.call::<rpc::InstallBundled>(&v1, &target).await;
    assert!(
        matches!(reply, Reply::Ok(_)),
        "initial installation: {reply:?}"
    );
    let reply = workspace.call::<rpc::SyncWorktree>(&v1, &sync).await;
    assert!(matches!(reply, Reply::Ok(_)), "initial mirror: {reply:?}");
    let primary = bundle_path(&workspace.root, provider, "owned");
    let mirror = bundle_path(&checkout, provider, "owned");
    let prior_primary = snapshot(&primary, SKILL_RECORD);
    let prior_mirror = snapshot(&mirror, mirror::MIRROR_RECORD);
    assert!(prior_primary.0.contains("v1"));
    assert_eq!(prior_primary.0, prior_mirror.0);

    let parent = mirror.parent().unwrap();
    let _permission_guard = ReadOnlyDirectory::set(parent);
    let denied = fs::create_dir(parent.join("write-denied")).unwrap_err();
    assert_eq!(denied.kind(), std::io::ErrorKind::PermissionDenied);
    let v2 = bundled("v2").await;
    let changed = workspace.call::<rpc::UpdateBundled>(&v2, &target).await;
    assert_eq!(snapshot(&mirror, mirror::MIRROR_RECORD), prior_mirror);
    let after_primary = snapshot(&primary, SKILL_RECORD);
    if matches!(changed, Reply::Ok(_)) {
        let reply = workspace.call::<rpc::SyncWorktree>(&v2, &sync).await;
        let Reply::Error(error) = reply else {
            panic!("explicit reconciliation bypassed the blocked mirror root: {reply:?}");
        };
        assert_eq!(error.code, RpcErrorCode::Internal);
        assert_eq!(error.message, "skill installation could not be verified");
    }
    assert!(
        matches!(changed, Reply::Error(_)) && after_primary == prior_primary,
        "mirror failure must reject the update and preserve both roots; update={changed:?}, canonical before={prior_primary:?}, after={after_primary:?}"
    );
}
