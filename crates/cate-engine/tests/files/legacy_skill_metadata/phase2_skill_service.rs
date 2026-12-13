use super::*;
use cate_protocol::{runtime_rpc, trust_rpc};

const CLI: &str = "---\nname: cate-cli\n---\nprivate CLI bytes\n";
const THEME: &str = "---\nname: cate-theme\n---\nprivate theme bytes\n";

struct SeededWorkspace {
    _fixture: TestRun,
    config: EngineConfig,
    stop: oneshot::Sender<()>,
    task: tokio::task::JoinHandle<()>,
    peer: Peer,
}

impl SeededWorkspace {
    async fn start() -> Self {
        let (fixture, config) = config();
        let config = with_skills(
            &fixture,
            config,
            &[("cate-cli", CLI), ("cate-theme", THEME)],
        );
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let expected = runtime.trust().current().cursor;
        let (stop, task) = serve(runtime);
        let mut peer = Peer::open(&config, Some(69), false).await;
        let setting = |enabled| runtime_rpc::WorkspaceSettingChange {
            key: "cliSkillInstallEnabled".into(),
            value: json!(enabled),
        };
        output::<runtime_rpc::SetWorkspaceSetting>(
            peer.call::<runtime_rpc::SetWorkspaceSetting>(&setting(false))
                .await,
        );
        output::<trust_rpc::Change>(
            peer.call::<trust_rpc::Change>(&TrustChange {
                expected,
                trusted: true,
            })
            .await,
        );
        assert!(!config.runtime.workspace().join(".codex").exists());
        fs::create_dir(config.runtime.workspace().join(".codex")).unwrap();
        output::<runtime_rpc::SetWorkspaceSetting>(
            peer.call::<runtime_rpc::SetWorkspaceSetting>(&setting(true))
                .await,
        );
        Self {
            _fixture: fixture,
            config,
            stop,
            task,
            peer,
        }
    }

    fn root(&self) -> &Path {
        self.config.runtime.workspace()
    }

