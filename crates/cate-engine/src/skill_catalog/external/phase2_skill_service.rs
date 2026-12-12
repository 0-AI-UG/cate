use super::*;
use cate_model::AgentProvider;
use cate_test_support::TestRun;
use serde_json::{Value, json};
use std::{fs, path::PathBuf, process::Command};

const SKILL: &str = "cate/cate-cli";
const COMMIT: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const MARKDOWN: &[u8] = b"---\nname: cate-cli\ndescription: Private skill fixture\n---\nbody\n";
const GUIDE: &[u8] = b"guide";

struct Workspace {
    runtime: crate::LocalRuntime,
    _fixture: TestRun,
    root: PathBuf,
    owner: BundledSkills,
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
            .change(cate_protocol::trust_rpc::TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let owner = BundledSkills::open(None).await.unwrap();
        Self {
            runtime,
            _fixture: fixture,
            root,
            owner,
        }
    }

    async fn install(&self, provider: AgentProvider) -> rpc::CatalogSkillInstallation {
        self.owner
            .install_catalog_with(
                &self.runtime.trust(),
                target(provider),
                false,
                |source, registration| async move {
                    assert!(registration.is_none(), "fixture uses the curated source");
                    let prefix = source.path.as_deref().unwrap();
                    let members = [("SKILL.md", MARKDOWN), ("refs/guide.md", GUIDE)];
                    let tree: registered::Tree = serde_json::from_value(json!({
                        "sha": COMMIT,
                        "truncated": false,
                        "tree": members.map(|(name, bytes)| json!({
                            "path": format!("{prefix}/{name}"),
                            "type": "blob",
                            "mode": "100644",
                            "size": bytes.len(),
                            "sha": gix::objs::compute_hash(
                                gix::hash::Kind::Sha1,
                                gix::objs::Kind::Blob,
                                bytes,
                            ).unwrap().to_string(),
                        })),
                    }))
                    .unwrap();
                    let files = fetch_bundle_files(&source, COMMIT, tree, |url, size| {
                        let (_, bytes) = members
                            .into_iter()
                            .find(|(name, _)| url.path().ends_with(&format!("/{prefix}/{name}")))
                            .expect("exact requested raw bundle member");
                        assert_eq!(size, bytes.len());
                        std::future::ready(Ok(bytes.to_vec()))
                    })
                    .await?;
                    Ok(FetchedBundle {
                        commit: COMMIT.into(),
                        files,
                        proves_legacy_path: false,
                    })
                },
            )
            .await
            .unwrap()
    }

    fn git(&self, args: &[&str]) {
        let output = Command::new("/usr/bin/git")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_TERMINAL_PROMPT", "0")
            .current_dir(&self.root)
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "user.name=Cate Fixture",
                "-c",
                "user.email=fixture@example.invalid",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "private git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    async fn stop(self) {
        self.runtime.serve(async {}).await.unwrap();
    }
}

fn target(provider: AgentProvider) -> rpc::CatalogSkillTarget {
    rpc::CatalogSkillTarget {
        id: SKILL.into(),
        provider,
    }
}

#[tokio::test]
async fn a_renamed_catalog_update_retires_the_previous_destination_and_uninstalls_by_receipt() {
    let workspace = Workspace::start().await;
    let provider = AgentProvider::Codex;
    let original = workspace.install(provider).await;
    assert_eq!(original.target.directory, "cate-cli");
    let prior = workspace.root.join(".codex/skills/cate-cli");
    assert_eq!(fs::read(prior.join("SKILL.md")).unwrap(), MARKDOWN);
    let renamed = b"---\nname: renamed-skill\n---\nupdated body\n";

    let result = workspace
        .owner
        .install_catalog_with(
            &workspace.runtime.trust(),
            target(provider),
            true,
            |_, _| {
                std::future::ready(Ok(FetchedBundle {
                    commit: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into(),
                    files: BTreeMap::from([("SKILL.md".into(), renamed.to_vec())]),
                    proves_legacy_path: false,
                }))
            },
        )
        .await
        .expect("update the same catalog identity at its new directory");
    assert_eq!(result.target.id, original.target.id);
    assert_eq!(result.target.directory, "renamed-skill");
    let current = workspace.root.join(".codex/skills/renamed-skill");
    assert!(!prior.exists(), "the old owned destination must be retired");
    assert_eq!(fs::read(current.join("SKILL.md")).unwrap(), renamed);
    assert_eq!(
        workspace
            .owner
            .remove_catalog(&workspace.runtime.trust(), result.target)
            .await
            .unwrap(),
        rpc::BundledSkillRemoval::Removed
    );
    assert!(!current.exists());
    workspace.stop().await;
}

#[tokio::test]
async fn an_install_under_another_directory_replaces_the_managed_copy_and_keeps_edits() {
    let workspace = Workspace::start().await;
    let provider = AgentProvider::Codex;
    workspace.install(provider).await;
    let prior = workspace.root.join(".codex/skills/cate-cli");
    fs::write(prior.join("refs/guide.md"), b"my notes").unwrap();

    let result = workspace
        .owner
        .install_catalog_with(
            &workspace.runtime.trust(),
            target(provider),
            false,
            |_, _| {
                std::future::ready(Ok(FetchedBundle {
                    commit: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into(),
                    files: BTreeMap::from([(
                        "SKILL.md".into(),
                        b"---\nname: renamed-skill\n---\nbody\n".to_vec(),
                    )]),
                    proves_legacy_path: false,
                }))
            },
        )
        .await
        .unwrap();
    assert_eq!(fs::read(prior.join("refs/guide.md")).unwrap(), b"my notes");
    assert!(!prior.join("SKILL.md").exists());
    let managed = workspace
        .runtime
        .trust()
        .write_project_skill(false, |_, writer| {
            mirror::catalog::inventory(&writer, SKILL)
        })
        .await
        .unwrap();
    assert_eq!(
        managed,
        [rpc::CatalogInstallationTarget::External(result.target)]
    );
    workspace.stop().await;
}

