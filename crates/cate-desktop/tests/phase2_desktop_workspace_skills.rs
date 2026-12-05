#![cfg(all(target_os = "macos", feature = "e2e"))]

use cate_client::DocumentConnectionState;
use cate_desktop::{
    LocalDocumentSession, LocalReconnectSession, SkillCatalogCommand, SkillCatalogResponse,
};
use cate_foundation::{
    ENGINE_SKILL_CATALOG, SigningKey, package_engine_skills,
    paths::{DataPaths, WorkspacePaths},
};
use cate_model::{AgentProvider, ClientId};
use cate_protocol::{
    ClientDeclaration,
    skill_rpc::{BundledSkillTarget, CatalogInstallationsRequest, SkillSourceSpec},
};
use cate_test_support::{FixtureProcess, TestRun};
use serde_json::{Value, json};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};
use tokio::time::{sleep, timeout};

const OFFLINE_PROFILE: &str = r#"
(version 1)
(allow default)
(deny network-outbound)
(allow network-outbound (remote unix-socket (literal (param "socket"))))
"#;
const SKILL: &str = "cate/cate-cli";
static CONSOLE_PROBE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn offline(root: &Path, paths: &WorkspacePaths) -> Command {
    let mut command = Command::new("/usr/bin/sandbox-exec");
    command
        .env_clear()
        .env("HOME", root)
        .env("PATH", "/usr/bin:/bin")
        .arg("-D")
        .arg(format!("socket={}", paths.socket().display()))
        .arg("-f")
        .arg(root.join("offline.sb"))
        .current_dir(root);
    command
}

