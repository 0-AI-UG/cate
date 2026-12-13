use super::{BundledSkills, Publication, SKILL_RECORD, mirror, publish_bundle, rpc};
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
        let root = fixture.root().canonicalize().unwrap().join("p");
        fs::create_dir(&root).unwrap();
        let runtime = crate::EngineConfig::new(&root, &fixture.root().join("d"))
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
async fn updating_one_provider_preserves_the_other_bundle_and_seed_intents() {
    let workspace = Workspace::start().await;
    let codex = AgentProvider::Codex;
    let claude = AgentProvider::ClaudeCode;
    let v1 = bundled("v1").await;
    for provider in [codex, claude] {
        let reply = workspace
            .call::<rpc::InstallBundled>(&v1, &target(provider))
            .await;
        assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
    }
    let codex_bundle = bundle_path(&workspace.root, codex, "owned");
    let claude_bundle = bundle_path(&workspace.root, claude, "owned");
    let original_claude = snapshot(&claude_bundle, SKILL_RECORD);
    let intent = |provider: AgentProvider| {
        workspace
            .root
            .join(".cate/bundled-skill-seeds")
            .join(provider.as_str())
            .join("owned")
    };
    let claude_intent = fs::read(intent(claude)).unwrap();
    assert_eq!(claude_intent, b"wanted-v1\n");

    let mut v2 = BundledSkills::open(None).await.unwrap();
    let mut updated_files = files("owned", "v2");
    updated_files.insert("references/guide.md".into(), b"guide".to_vec());
    v2.skills.insert(OWNED.into(), updated_files.clone());
    let reply = workspace
        .call::<rpc::UpdateBundled>(&Arc::new(v2), &target(codex))
        .await;
    let Reply::Ok(result) = reply else {
        panic!("Codex update failed: {reply:?}");
    };
    let result = rpc::UpdateBundled::decode_output(result).unwrap();
    assert_eq!(result.entry, ".codex/skills/owned/SKILL.md");
    assert!(!result.reused);
    let (_, receipt) = snapshot(&codex_bundle, SKILL_RECORD);
    assert_eq!(receipt["id"], OWNED);
    assert_eq!(receipt["provider"], "codex");
    for (member, bytes) in updated_files {
        assert_eq!(fs::read(codex_bundle.join(&member)).unwrap(), bytes);
        assert_eq!(
            receipt["files"][member],
            cate_foundation::sha256_hex(&bytes)
        );
    }
    assert_eq!(snapshot(&claude_bundle, SKILL_RECORD), original_claude);
    assert_eq!(fs::read(intent(claude)).unwrap(), claude_intent);
    assert_eq!(fs::read(intent(codex)).unwrap(), b"wanted-v1\n");
    workspace.runtime.serve(async {}).await.unwrap();
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn an_immutable_skill_keeps_its_bytes_and_receipt_after_failed_update_and_removal() {
    struct ImmutableBundle(PathBuf);

    fn set_flag(path: &Path, flag: &str) {
        let output = Command::new("/usr/bin/chflags")
            .args([flag.as_ref(), path.as_os_str()])
            .output()
            .unwrap();
        assert!(output.status.success(), "{:?}", output.stderr);
    }

    impl Drop for ImmutableBundle {
        fn drop(&mut self) {
            set_flag(&self.0, "nouchg");
        }
    }

    let workspace = Workspace::start().await;
    let provider = AgentProvider::Codex;
    let request = target(provider);
    let v1 = bundled("known good").await;
    let reply = workspace.call::<rpc::InstallBundled>(&v1, &request).await;
    assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
    let directory = bundle_path(&workspace.root, provider, "owned");
    let receipt = directory.join(SKILL_RECORD);
    let before = fs::read(&receipt).unwrap();

    // The parent can stage a replacement, but macOS denies exchanging or
    // moving the immutable bundle itself.
    set_flag(&directory, "uchg");
    let immutable = ImmutableBundle(directory.clone());
    let v2 = bundled("replacement").await;
    for remove in [false, true] {
        let reply = if remove {
            workspace.call::<rpc::RemoveBundled>(&v1, &request).await
        } else {
            workspace.call::<rpc::UpdateBundled>(&v2, &request).await
        };
        assert!(
            matches!(reply, Reply::Error(ref error) if error.code == RpcErrorCode::Internal),
            "{reply:?}"
        );
        assert_eq!(
            fs::read(directory.join("SKILL.md")).unwrap(),
            files("owned", "known good")["SKILL.md"]
        );
        assert_eq!(fs::read(&receipt).unwrap(), before);
        assert_eq!(
            fs::read_dir(directory.parent().unwrap()).unwrap().count(),
            1,
            "the failed operation must retire its staging directory"
        );
    }
    drop(immutable);
    let reply = workspace.call::<rpc::RemoveBundled>(&v1, &request).await;
    let Reply::Ok(result) = reply else {
        panic!("the clean uninstall retry failed: {reply:?}");
    };
    assert_eq!(
        rpc::RemoveBundled::decode_output(result).unwrap(),
        rpc::BundledSkillRemoval::Removed
    );
    assert!(!directory.exists());
    workspace.runtime.serve(async {}).await.unwrap();
}

#[tokio::test]
async fn racing_two_installations_with_seed_intent_preserves_all_records() {
    let workspace = Workspace::start().await;
    let provider = AgentProvider::Codex;
    let target_for = |name| rpc::BundledSkillTarget {
        id: format!("cate/{name}"),
        provider,
    };
    let mut catalog = BundledSkills::open(None).await.unwrap();
    catalog.skills = BTreeMap::from([
        ("cate/first".into(), files("first", "first body")),
        ("cate/second".into(), files("second", "second body")),
    ]);
    let catalog = Arc::new(catalog);
    let first = target_for("first");
    let second = target_for("second");
    let seeded = target_for("bundled");
    let trust = workspace.runtime.trust();
    let (a, b, marker) = tokio::join!(
        workspace.call::<rpc::InstallBundled>(&catalog, &first),
        workspace.call::<rpc::InstallBundled>(&catalog, &second),
        trust.write_project_skill(false, move |_, writer| {
            super::set_intent(&writer, &seeded, super::SeedIntent::Wanted)
        }),
    );
    assert!(matches!(a, Reply::Ok(_)), "{a:?}");
    assert!(matches!(b, Reply::Ok(_)), "{b:?}");
    marker.unwrap();

    let parent = workspace.root.join(".codex/skills");
    assert_eq!(fs::read_dir(&parent).unwrap().count(), 2);
    for (name, body) in [("first", "first body"), ("second", "second body")] {
        let (entry, receipt) = snapshot(&parent.join(name), SKILL_RECORD);
        assert_eq!(entry.as_bytes(), files(name, body)["SKILL.md"]);
        assert_eq!(receipt["id"], target_for(name).id);
        assert_eq!(receipt["provider"], "codex");
        assert_eq!(
            receipt["files"]["SKILL.md"],
            cate_foundation::sha256_hex(entry.as_bytes())
        );
    }
    let intents = workspace.root.join(".cate/bundled-skill-seeds/codex");
    assert_eq!(fs::read_dir(&intents).unwrap().count(), 3);
    for name in ["first", "second", "bundled"] {
        assert_eq!(fs::read(intents.join(name)).unwrap(), b"wanted-v1\n");
    }
    workspace.runtime.serve(async {}).await.unwrap();
}

#[tokio::test]
#[ignore = "gap: skill-update-refuses-edited-retired-resource"]
async fn updating_a_bundle_retires_clean_resources_while_preserving_edited_and_unmanaged_files() {
    let workspace = Workspace::start().await;
    let provider = AgentProvider::Codex;
    let request = target(provider);
    let mut v1 = BundledSkills::open(None).await.unwrap();
    let original = BTreeMap::from([
        ("SKILL.md".into(), files("owned", "v1")["SKILL.md"].clone()),
        ("old.py".into(), b"managed".to_vec()),
        ("edited.py".into(), b"original".to_vec()),
    ]);
    v1.skills.insert(OWNED.into(), original);
    let reply = workspace
        .call::<rpc::InstallBundled>(&Arc::new(v1), &request)
        .await;
    assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
    let directory = bundle_path(&workspace.root, provider, "owned");
    fs::write(directory.join("user.md"), b"my notes").unwrap();
    fs::write(directory.join("edited.py"), b"my edit").unwrap();

    let v2 = bundled("v2").await;
    let reply = workspace.call::<rpc::UpdateBundled>(&v2, &request).await;
    assert_eq!(fs::read(directory.join("user.md")).unwrap(), b"my notes");
    assert_eq!(fs::read(directory.join("edited.py")).unwrap(), b"my edit");
    assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
    let (entry, receipt) = snapshot(&directory, SKILL_RECORD);
    assert_eq!(entry.as_bytes(), files("owned", "v2")["SKILL.md"]);
    assert!(!directory.join("old.py").exists());
    assert!(receipt["files"].get("edited.py").is_none());
    assert!(receipt["files"].get("old.py").is_none());
    workspace.runtime.serve(async {}).await.unwrap();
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
                    Publication::New,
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
                    Publication::updating(update),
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
async fn codex_install_prunes_unknown_targets_from_legacy_manifest() {
    let workspace = Workspace::start().await;
    let manifest = workspace.root.join(".cate/skills.json");
    fs::create_dir_all(manifest.parent().unwrap()).unwrap();
    fs::write(&manifest, serde_json::to_vec(&json!({"skills": [
        {"skillId": "owner/repo/demo", "name": "Demo Skill", "targetId": "antigravity", "path": "/x", "origin": "local"},
        {"skillId": "owner/repo/demo", "name": "Demo Skill", "targetId": "claude-code", "path": "/claude", "origin": "local"},
    ]})).unwrap()).unwrap();
    let provider = AgentProvider::Codex;
    let reply = workspace
        .call::<rpc::InstallBundled>(&bundled("body").await, &target(provider))
        .await;
    assert!(
        matches!(reply, Reply::Ok(_)),
        "Codex installation: {reply:?}"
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
        ["claude-code", "codex"],
        "successful Codex installation should preserve Claude and remove the unknown legacy target"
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

#[tokio::test]
async fn a_reinstall_replaces_edits_and_returns_a_removed_skill_but_keeps_other_files() {
    let workspace = Workspace::start().await;
    let [claude, codex, opencode, pi] = AgentProvider::ALL;
    let request = rpc::ReinstallBundledSkill { id: OWNED.into() };
    let mut v1 = BundledSkills::open(None).await.unwrap();
    let mut original = files("owned", "v1");
    original.insert("old.py".into(), b"managed".to_vec());
    original.insert("edited.py".into(), b"original".to_vec());
    v1.skills.insert(OWNED.into(), original);
    let v1 = Arc::new(v1);
    for provider in [claude, codex] {
        let reply = workspace
            .call::<rpc::InstallBundled>(&v1, &target(provider))
            .await;
        assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
    }
    let reply = workspace
        .call::<rpc::RemoveBundled>(&v1, &target(claude))
        .await;
    assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
    let edited = bundle_path(&workspace.root, codex, "owned");
    fs::write(edited.join("SKILL.md"), b"my skill").unwrap();
    fs::write(edited.join("edited.py"), b"my edit").unwrap();
    fs::write(edited.join("user.md"), b"my notes").unwrap();
    // A folder Cate never managed, with a link at a bundled path.
    let unmanaged = bundle_path(&workspace.root, opencode, "owned");
    fs::create_dir_all(&unmanaged).unwrap();
    let linked = workspace.root.join("linked.md");
    fs::write(&linked, b"elsewhere").unwrap();
    std::os::unix::fs::symlink(&linked, unmanaged.join("SKILL.md")).unwrap();

    let v2 = bundled("v2").await;
    for _ in 0..2 {
        let reply = workspace.call::<rpc::ReinstallBundled>(&v2, &request).await;
        let Reply::Ok(value) = reply else {
            panic!("reinstall failed: {reply:?}");
        };
        let result = rpc::ReinstallBundled::decode_output(value).unwrap();
        assert_eq!(result.installed_targets, 3);
    }
    for provider in [claude, codex, opencode] {
        let path = bundle_path(&workspace.root, provider, "owned");
        let (entry, record) = snapshot(&path, SKILL_RECORD);
        assert_eq!(entry.as_bytes(), files("owned", "v2")["SKILL.md"]);
        assert_eq!(record["files"].as_object().unwrap().len(), 1);
    }
    assert!(!edited.join("old.py").exists());
    assert_eq!(fs::read(edited.join("edited.py")).unwrap(), b"my edit");
    assert_eq!(fs::read(edited.join("user.md")).unwrap(), b"my notes");
    assert_eq!(fs::read(linked).unwrap(), b"elsewhere");
    let unused = bundle_path(&workspace.root, pi, "owned");
    assert!(!unused.ancestors().nth(2).unwrap().exists());

    // The copies are managed again, so the next release reaches them.
    let reply = workspace
        .call::<rpc::UpdateBundled>(&bundled("v3").await, &target(opencode))
        .await;
    assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
    workspace.runtime.serve(async {}).await.unwrap();
}

#[tokio::test]
async fn a_reinstall_needs_trust_a_bundled_skill_and_a_free_destination() {
    let workspace = Workspace::start().await;
    let catalog = bundled("v1").await;
    let call = |id: &str| {
        let request = rpc::ReinstallBundledSkill { id: id.into() };
        let (workspace, catalog) = (&workspace, &catalog);
        async move {
            workspace
                .call::<rpc::ReinstallBundled>(catalog, &request)
                .await
        }
    };
    let code = |reply| match reply {
        Reply::Error(error) => error.code,
        Reply::Ok(value) => panic!("reinstalled: {value}"),
    };
    assert_eq!(code(call("cate/missing").await), RpcErrorCode::Gone);
    assert_eq!(code(call("owned").await), RpcErrorCode::InvalidRequest);

    let trust = workspace.runtime.trust();
    trust
        .write_project_skill(false, |_, writer| {
            publish_bundle(
                &writer,
                "a/owned",
                AgentProvider::Codex,
                "owned",
                Some(COMMIT),
                &files("owned", "theirs"),
                Publication::New,
            )
        })
        .await
        .unwrap();
    assert_eq!(code(call(OWNED).await), RpcErrorCode::Conflict);
    let theirs = bundle_path(&workspace.root, AgentProvider::Codex, "owned").join("SKILL.md");
    assert!(fs::read_to_string(&theirs).unwrap().contains("theirs"));

    trust
        .change(TrustChange {
            expected: trust.current().cursor,
            trusted: false,
        })
        .await
        .unwrap();
    assert_eq!(code(call(OWNED).await), RpcErrorCode::Unauthorized);
    workspace.runtime.serve(async {}).await.unwrap();
}