    async fn ready(&self) {
        timeout(Duration::from_secs(5), async {
            loop {
                if ["cate-cli", "cate-theme"].iter().all(|name| {
                    self.root()
                        .join(format!(".codex/skills/{name}/.cate-skill.json"))
                        .is_file()
                }) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("both Codex bundles must be durably installed");
    }

    async fn stop(self) {
        drop(self.peer);
        self.stop.send(()).unwrap();
        self.task.await.unwrap();
    }
}

#[test]
#[ignore = "gap: skill-service-cate-theme-missing-from-engine-bundle"]
fn the_packaged_catalog_deduplicates_bundled_skills_and_installs_the_theme_schema() {
    run(async {
        let (fixture, config) = config();
        let (config, packaged) = super::super::installed_skill_fixture(&fixture, config);
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        let (stop, task) = serve(runtime);
        let mut peer = Peer::open(&config, Some(69), false).await;

        let page = output::<skill::Catalog>(
            peer.call::<skill::Catalog>(&skill::SkillCatalogRequest {
                query: None,
                after: None,
            })
            .await,
        );
        let bundled: Vec<_> = page
            .skills
            .iter()
            .filter(|entry| entry.origin == skill::SkillCatalogOrigin::Bundled)
            .map(|entry| entry.id.as_str())
            .collect();
        assert_eq!(bundled, ["cate/cate-cli", "cate/cate-theme"]);
        let matches = output::<skill::Catalog>(
            peer.call::<skill::Catalog>(&skill::SkillCatalogRequest {
                query: Some("cate-cli".into()),
                after: None,
            })
            .await,
        );
        assert_eq!(matches.skills.len(), 1);
        assert_eq!(matches.skills[0].id, "cate/cate-cli");
        assert_eq!(matches.skills[0].origin, skill::SkillCatalogOrigin::Bundled);

        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let theme = output::<skill::InstallBundled>(
            peer.call::<skill::InstallBundled>(&skill::BundledSkillTarget {
                id: "cate/cate-theme".into(),
                provider: AgentProvider::ClaudeCode,
            })
            .await,
        );
        assert_eq!(theme.entry, ".claude/skills/cate-theme/SKILL.md");
        let theme_dir = config.runtime.workspace().join(".claude/skills/cate-theme");
        let markdown = fs::read_to_string(theme_dir.join("SKILL.md")).unwrap();
        assert!(markdown.contains("name: cate-theme"));
        assert_eq!(
            fs::read(theme_dir.join("theme.schema.json")).unwrap(),
            packaged.files["skills/cate-theme/theme.schema.json"]
        );
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn skill_install_rejects_an_unknown_provider_at_the_runtime_boundary() {
    run(async {
        let mut workspace = SeededWorkspace::start().await;
        workspace.ready().await;
        workspace.peer.next += 1;
        workspace
            .peer
            .write
            .enqueue(&Frame::Control(Message::Request {
                id: workspace.peer.next,
                method: skill::InstallBundled::SPEC.name.into(),
                params: json!({"id": "cate/cate-cli", "provider": "antigravity"}),
            }))
            .unwrap();
        workspace.peer.write.flush().await.unwrap();
        let (received, reply) = workspace.peer.receive().await;
        assert_eq!(received, workspace.peer.next);
        rejected(reply, RpcErrorCode::InvalidRequest);
        assert!(!workspace.root().join(".antigravity").exists());
        assert_eq!(
            fs::read_to_string(workspace.root().join(".codex/skills/cate-cli/SKILL.md")).unwrap(),
            CLI
        );
        workspace.stop().await;
    });
}

#[test]
fn both_opted_in_bundles_seed_only_the_existing_tool_directory() {
    run(async {
        let workspace = SeededWorkspace::start().await;
        workspace.ready().await;
        for (name, body) in [("cate-cli", CLI), ("cate-theme", THEME)] {
            let path = workspace
                .root()
                .join(format!(".codex/skills/{name}/SKILL.md"));
            assert_eq!(fs::read_to_string(path).unwrap(), body);
            let intent = workspace
                .root()
                .join(format!(".cate/bundled-skill-seeds/codex/{name}"));
            assert_eq!(fs::read(intent).unwrap(), b"wanted-v1\n");
        }
        let seeds = workspace.root().join(".cate/bundled-skill-seeds/codex");
        assert_eq!(fs::read_dir(seeds).unwrap().count(), 2);
        assert!(!workspace.root().join(".claude").exists());
        workspace.stop().await;
    });
}

#[test]
fn explicit_bundled_reinstall_replaces_an_edited_seed_for_its_present_target() {
    run(async {
        let mut workspace = SeededWorkspace::start().await;
        workspace.ready().await;
        let path = workspace.root().join(".codex/skills/cate-cli/SKILL.md");
        fs::write(&path, "edited").unwrap();
        let reply = workspace
            .peer
            .call::<skill::ReinstallBundled>(&skill::ReinstallBundledSkill {
                id: "cate/cate-cli".into(),
            })
            .await;
        let bytes = fs::read_to_string(path).unwrap();
        assert_eq!(
            fs::read_to_string(workspace.root().join(".codex/skills/cate-theme/SKILL.md")).unwrap(),
            THEME
        );
        assert!(!workspace.root().join(".claude").exists());
        workspace.stop().await;
        assert_eq!(
            output::<skill::ReinstallBundled>(reply),
            skill::ReinstalledBundledSkill {
                installed_targets: 1
            }
        );
        assert_eq!(bytes, CLI);
    });
}

#[test]
fn the_runtime_names_its_machine() {
    run(async {
        let mut workspace = SeededWorkspace::start().await;
        let machine =
            output::<runtime_rpc::Machine>(workspace.peer.call::<runtime_rpc::Machine>(&()).await);
        let host = std::process::Command::new("/usr/bin/uname")
            .arg("-n")
            .output()
            .unwrap();
        let host = String::from_utf8(host.stdout).unwrap();
        let expected = runtime_rpc::RuntimeMachine::new(host.trim(), machine.sleeps);
        assert_eq!(machine, expected);
        if cfg!(target_os = "macos") {
            assert!(machine.sleeps);
        }
        workspace.stop().await;
    });
}