fn package(root: &Path) -> PathBuf {
    let staging = root.join("bundled");
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let bundle = package_engine_skills(&source).unwrap();
    fs::create_dir(&staging).unwrap();
    fs::write(staging.join(ENGINE_SKILL_CATALOG), bundle.catalog).unwrap();
    for (name, bytes) in bundle.files {
        let path = staging.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
    staging
}

async fn connect(paths: &WorkspacePaths) -> LocalReconnectSession {
    let mut client = LocalReconnectSession::new(
        LocalDocumentSession::new(ClientId::new("realm-skills-owner-fixture").unwrap()),
        paths.socket(),
        ClientDeclaration {
            public_key: vec![93; 32],
            name: "private Skills fixture".into(),
            features: vec!["canvas".into()],
        },
    );
    client.enable_trust().unwrap();
    timeout(Duration::from_secs(8), async {
        while client.session().core().state() != DocumentConnectionState::Live
            || !client.session().workspace_ready()
        {
            client.step().await.unwrap();
        }
    })
    .await
    .unwrap();
    client
}

async fn installed_providers(client: &mut LocalReconnectSession) -> Vec<AgentProvider> {
    assert!(
        client.request_skill_catalog(SkillCatalogCommand::Installations(
            CatalogInstallationsRequest { id: SKILL.into() }
        ))
    );
    timeout(Duration::from_secs(6), async {
        loop {
            if let Some(reply) = client.take_skill_catalog_reply() {
                let SkillCatalogResponse::Installations(snapshot) = reply.unwrap() else {
                    panic!("expected the runtime's typed installation inventory");
                };
                assert_eq!(snapshot.id, SKILL);
                assert!(snapshot.valid());
                return snapshot
                    .targets
                    .iter()
                    .map(|target| target.provider())
                    .collect();
            }
            client.step().await.unwrap();
        }
    })
    .await
    .unwrap()
}

async fn install_fixture(
    client: &mut LocalReconnectSession,
    workspace: &Path,
) -> Vec<AgentProvider> {
    use AgentProvider::{ClaudeCode, Codex};
    assert!(installed_providers(client).await.is_empty());
    for (provider, reused) in [(Codex, false), (ClaudeCode, false), (ClaudeCode, true)] {
        let result = client
            .install_bundled_skill(&BundledSkillTarget {
                id: SKILL.into(),
                provider,
            })
            .await
            .unwrap();
        assert_eq!(result.id, SKILL);
        assert_eq!(result.provider, provider);
        assert_eq!(result.reused, reused);
        let entry = workspace.join(&result.entry);
        assert!(entry.is_file());
        assert!(entry.parent().unwrap().join(".cate-skill.json").is_file());
    }
    let providers = installed_providers(client).await;
    assert_eq!(providers, [ClaudeCode, Codex]);
    providers
}

async fn run(mode: &str) -> Value {
    let _console = CONSOLE_PROBE.lock().await;
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root();
    let workspace = root.join("Canvas Fixture");
    fs::create_dir(&workspace).unwrap();
    let data = DataPaths::new(&root.join("d")).unwrap();
    let paths = WorkspacePaths::new(&workspace, &data).unwrap();
    fs::remove_dir(&workspace).unwrap(); // The fixture producer creates its workspace.
    fs::write(root.join("offline.sb"), OFFLINE_PROFILE).unwrap();

    let seed = offline(root, &paths)
        .env("CATE_TEST_DESKTOP_FIXTURE_ROOT", root)
        .env("CATE_TEST_DESKTOP_FIXTURE_WORKSPACE", &workspace)
        .arg(env::var_os("CATE_NATIVE_FIXTURE_SEED").expect("inject compatible seeder"))
        .args(["--ignored", "--exact", "seed_native_desktop_canvas_fixture"])
        .output()
        .unwrap();
    assert!(seed.status.success(), "private Skills fixture: {seed:?}");
    let engine = env::var_os("CATE_NATIVE_FIXTURE_ENGINE").expect("inject compatible engine");
    let mut engine = FixtureProcess::spawn(
        offline(root, &paths)
            .arg(engine)
            .arg("serve")
            .arg(&workspace)
            .arg("--data-root")
            .arg(&data.root)
            .arg("--bundled-skills")
            .arg(package(root))
            .args(["--shell", "/bin/sh", "--shell-home"])
            .arg(root)
            .args(["--shell-arg=-c", "--shell-arg=exec /bin/sleep 120"]),
    )
    .unwrap();
    let ready = engine.read_json("").await.unwrap();
    assert_eq!(ready["runtime_id"], paths.runtime_id());
    assert_eq!(ready["socket"].as_str(), paths.socket().to_str());
    let mut client = connect(&paths).await;
    let providers = match mode {
        "sources" => {
            let source = client
                .add_skill_source(&SkillSourceSpec {
                    repo: "fixture-owner/one".into(),
                    reference: None,
                    path: None,
                })
                .await
                .unwrap();
            assert_eq!(source.repo, "fixture-owner/one");
            None
        }
        "management" | "tree" | "agent-disclosure" => {
            Some(install_fixture(&mut client, &workspace).await)
        }
        _ => None,
    };

    let app = PathBuf::from(
        env::var_os("CATE_NATIVE_FIXTURE_SKILLS_APP").expect("inject the private signed desktop"),
    );
    assert!(
        Command::new("/usr/bin/codesign")
            .args(["--verify", "--strict", "--deep"])
            .arg(&app)
            .status()
            .unwrap()
            .success()
    );
    fs::write(
        root.join("release-key.spki"),
        SigningKey::generate().unwrap().0.public_key(),
    )
    .unwrap();
    let native_probe = root.join("workspace-skills-probe");
    let swift = Command::new("/usr/bin/xcrun")
        .args([
            "--sdk",
            "macosx",
            "swiftc",
            "-parse-as-library",
            "-warnings-as-errors",
            "-module-cache-path",
        ])
        .arg(root.join("modules"))
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/e2e/native/workspace_skills_owner.swift"
        ))
        .arg("-o")
        .arg(&native_probe)
        .output()
        .unwrap();
    assert!(
        swift.status.success(),
        "native Swift fixture: {}",
        String::from_utf8_lossy(&swift.stderr)
    );
    let mut command = tokio::process::Command::new(native_probe);
    command
        .arg(app.join("Contents/MacOS/cate-desktop"))
        .arg(root)
        .arg(&workspace)
        .arg(paths.socket())
        .arg(mode);
    let (native, before_confirmation) = tokio::join!(command.output(), async {
        if mode != "sources" {
            return None;
        }
        timeout(Duration::from_secs(26), async {
            while !root.join("source-confirmation-open").is_file() {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .ok()?;
        let sources = client.skill_sources().await.unwrap().sources;
        fs::write(root.join("source-confirmation-observed"), []).unwrap();
        Some(
            sources
                .into_iter()
                .map(|source| source.repo)
                .collect::<Vec<_>>(),
        )
    });
    let native = native.unwrap();
    assert!(
        native.status.success(),
        "signed Skills fixture: {}\n{}",
        String::from_utf8_lossy(&native.stderr),
        fs::read_to_string(root.join("desktop.log")).unwrap_or_default()
    );
    let mut row = serde_json::from_slice::<Value>(&native.stdout).unwrap();
    if mode == "sources" {
        row["sourcesBeforeConfirmation"] = json!(before_confirmation.unwrap());
        row["sourcesAfterConfirmation"] = json!(
            client
                .skill_sources()
                .await
                .unwrap()
                .sources
                .into_iter()
                .map(|source| source.repo)
                .collect::<Vec<_>>()
        );
    } else if let Some(providers) = providers {
        row["typedEmptyBeforeInstallation"] = true.into();
        row["typedRepeatReused"] = true.into();
        row["typedInstalledProviders"] = json!(providers);
    }
    println!("{row}");
    row
}

#[tokio::test]
async fn native_skill_management_reports_real_installations_in_provider_order() {
    let row = run("management").await;
    assert_eq!(row["typedEmptyBeforeInstallation"], true);
    assert_eq!(row["typedRepeatReused"], true);
    assert_eq!(
        row["typedInstalledProviders"],
        json!(["claude-code", "codex"])
    );
    assert_eq!(
        row["renderedProviderOrder"],
        json!([
            "Claude Code",
            "Codex",
            "Cursor",
            "Grok",
            "OpenCode",
            "Pi",
            "Kiro"
        ])
    );
    assert_eq!(
        row["renderedInstalledProviders"],
        json!(["Claude Code", "Codex"])
    );
}

#[tokio::test]
async fn native_skill_sources_validate_additions_and_require_removal_confirmation() {
    let row = run("sources").await;
    assert_eq!(row["invalidFeedback"], true);
    assert_eq!(row["listedSeed"], true);
    assert_eq!(row["listedAddition"], true);
    assert_eq!(row["cancelKeptSeed"], true);
    assert_eq!(
        row["sourcesBeforeConfirmation"],
        json!(["fixture-owner/one", "fixture-owner/two"])
    );
    assert_eq!(
        row["sourcesAfterConfirmation"],
        json!(["fixture-owner/two"])
    );
}

#[tokio::test]
#[ignore = "gap: native-workspace-skills-overview-tree"]
async fn native_workspace_overview_shows_installed_skills_when_its_preference_is_enabled() {
    let row = run("tree").await;
    assert_eq!(
        row["typedInstalledProviders"],
        json!(["claude-code", "codex"])
    );
    assert_eq!(row["persistedDisabled"], true);
    assert_eq!(row["persistedEnabled"], true);
    assert_eq!(row["sidebarRemounted"], true);
    assert_eq!(row["skillRowsWhileDisabled"], json!([]));
    assert_eq!(
        row["skillRowsAfterEnablingAndRemounting"],
        json!(["Skills", "Claude Code", "cate-cli", "Codex", "cate-cli"]),
        "the enabled workspace overview must render the installed Skills tree: {row}"
    );
}

#[tokio::test]
#[ignore = "gap: native-sidebar-skill-agent-disclosure"]
async fn native_workspace_skill_agent_starts_expanded_and_toggles_both_ways() {
    let row = run("agent-disclosure").await;
    let expanded = json!(["Skills", "Claude Code", "cate-cli", "Codex", "cate-cli"]);
    assert_eq!(
        row["typedInstalledProviders"],
        json!(["claude-code", "codex"])
    );
    assert_eq!(row["initial"], expanded);
    assert_eq!(
        row["collapsed"],
        json!(["Skills", "Claude Code", "Codex", "cate-cli"])
    );
    assert_eq!(row["reopened"], expanded);
}

#[tokio::test]
#[ignore = "gap: native-skills-catalog-inline-content"]
async fn native_skills_catalog_contains_results_inline() {
    let row = run("inline").await;
    assert_eq!(row["containsResult"], true);
    assert_eq!(row["isInDialog"], false);
}

#[tokio::test]
#[ignore = "gap: native-skills-catalog-without-workspace"]
async fn native_skills_catalog_disables_installation_without_an_open_workspace() {
    let row = run("no-workspace").await;
    assert_eq!(row["caption"], "Open a workspace to browse skills.");
    assert_eq!(row["installEnabled"], false);
}

#[tokio::test]
#[ignore = "gap: native-skills-catalog-host-header"]
async fn native_skills_catalog_uses_its_host_header_actions() {
    let row = run("host-header").await;
    assert_eq!(row["hostOwnsActions"], true);
    assert_eq!(row["catalogHasDuplicateHeading"], false);
}

#[tokio::test]
#[ignore = "gap: native-skills-catalog-opens-source-settings"]
async fn native_skills_catalog_gear_closes_catalog_and_opens_source_settings() {
    let row = run("sources-from-catalog").await;
    assert_eq!(row["catalogClosedAndSourcesOpened"], true);
}

#[tokio::test]
#[ignore = "gap: native-skills-catalog-standalone-dismissal"]
async fn native_standalone_skills_catalog_fills_the_window_and_dismisses_with_back_or_escape() {
    // Skills is a dialog over the workspace, closed by Close Skills or Escape.
    let row = run("standalone").await;
    assert_eq!(row["dialogClosedViaButton"], true);
    assert_eq!(row["dialogClosedViaEscape"], true);
}

#[tokio::test]
#[ignore = "gap: native-skills-catalog-layout-toggle"]
async fn native_skills_catalog_switches_layouts_without_losing_the_query() {
    let row = run("layout").await;
    let list = json!({
        "toggleCount": 1,
        "query": "academic-paper",
        "verticallyStacked": true,
        "sideBySide": false,
    });
    assert_eq!(row["initialList"], list);
    assert_eq!(
        row["cards"],
        json!({
            "toggleCount": 1,
            "query": "academic-paper",
            "verticallyStacked": false,
            "sideBySide": true,
        })
    );
    assert_eq!(row["restoredList"], list);
}

#[tokio::test]
#[ignore = "gap: native-skills-catalog-repository-drilldown"]
async fn native_skills_catalog_groups_repositories_and_restores_the_filtered_groups() {
    let row = run("repositories").await;
    assert_eq!(
        row["selectedSkills"],
        json!(["Manage academic-paper", "Manage academic-paper-reviewer"])
    );
    assert_eq!(
        row["repositoriesBefore"],
        json!([
            "Browse huggingface/skills",
            "Browse imbad0202/academic-research-skills",
            "Browse k-dense-ai/scientific-agent-skills"
        ])
    );
    assert_eq!(row["repositoriesAfter"], row["repositoriesBefore"]);
    assert_eq!(row["query"], "paper");
}