#[tokio::test]
async fn catalog_skill_installs_exact_provider_files_and_removes_only_selected_ownership() {
    let workspace = Workspace::start().await;
    let claude = workspace.install(AgentProvider::ClaudeCode).await;
    let codex = workspace.install(AgentProvider::Codex).await;
    for (installation, directory) in [
        (&claude, ".claude/skills/cate-cli"),
        (&codex, ".codex/skills/cate-cli"),
    ] {
        assert!(!installation.reused);
        assert_eq!(installation.entry, format!("{directory}/SKILL.md"));
        assert_eq!(installation.commit, COMMIT);
        let installed = workspace.root.join(directory);
        assert_eq!(fs::read(installed.join("SKILL.md")).unwrap(), MARKDOWN);
        assert_eq!(fs::read(installed.join("refs/guide.md")).unwrap(), GUIDE);
        let ownership: Value =
            serde_json::from_slice(&fs::read(installed.join(SKILL_RECORD)).unwrap()).unwrap();
        assert_eq!(
            ownership,
            json!({
                "format": 1,
                "id": SKILL,
                "provider": installation.target.provider,
                "catalog": {"commit": COMMIT, "directory": "cate-cli"},
                "files": {
                    "SKILL.md": cate_foundation::sha256_hex(MARKDOWN),
                    "refs/guide.md": cate_foundation::sha256_hex(GUIDE),
                },
            })
        );
    }
    let writer = ConfinedFileWriter::open(&workspace.root).unwrap();
    let inventory = || mirror::catalog::inventory(&writer, SKILL).unwrap();
    assert_eq!(
        inventory(),
        [
            rpc::CatalogInstallationTarget::External(claude.target.clone()),
            rpc::CatalogInstallationTarget::External(codex.target.clone()),
        ]
    );
    let removed = workspace
        .owner
        .remove_catalog(&workspace.runtime.trust(), codex.target)
        .await
        .unwrap();
    assert_eq!(removed, rpc::BundledSkillRemoval::Removed);
    assert!(!workspace.root.join(".codex/skills/cate-cli").exists());
    assert_eq!(
        fs::read(workspace.root.join(&claude.entry)).unwrap(),
        MARKDOWN
    );
    assert_eq!(
        inventory(),
        [rpc::CatalogInstallationTarget::External(claude.target)]
    );
    workspace.stop().await;
}

#[tokio::test]
#[ignore = "gap: skill-service-offline-provider-copy"]
async fn unavailable_catalog_source_can_install_from_another_provider_copy() {
    let workspace = Workspace::start().await;
    let claude = workspace.install(AgentProvider::ClaudeCode).await;
    let attempted = workspace
        .owner
        .install_catalog_with(
            &workspace.runtime.trust(),
            target(AgentProvider::Codex),
            false,
            |source, _| async move {
                assert!(source.path.is_some());
                Err(error(
                    RpcErrorCode::Gone,
                    "fixture catalog source is unavailable",
                ))
            },
        )
        .await;
    assert_eq!(
        fs::read(workspace.root.join(claude.entry)).unwrap(),
        MARKDOWN
    );
    let installed = fs::read(workspace.root.join(".codex/skills/cate-cli/SKILL.md")).ok();
    workspace.stop().await;
    assert!(
        attempted.is_ok() && installed.as_deref() == Some(MARKDOWN),
        "another provider's verified catalog files should back an offline install: {attempted:?}"
    );
}

#[tokio::test]
#[ignore = "gap: skill-service-deduplicated-mirror-warning"]
async fn missing_catalog_files_emit_one_warning_without_blocking_healthy_worktree_mirrors() {
    let workspace = Workspace::start().await;
    workspace.git(&["init", "-b", "main"]);
    workspace.git(&["commit", "--allow-empty", "--no-gpg-sign", "-m", "fixture"]);
    let codex = workspace.install(AgentProvider::Codex).await;
    fs::remove_dir_all(workspace.root.join(".codex/skills/cate-cli")).unwrap();
    let worktrees = ["one", "two"].map(|name| {
        let path = workspace._fixture.root().join(name);
        workspace.git(&["worktree", "add", "-b", name, path.to_str().unwrap()]);
        path
    });

    let claude = workspace.install(AgentProvider::ClaudeCode).await;
    for path in worktrees {
        assert_eq!(fs::read(path.join(&claude.entry)).unwrap(), MARKDOWN);
        let directory = path.join(".claude/skills/cate-cli");
        assert_eq!(fs::read(directory.join("refs/guide.md")).unwrap(), GUIDE);
        let mirror: Value =
            serde_json::from_slice(&fs::read(directory.join(mirror::MIRROR_RECORD)).unwrap())
                .unwrap();
        assert_eq!(mirror["skill"]["id"], SKILL);
        assert_eq!(mirror["skill"]["provider"], "claude-code");
        assert!(!path.join(&codex.entry).exists());
    }
    let payload = serde_json::to_value(claude).unwrap();
    workspace.stop().await;
    let warnings = payload["warnings"].as_array();
    assert!(
        matches!(warnings, Some(values) if values.len() == 1
            && values[0].as_str().is_some_and(|warning| warning.contains("cate-cli") && warning.contains("codex"))),
        "successful install should report one missing Codex warning across both worktrees: {payload}"
    );
}
