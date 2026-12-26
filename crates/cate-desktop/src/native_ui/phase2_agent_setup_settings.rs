use super::*;
use crate::native_ui::agent_settings::{
    download_url, setup_action, setup_line, setup_progress, status,
};
use cate_desktop::LocalDocumentSession;
use cate_foundation::paths::{DataPaths, WorkspacePaths};
use cate_model::{ClientId, Panel, PlacementTarget, WindowId};
use cate_protocol::ClientDeclaration;
use cate_protocol::terminal_rpc::{AgentInstallation, AgentSignIn, StopOutcome};
use cate_test_support::{FixtureProcess, TestRun};
use serde_json::json;
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

const CLI: &str = r#"#!/bin/sh
set -eu
case "${1-}:${2-}" in
  --version:*|version:*) printf '9.52.0\n'; exit 0;;
  auth:status|login:status|status:*|whoami:*)
    printf '%s\n' '{"loggedIn":true,"email":"private-account@example.invalid","name":"Private fixture account","plan":"Pro","authMethod":"fixture"}'
    exit 0;;
  auth:list) printf '1 credential\n'; exit 0;;
esac
test -t 0 && test -t 1 && test -t 2
name=${CATE_SETTINGS_PROVIDER:-${0##*/}}
printf '%s\n' "$*" >> "$name.launches"
if test -f "$name.fail-on-release"; then
  while ! test -f "$name.fail"; do /bin/sleep 0.02; done
  exit 23
fi
exec /bin/cat
"#;

/// A Codex that trusts Cate's hooks and keeps what is typed into it.
const TYPED_CODEX: &str = r#"#!/bin/sh
set -eu
if [ "${1-}" = app-server ]; then
    IFS= read -r _
    printf '%s\n' '{"id":1,"result":{}}'
    IFS= read -r _
    IFS= read -r request
    cwd=$(printf '%s\n' "$request" | /usr/bin/sed 's/.*"cwds":\["\([^"]*\)".*/\1/')
    printf '{"id":2,"result":{"data":[{"cwd":"%s","errors":[],"hooks":[{"sourcePath":"%s/.codex/hooks.json","handlerType":"command","command":"CATE_HOOK_PROVIDER=codex fixture agent-hook","enabled":true,"trustStatus":"trusted"}]}]}}\n' "$cwd" "$cwd"
    exit 0
fi
# A terminal line in the usual mode holds only 1024 bytes.
stty -icanon -echo -icrnl min 1 time 0
printf '%s\n' "$*" >> codex.launches
# Its TUI takes pastes, as Codex's does at its input.
printf '\033[?2004h'
exec /bin/cat > codex.typed
"#;

/// What was typed, without the marks around a paste.
fn typed_text(typed: &std::path::Path) -> String {
    let typed = fs::read_to_string(typed).unwrap_or_default();
    typed.replace("\x1b[200~", "").replace("\x1b[201~", "")
}

enum Discovery {
    Configured { bridge: Option<PathBuf> },
    TerminalPath,
}

struct SetupWorkspace {
    client: LocalReconnectSession,
    _runtime: FixtureProcess,
    _fixture: TestRun,
    workspace: PathBuf,
    terminals: TerminalViews,
    owner: AgentSpawn,
    wanted: Vec<PanelId>,
    refresh: tokio::time::Interval,
}

impl SetupWorkspace {
    async fn launch_runtime(providers: &[AgentProvider], discovery: Discovery) -> Self {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let workspace = root.join("p");
        let home = root.join("h");
        let bin = root.join("bin");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        fs::create_dir(&bin).unwrap();
        let bridge = match &discovery {
            Discovery::Configured { bridge } => bridge.as_deref(),
            Discovery::TerminalPath => None,
        };
        let mut profiles = BTreeMap::new();
        for provider in providers {
            let path = bin.join(provider.definition().executable);
            fs::write(&path, CLI).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
            profiles.insert(
                provider.as_str(),
                json!({
                    "executable": path,
                    "environment": {"CATE_SETTINGS_PROVIDER": provider.as_str()},
                    "hook_bridge": bridge,
                }),
            );
        }
        let profile_path = root.join("fixture-profiles.json");
        fs::write(&profile_path, serde_json::to_vec(&profiles).unwrap()).unwrap();
        let data = DataPaths::new(&root.join("d")).unwrap();
        let paths = WorkspacePaths::new(&workspace, &data).unwrap();
        let engine = std::env::var_os("CATE_TEST_ENGINE").expect("inject the fixture engine");
        let mut command = Command::new(engine);
        command
            .env_clear()
            .arg("serve")
            .arg(paths.workspace())
            .arg("--data-root")
            .arg(paths.data_root())
            .args(["--shell", "/bin/sh", "--shell-home"])
            .arg(&home)
            .env("HOME", &home)
            .current_dir(&root);
        match discovery {
            Discovery::Configured { .. } => {
                command.arg("--agent-profiles").arg(profile_path);
            }
            Discovery::TerminalPath => {
                command
                    .arg("--shell-env")
                    .arg(format!("PATH={}", bin.display()));
            }
        }
        let mut runtime = FixtureProcess::spawn(&mut command).unwrap();
        let ready = runtime.read_json("").await.unwrap();
        assert_eq!(ready["runtime_id"], paths.runtime_id());
        let mut client = LocalReconnectSession::new(
            LocalDocumentSession::new(ClientId::new("provider-setup-settings").unwrap()),
            paths.socket(),
            ClientDeclaration {
                public_key: vec![181],
                name: "private Providers setup fixture".into(),
                features: vec![],
            },
        );
        client.enable_trust().unwrap();
        Self {
            _fixture: fixture,
            _runtime: runtime,
            workspace,
            client,
            terminals: TerminalViews::default(),
            owner: AgentSpawn::default(),
            wanted: Vec::new(),
            refresh: tokio::time::interval(Duration::from_millis(25)),
        }
    }

    async fn connect(&mut self) {
        use cate_client::{DocumentConnectionState, ReconnectState, TrustState};
        let mut answered = false;
        let result = tokio::time::timeout(Duration::from_secs(8), async {
            while !matches!(self.client.state(), ReconnectState::Live { .. })
                || super::super::layout_session::editable_epoch(&self.client).is_none()
            {
                if !answered
                    && self.client.session().core().state() == DocumentConnectionState::Live
                    && self.client.session().trust().unwrap().state()
                        == TrustState::AwaitingDecision
                {
                    self.client.decide_trust(true).unwrap();
                    answered = true;
                }
                self.client.step().await.unwrap();
            }
        })
        .await;
        assert!(
            result.is_ok(),
            "runtime did not attach: {:?}; {:?}; decision sent: {answered}",
            self.client.state(),
            self.client.session().trust().map(|trust| trust.state())
        );
    }

    async fn open(providers: &[AgentProvider], bridge: Option<PathBuf>) -> Self {
        let mut fixture = Self::launch_runtime(providers, Discovery::Configured { bridge }).await;
        fixture.connect().await;
        fixture.watch(true);
        fixture.wait_for_inspection().await;
        fixture
    }

    async fn wait_for_inspection(&mut self) {
        let result = tokio::time::timeout(Duration::from_secs(8), async {
            while self.owner.screen().setups.is_none() || self.owner.screen().agents.is_none() {
                self.step().await;
            }
        })
        .await;
        assert!(
            result.is_ok(),
            "native Providers inspection did not settle: {:?}",
            self.owner.screen()
        );
    }

    async fn wait_for_hook_policy(&mut self) {
        tokio::time::timeout(Duration::from_secs(8), async {
            let mut probe = tokio::time::interval(Duration::from_millis(100));
            while self.owner.screen().hooks.is_none() {
                tokio::select! {
                    _ = probe.tick() => { self.client.request_agent_hooks(None); }
                    _ = self.step() => {}
                }
            }
        })
        .await
        .expect("admitted workspace hook policy deadline");
    }

    fn watch(&mut self, watched: bool) {
        self.owner.watch_setup(Some(&mut self.client), watched);
    }

    async fn step_runtime(&mut self) {
        tokio::select! {
            result = self.client.step() => { result.unwrap(); }
            _ = self.refresh.tick() => TerminalViews::refresh(&mut self.client),
        }
        self.terminals.reconcile(&mut self.client, &self.wanted);
    }

    async fn step(&mut self) {
        self.step_runtime().await;
        let notice = self
            .owner
            .reconcile(Some(&mut self.client), &self.terminals);
        assert!(
            notice.is_none(),
            "native controller reported a setup error: {notice:?}"
        );
    }

    async fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let waited = tokio::time::timeout(Duration::from_secs(15), async {
            while !done(self) {
                self.step().await;
            }
        })
        .await;
        let states: Vec<_> = self
            .terminals
            .panes()
            .values()
            .map(|pane| &pane.session)
            .collect();
        assert!(waited.is_ok(), "{what} never came: {states:?}");
    }

    fn setup(&self, provider: AgentProvider) -> &AgentSetup {
        self.owner
            .screen()
            .setups
            .as_ref()
            .unwrap()
            .iter()
            .find(|row| row.provider == provider)
            .unwrap()
    }

    fn start(&mut self, provider: AgentProvider, action: Option<AgentSetupAction>) -> PanelId {
        let epoch = super::super::layout_session::editable_epoch(&self.client)
            .unwrap()
            .clone();
        let panel_id = PanelId::new(format!("provider-setup-{}", provider.as_str())).unwrap();
        let target = if self.wanted.is_empty() {
            PlacementTarget::window(WindowId::main())
        } else {
            PlacementTarget::Window {
                window: WindowId::main(),
                place: cate_model::WindowPlace::First,
            }
        };
        self.owner
            .pick(
                &mut self.client,
                epoch,
                provider,
                action,
                Operation::CreatePanel {
                    id: panel_id.clone(),
                    panel: Panel {
                        kind: PanelKind::Terminal,
                        title: "Terminal".into(),
                        canvas: None,
                        worktree: None,
                        fields: BTreeMap::new(),
                    },
                    target,
                },
            )
            .unwrap();
        self.wanted.push(panel_id.clone());
        panel_id
    }

    fn launches(&self, provider: AgentProvider) -> Vec<String> {
        let log = fs::read_to_string(
            self.workspace
                .join(format!("{}.launches", provider.as_str())),
        )
        .unwrap_or_default();
        // The child may still be writing its last line.
        let whole = log.rfind('\n').map_or("", |end| &log[..=end]);
        whole.lines().map(str::to_owned).collect()
    }

    async fn wait_until_running(&mut self, panel: &PanelId) {
        let started = tokio::time::timeout(Duration::from_secs(8), async {
            while !self
                .terminals
                .panes()
                .get(panel)
                .is_some_and(|pane| pane.session.state == SessionState::Running)
            {
                self.step().await;
            }
        })
        .await;
        assert!(
            started.is_ok(),
            "setup panel {panel:?} did not start: {:?}; {:?}",
            self.terminals.panes().get(panel).map(|pane| &pane.session),
            self.owner.screen().setup
        );
    }

    async fn wait_for_launch(&mut self, provider: AgentProvider) {
        let launched = tokio::time::timeout(Duration::from_secs(5), async {
            while self.launches(provider).is_empty() {
                self.step().await;
            }
        })
        .await;
        assert!(
            launched.is_ok(),
            "{provider:?} did not record its native command: {:?}; {:?}",
            self.owner.screen().setup,
            self.owner.screen().setup_failed
        );
    }

    async fn wait_for_stop_reply(&mut self) -> StopOutcome {
        tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                self.step().await;
                if let Some(result) = self.client.take_terminal_action_result()
                    && let cate_client::SessionActionOutcome::Stop(outcome) = result.result.unwrap()
                {
                    return outcome;
                }
            }
        })
        .await
        .expect("native stop did not return a receipt")
    }

    async fn wait_for_setup_to_clear(&mut self) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while self.owner.screen().setup.is_some() {
                self.step().await;
            }
        })
        .await
        .expect("Providers did not clear the completed setup");
        assert!(self.owner.screen().setup_failed.is_none());
    }

    async fn cancel(&mut self, panel: &PanelId) -> StopOutcome {
        let session = self.terminals.panes()[panel].session.clone();
        assert_eq!(session.stop_operation, 0);
        self.owner
            .cancel_setup(&mut self.client, &self.terminals)
            .unwrap();
        let reply = self.wait_for_stop_reply().await;
        while self.terminals.panes()[panel].session.stop_operation == 0 {
            self.step().await;
        }
        let terminal = &self.terminals.panes()[panel].session;
        assert_eq!(terminal.id, session.id);
        assert_eq!(terminal.terminal, session.terminal);
        assert_eq!(terminal.stop_operation, 1);
        reply
    }

    async fn force_fixture_stop(&mut self, panel: &PanelId) {
        // This is cleanup of the private child, not part of Providers Cancel.
        loop {
            let session = self.terminals.panes()[panel].session.clone();
            match self.client.stop_terminal(StopRequest {
                session: session.id,
                operation: session.stop_operation + 1,
                discard: true,
            }) {
                // The client takes no stop while it reads its terminals.
                Err(cate_client::TerminalConnectionIssue::NotReady) => self.step().await,
                sent => {
                    sent.unwrap();
                    break;
                }
            }
        }
        assert!(matches!(
            self.wait_for_stop_reply().await,
            StopOutcome::Stopped { .. }
        ));
        self.wait_for_setup_to_clear().await;
    }
}

#[tokio::test]
async fn reopening_providers_preserves_the_exact_running_setup_and_its_cancel_target() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let provider = AgentProvider::Codex;
        let mut workspace = SetupWorkspace::open(&[provider], None).await;
        let panel = workspace.start(provider, Some(AgentSetupAction::SignIn));
        workspace.wait_until_running(&panel).await;
        workspace.wait_for_launch(provider).await;
        let first = workspace.owner.screen().setup.clone().unwrap();
        assert_eq!(first.panel, panel);
        assert!(first.running);
        let terminal = workspace.terminals.panes()[&panel].session.terminal;
        assert!(terminal.is_some());

        workspace.watch(false);
        for _ in 0..3 {
            workspace.step().await;
        }
        assert!(!workspace.owner.screen().setup_watched);
        workspace.watch(true);
        for _ in 0..3 {
            workspace.step().await;
        }
        assert!(workspace.owner.screen().setup_watched);
        assert_eq!(workspace.owner.screen().setup.as_ref(), Some(&first));
        assert_eq!(setup_progress(&first), "Signing in");
        assert_eq!(
            workspace.terminals.panes()[&panel].session.terminal,
            terminal
        );
        assert_eq!(workspace.launches(provider), ["login --device-auth"]);
        let outcome = workspace.cancel(&panel).await;
        if outcome == StopOutcome::DiscardRequired {
            assert_eq!(
                workspace.owner.screen().setup.as_ref().unwrap().panel,
                panel
            );
            workspace.force_fixture_stop(&panel).await;
        } else {
            assert!(matches!(outcome, StopOutcome::Stopped { .. }));
            workspace.wait_for_setup_to_clear().await;
        }
        assert_eq!(workspace.launches(provider), ["login --device-auth"]);
    })
    .await
    .expect("Providers reopen and cancel deadline");
}

#[tokio::test]
async fn all_registered_provider_setup_actions_start_and_cancel_only_their_native_pty() {
    tokio::time::timeout(Duration::from_secs(35), async {
        let mut workspace = SetupWorkspace::open(&AgentProvider::ALL, None).await;
        assert_eq!(
            workspace.owner.screen().setups.as_ref().unwrap().len(),
            AgentProvider::ALL.len()
        );
        let providers = [
            (AgentProvider::ClaudeCode, "auth login"),
            (AgentProvider::Codex, "login --device-auth"),
            (AgentProvider::OpenCode, "auth login"),
            (AgentProvider::Pi, ""),
        ];
        let mut still_running = Vec::new();
        for (provider, argv) in providers {
            let info = workspace.setup(provider);
            let (action, label) = setup_action(Some(true), Some(info)).unwrap();
            assert_eq!(action, AgentSetupAction::SignIn);
            assert_eq!(
                label,
                if matches!(info.sign_in, AgentSignIn::SignedIn { .. }) {
                    "Switch account"
                } else {
                    "Sign in"
                }
            );
            let panel = workspace.start(provider, Some(action));
            workspace.wait_until_running(&panel).await;
            workspace.wait_for_launch(provider).await;
            let run = workspace.owner.screen().setup.as_ref().unwrap();
            assert_eq!((run.provider, &run.panel), (provider, &panel));
            assert_eq!(setup_progress(run), "Signing in");
            assert_eq!(workspace.launches(provider), [argv]);
            let reply = workspace.cancel(&panel).await;
            if reply == StopOutcome::DiscardRequired {
                assert_eq!(workspace.terminals.panes()[&panel].session.state, SessionState::Running);
                assert!(workspace.owner.screen().setup.as_ref().unwrap().cancelled);
                still_running.push(provider);
                workspace.force_fixture_stop(&panel).await;
            } else {
                assert!(matches!(reply, StopOutcome::Stopped { .. }));
                workspace.wait_for_setup_to_clear().await;
            }
            assert_eq!(workspace.launches(provider), [argv]);
        }
        assert!(still_running.is_empty(), "Providers Cancel received DiscardRequired and kept these synthetic login terminals running: {still_running:?}");
    })
    .await
    .expect("local native setup terminals deadline");
}

#[tokio::test]
async fn enabling_hooks_for_an_installed_provider_is_applied_to_the_next_workspace_pty() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let provider = AgentProvider::ClaudeCode;
        let bridge =
            PathBuf::from(std::env::var_os("CATE_TEST_CLI").expect("inject the fixture CLI"));
        let mut workspace = SetupWorkspace::open(&[provider], Some(bridge)).await;
        assert!(matches!(
            workspace.setup(provider).installation,
            AgentInstallation::Installed { .. }
        ));
        let settings = workspace.workspace.join(".claude/settings.local.json");
        assert!(!settings.exists());
        workspace.wait_for_hook_policy().await;
        let previous = workspace
            .owner
            .screen()
            .hooks
            .as_ref()
            .unwrap()
            .cursor
            .revision;
        let turn = async |workspace: &mut SetupWorkspace, mode| {
            workspace
                .owner
                .set_hook_mode(&mut workspace.client, provider, mode)
                .unwrap();
            while workspace.owner.screen().hooks_changing {
                workspace.step().await;
            }
        };
        turn(&mut workspace, AgentHookMode::Off).await;
        let off = workspace.owner.screen().hooks.clone().unwrap();
        assert_eq!(off.overrides, [(provider, AgentHookMode::Off)].into());
        turn(&mut workspace, AgentHookMode::On).await;
        let screen = workspace.owner.screen();
        let saved = screen.hooks.as_ref().unwrap();
        assert!(saved.cursor.revision > previous);
        // On is the default: nothing is kept for it.
        assert!(saved.overrides.is_empty());
        assert_eq!(
            status(Some(true), screen.hook_mode(provider)),
            "Installs when a terminal opens"
        );
        assert!(!settings.exists());
        let panel = workspace.start(provider, None);
        workspace.wait_until_running(&panel).await;
        workspace.wait_for_launch(provider).await;
        let published: serde_json::Value =
            serde_json::from_slice(&fs::read(settings).unwrap()).unwrap();
        assert!(published["hooks"]["UserPromptSubmit"].is_array());
        assert_eq!(workspace.launches(provider), [""]);
    })
    .await
    .expect("workspace hook policy from settings to native PTY deadline");
}

#[tokio::test]
async fn unknown_account_is_explained_while_a_missing_provider_can_still_install_or_download() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let workspace = SetupWorkspace::open(&[AgentProvider::Pi], None).await;
        let unknown = workspace.setup(AgentProvider::Pi);
        assert_eq!(unknown.sign_in, AgentSignIn::Unknown);
        let missing = workspace.setup(AgentProvider::Codex);
        assert_eq!(missing.installation, AgentInstallation::Missing);
        assert_eq!(
            setup_action(Some(false), Some(missing)),
            Some((AgentSetupAction::Install, "Install"))
        );
        assert!(download_url(AgentProvider::Codex).starts_with("https://"));
        let line = setup_line(unknown).unwrap();
        assert!(!line.contains("Signed out"));
        assert!(
            line.contains("Account unavailable"),
            "native Providers account line contains only {line:?}"
        );
    })
    .await
    .expect("native unknown account Rows deadline");
}

#[tokio::test]
async fn the_workspace_setup_rows_show_safe_plan_without_disclosing_identity_fields() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let workspace = SetupWorkspace::open(&[AgentProvider::Codex], None).await;
        let setup = workspace.owner.screen().setups.as_ref().unwrap();
        assert_eq!(setup.len(), AgentProvider::ALL.len());
        assert!(
            AgentProvider::ALL
                .iter()
                .all(|provider| setup.iter().any(|row| row.provider == *provider))
        );
        assert_eq!(
            workspace.owner.screen().agents.as_deref(),
            Some([AgentProvider::Codex].as_slice())
        );
        let codex = workspace.setup(AgentProvider::Codex);
        assert_eq!(
            setup_line(codex).as_deref(),
            Some("9.52.0 · Signed in (Pro)")
        );
        let response = serde_json::to_string(codex).unwrap();
        assert!(
            !response.contains("example.invalid") && !response.contains("Private fixture account")
        );
    })
    .await
    .expect("providers workspace identity deadline");
}

#[tokio::test]
async fn a_selected_but_unattached_workspace_shows_pending_providers_until_its_runtime_answers() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let mut workspace = SetupWorkspace::launch_runtime(
            &[AgentProvider::Codex],
            Discovery::Configured { bridge: None },
        )
        .await;
        workspace.watch(true);
        assert!(!workspace.client.session().workspace_ready());
        let waiting = workspace.owner.screen();
        assert!(waiting.setup_watched);
        assert!(waiting.agents.is_none() && waiting.setups.is_none());
        assert_eq!(
            status(None, waiting.hook_mode(AgentProvider::Codex)),
            "Checking…"
        );
        assert!(workspace.launches(AgentProvider::Codex).is_empty());

        workspace.connect().await;
        while workspace.owner.screen().agents.is_none() || workspace.owner.screen().setups.is_none()
        {
            workspace.step().await;
        }
        let loaded = workspace.owner.screen();
        assert!(loaded.setup_watched);
        assert_eq!(
            loaded.agents.as_deref(),
            Some([AgentProvider::Codex].as_slice())
        );
        assert!(matches!(
            workspace.setup(AgentProvider::Codex).installation,
            AgentInstallation::Installed { .. }
        ));
    })
    .await
    .expect("selected workspace Providers inspection deadline");
}

#[tokio::test]
async fn one_runtime_roster_change_removes_the_launch_choice_and_labels_the_provider_unavailable() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let provider = AgentProvider::Codex;
        let mut workspace =
            SetupWorkspace::launch_runtime(&[provider], Discovery::TerminalPath).await;
        workspace.connect().await;
        workspace.watch(true);
        workspace.wait_for_inspection().await;
        assert_eq!(
            workspace.owner.screen().agents.as_deref(),
            Some([provider].as_slice())
        );
        assert!(matches!(
            workspace.setup(provider).installation,
            AgentInstallation::Installed { .. }
        ));

        workspace.wait_for_hook_policy().await;
        let codex = workspace
            .workspace
            .parent()
            .unwrap()
            .join("bin")
            .join(provider.definition().executable);
        fs::rename(&codex, codex.with_extension("unavailable")).unwrap();
        workspace.owner.refresh(&mut workspace.client);
        while workspace
            .owner
            .screen()
            .agents
            .as_ref()
            .unwrap()
            .contains(&provider)
        {
            workspace.step().await;
        }

        // The launcher iterates this roster. Providers reads the same
        // installation bit for its row and its next available setup action.
        let screen = workspace.owner.screen();
        let installed = screen
            .agents
            .as_ref()
            .map(|agents| agents.contains(&provider));
        assert_eq!(installed, Some(false));
        assert!(
            status(installed, screen.hook_mode(provider)).contains("Not found on this workspace")
        );
        assert_eq!(
            setup_action(installed, Some(workspace.setup(provider))),
            Some((AgentSetupAction::Install, "Install"))
        );
        assert!(screen.setup.is_none() && screen.starting.is_none());
        assert!(workspace.launches(provider).is_empty());
    })
    .await
    .expect("runtime removal of an agent from Providers and launcher deadline");
}

#[tokio::test]
async fn the_native_setup_view_keeps_the_failed_login_terminal_available_for_inspection() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let provider = AgentProvider::Codex;
        let mut workspace = SetupWorkspace::open(&[provider], None).await;
        fs::write(workspace.workspace.join("codex.fail-on-release"), b"").unwrap();
        let panel = workspace.start(provider, Some(AgentSetupAction::SignIn));
        workspace.wait_until_running(&panel).await;
        workspace.wait_for_launch(provider).await;
        fs::write(workspace.workspace.join("codex.fail"), b"").unwrap();
        // The exit record and the session's end arrive separately, in either
        // order; the view settles once it has both.
        while workspace.terminals.panes()[&panel].exit.is_none()
            || workspace.owner.screen().setup.is_some()
        {
            workspace.step().await;
        }
        let terminal = &workspace.terminals.panes()[&panel];
        assert_eq!(terminal.session.id.panel, panel);
        assert!(terminal.session.terminal.is_some());
        assert_eq!(terminal.exit.unwrap().code, Some(23));
        assert_eq!(workspace.launches(provider), ["login --device-auth"]);
        let screen = workspace.owner.screen();
        let failed = screen.setup_failed.as_ref();
        assert_eq!(
            failed.map(|failed| (failed.provider, failed.action, &failed.panel)),
            Some((provider, AgentSetupAction::SignIn, &panel)),
            "native Providers dropped the failed setup operation although its exact terminal remains available",
        );
    })
    .await
    .expect("failed native sign-in terminal details deadline");
}

#[tokio::test]
async fn a_closed_failed_setup_terminal_is_no_longer_a_navigation_target() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let provider = AgentProvider::Codex;
        let mut workspace = SetupWorkspace::open(&[provider], None).await;
        fs::write(workspace.workspace.join("codex.fail-on-release"), b"").unwrap();
        let panel = workspace.start(provider, Some(AgentSetupAction::SignIn));
        workspace.wait_until_running(&panel).await;
        workspace.wait_for_launch(provider).await;
        fs::write(workspace.workspace.join("codex.fail"), b"").unwrap();
        // Observe the completed session and its exit record before asking the
        // Providers owner to process the failed operation.
        while !workspace.terminals.panes().get(&panel).is_some_and(|pane| {
            pane.session.state == SessionState::Exited
                && pane.exit.is_some_and(|exit| exit.code == Some(23))
        }) {
            workspace.step_runtime().await;
        }
        let notice =
            workspace
                .owner
                .reconcile(Some(&mut workspace.client), &workspace.terminals);
        assert!(notice.is_none());
        let failed = workspace.owner.screen().setup_failed.clone().unwrap();
        assert_eq!(
            (failed.provider, failed.action, &failed.panel),
            (provider, AgentSetupAction::SignIn, &panel)
        );

        workspace
            .client
            .submit(cate_model::Batch {
                operations: vec![cate_model::Operation::RemovePanel { id: panel.clone() }],
                discard: [(panel.clone(), cate_model::Discard::Anything)].into(),
            })
            .unwrap();
        while workspace
            .client
            .session()
            .core()
            .projection()
            .unwrap()
            .confirmed()
            .document
            .panels
            .contains_key(&panel)
        {
            workspace.step().await;
        }
        workspace.wanted.retain(|demanded| demanded != &panel);
        while workspace.terminals.panes().contains_key(&panel) {
            workspace.step().await;
        }
        let screen = workspace.owner.screen();
        let open_target = screen
            .setup
            .as_ref()
            .filter(|run| run.provider == provider)
            .or_else(|| screen.setup_failed.as_ref().filter(|run| run.provider == provider))
            .map(|run| &run.panel);
        assert_eq!(
            open_target,
            None,
            "Open setup terminal still targets a panel removed from the workspace and terminal catalog"
        );
    })
    .await
    .expect("the private failed sign-in and terminal close should complete");
}

#[tokio::test]
async fn a_failed_native_version_probe_has_a_distinct_provider_settings_diagnostic() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let provider = AgentProvider::Codex;
        let mut workspace =
            SetupWorkspace::launch_runtime(&[provider], Discovery::Configured { bridge: None })
                .await;
        let probe = workspace
            .workspace
            .parent()
            .unwrap()
            .join("bin")
            .join(provider.definition().executable);
        fs::write(probe, b"#!/bin/sh\nexit 41\n").unwrap();
        workspace.connect().await;
        workspace.watch(true);
        workspace.wait_for_inspection().await;
        let result = workspace.setup(provider);
        assert_eq!(result.installation, AgentInstallation::Failed);
        assert_eq!(
            setup_line(result).as_deref(),
            Some("The CLI version check failed")
        );
        assert_eq!(
            setup_action(Some(true), Some(result)),
            Some((AgentSetupAction::Install, "Install"))
        );
        assert!(workspace.launches(provider).is_empty());
    })
    .await
    .expect("failed native provider version probe deadline");
}

#[tokio::test]
async fn closing_a_running_setup_terminal_restores_the_original_provider_action() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let provider = AgentProvider::Codex;
        let mut workspace = SetupWorkspace::open(&[provider], None).await;
        let original = workspace.setup(provider).clone();
        let initial_action = setup_action(Some(true), Some(&original));
        assert_eq!(
            initial_action,
            Some((AgentSetupAction::SignIn, "Switch account"))
        );

        let panel = workspace.start(provider, Some(AgentSetupAction::SignIn));
        workspace.wait_until_running(&panel).await;
        workspace.wait_for_launch(provider).await;
        assert_eq!(
            workspace
                .owner
                .screen()
                .setup
                .as_ref()
                .map(|setup| &setup.panel),
            Some(&panel)
        );

        workspace
            .client
            .submit(cate_model::Batch {
                operations: vec![cate_model::Operation::RemovePanel { id: panel.clone() }],
                discard: [(panel.clone(), cate_model::Discard::Anything)].into(),
            })
            .unwrap();
        while workspace
            .client
            .session()
            .core()
            .projection()
            .unwrap()
            .confirmed()
            .document
            .panels
            .contains_key(&panel)
        {
            workspace.step().await;
        }
        workspace.wanted.retain(|demanded| demanded != &panel);
        workspace.step().await;
        workspace.wait_for_setup_to_clear().await;
        assert!(!workspace.terminals.panes().contains_key(&panel));

        let screen = workspace.owner.screen();
        assert!(screen.setup_watched);
        assert!(screen.setup.is_none() && screen.setup_failed.is_none());
        assert_eq!(
            setup_action(Some(true), Some(workspace.setup(provider))),
            initial_action
        );
        assert_eq!(workspace.launches(provider), ["login --device-auth"]);
    })
    .await
    .expect("closed native provider setup terminal deadline");
}

#[tokio::test]
#[ignore = "gap: native-auto-hook-status-without-provider-config"]
async fn hooks_that_are_on_report_an_unconfigured_workspace_when_codex_has_no_config() {
    let provider = AgentProvider::Codex;
    let mut workspace = SetupWorkspace::open(&[provider], None).await;
    workspace.wait_for_hook_policy().await;
    let screen = workspace.owner.screen();
    let installed = screen
        .agents
        .as_ref()
        .map(|agents| agents.contains(&provider));
    assert_eq!(installed, Some(true));
    let mode = screen.hook_mode(provider);
    assert_eq!(mode, Some(cate_model::AgentHookMode::On));
    assert!(!workspace.workspace.join(".codex").exists());
    assert!(
        !workspace
            .workspace
            .parent()
            .unwrap()
            .join("h/.codex")
            .exists()
    );
    assert!(workspace.launches(provider).is_empty());

    assert_eq!(
        status(installed, mode),
        "Not configured in this workspace",
        "the native Providers row should reflect the absent config in Auto"
    );
}

#[tokio::test]
async fn shared_native_agent_roster_keeps_codex_until_refresh_then_publishes_claude_code() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let codex = AgentProvider::Codex;
        let claude = AgentProvider::ClaudeCode;
        let mut workspace = SetupWorkspace::launch_runtime(&[codex], Discovery::TerminalPath).await;
        workspace.connect().await;
        workspace.wait_for_inspection().await;
        assert_eq!(
            workspace.owner.screen().agents.as_deref(),
            Some(&[codex][..])
        );
        assert!(!workspace.owner.screen().setup_watched);

        let bin = workspace.workspace.parent().unwrap().join("bin");
        fs::rename(
            bin.join(codex.definition().executable),
            bin.join(claude.definition().executable),
        )
        .unwrap();
        for _ in 0..4 {
            workspace.step().await;
            assert_eq!(
                workspace.owner.screen().agents.as_deref(),
                Some(&[codex][..])
            );
        }

        workspace.owner.refresh(&mut workspace.client);
        while workspace.owner.screen().agents.as_deref() != Some(&[claude][..])
            || !matches!(
                workspace.setup(claude).installation,
                AgentInstallation::Installed { .. }
            )
        {
            workspace.step().await;
        }
        assert_eq!(
            workspace.owner.screen().agents.as_deref(),
            Some(&[claude][..])
        );
        assert!(!matches!(
            workspace.setup(codex).installation,
            AgentInstallation::Installed { .. }
        ));
        assert!(workspace.launches(codex).is_empty());
        assert!(workspace.launches(claude).is_empty());
    })
    .await
    .expect("shared native agent roster refresh deadline");
}

/// Electron's "Review with…" in a terminal that is already open: its shell
/// ends and the agent runs in its place. One that runs a program is refused.
#[tokio::test]
async fn a_review_takes_over_an_open_terminal_but_not_a_busy_one() {
    tokio::time::timeout(Duration::from_secs(60), async {
        let provider = AgentProvider::Codex;
        let bridge = std::env::var_os("CATE_TEST_CLI").expect("inject the Cargo-built cate CLI");
        let mut workspace = SetupWorkspace::open(&[provider], Some(bridge.into())).await;
        let codex = workspace.workspace.parent().unwrap().join("bin/codex");
        fs::write(codex, TYPED_CODEX).unwrap();
        // The first agent makes the terminal; it runs there, so it is busy.
        let panel = workspace.start(provider, None);
        workspace.wait_until_running(&panel).await;
        workspace.wait_for_launch(provider).await;
        let session = |workspace: &SetupWorkspace| {
            workspace.terminals.panes()[&workspace.wanted[0]]
                .session
                .clone()
        };
        let first = session(&workspace);
        let review = |workspace: &mut SetupWorkspace, prompt: &str| {
            let epoch = super::super::layout_session::editable_epoch(&workspace.client)
                .unwrap()
                .clone();
            let document = &workspace
                .client
                .session()
                .core()
                .projection()
                .unwrap()
                .confirmed()
                .document;
            let record = document.panels[&workspace.wanted[0]].clone();
            workspace.owner.pick_review(
                &mut workspace.client,
                epoch,
                provider,
                prompt.into(),
                Operation::ReplacePanel {
                    id: workspace.wanted[0].clone(),
                    panel: record,
                },
            )
        };
        review(&mut workspace, "Too early").unwrap();
        let refused = loop {
            workspace.step_runtime().await;
            if let Some(notice) = workspace
                .owner
                .reconcile(Some(&mut workspace.client), &workspace.terminals)
            {
                break notice;
            }
        };
        assert_eq!(refused, super::TERMINAL_BUSY);
        assert_eq!(
            session(&workspace).id,
            first.id,
            "the program keeps running"
        );
        assert_eq!(workspace.launches(provider).len(), 1);

        // Stopped, the terminal is free again.
        workspace.force_fixture_stop(&panel).await;
        workspace
            .until("the stop", |workspace| {
                session(workspace).state == SessionState::Exited
            })
            .await;
        review(&mut workspace, "Review the edits").unwrap();
        workspace
            .until("the second launch", |workspace| {
                workspace.launches(provider).len() == 2
            })
            .await;
        let typed = workspace.workspace.join("codex.typed");
        workspace
            .until("the prompt", |_| {
                typed_text(&typed) == "Review the edits\r"
            })
            .await;
        assert_ne!(session(&workspace).id, first.id, "the shell was replaced");
        let projection = workspace.client.session().core().projection().unwrap();
        let panels = &projection.confirmed().document.panels;
        assert_eq!(panels.len(), 1, "no other terminal was made");
        assert_eq!(panels[&panel].title, "Terminal");
    })
    .await
    .expect("reused terminal review deadline");
}

/// Legacy "starts a terminal review with the selected edits".
#[tokio::test]
async fn a_review_starts_the_agent_with_its_prompt_in_a_named_terminal() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let provider = AgentProvider::Codex;
        let bridge = std::env::var_os("CATE_TEST_CLI").expect("inject the Cargo-built cate CLI");
        let mut workspace = SetupWorkspace::open(&[provider], Some(bridge.into())).await;
        let codex = workspace.workspace.parent().unwrap().join("bin/codex");
        fs::write(codex, TYPED_CODEX).unwrap();
        assert_eq!(
            workspace
                .client
                .agent_review_prompt(&Default::default())
                .await,
            Err("There are no recorded edits to review.".into())
        );
        let panel = PanelId::new("review-agent-terminal").unwrap();
        let epoch = super::super::layout_session::editable_epoch(&workspace.client)
            .unwrap()
            .clone();
        // Shell syntax stays literal, up to the longest prompt a start takes.
        let mut prompt = "Review $HOME `edits` ".to_owned();
        prompt.push_str(&"x".repeat(cate_protocol::agent_rpc::MAX_PROMPT_BYTES - prompt.len()));
        workspace
            .owner
            .pick_review(
                &mut workspace.client,
                epoch,
                provider,
                prompt.clone(),
                Operation::CreatePanel {
                    id: panel.clone(),
                    panel: Panel {
                        kind: PanelKind::Terminal,
                        title: "Terminal".into(),
                        canvas: None,
                        worktree: None,
                        fields: Default::default(),
                    },
                    target: PlacementTarget::window(WindowId::main()),
                },
            )
            .unwrap();
        workspace.wanted.push(panel.clone());
        workspace.wait_until_running(&panel).await;
        workspace.wait_for_launch(provider).await;
        assert_eq!(workspace.launches(provider), [""]);
        // Cate types it into the open session, then presses Enter.
        prompt.push('\r');
        let typed = workspace.workspace.join("codex.typed");
        let received = tokio::time::timeout(Duration::from_secs(15), async {
            while typed_text(&typed) != prompt {
                workspace.step().await;
            }
        })
        .await;
        let length = typed_text(&typed).len();
        assert!(
            received.is_ok(),
            "the agent received {length:?} of {} bytes",
            prompt.len()
        );
        let document = &workspace
            .client
            .session()
            .core()
            .projection()
            .unwrap()
            .confirmed()
            .document;
        assert_eq!(document.panels[&panel].title, "Review changes");
    })
    .await
    .expect("review agent launch deadline");
}

#[tokio::test]
async fn native_agent_launch_reports_progress_and_refuses_a_second_start_until_reply() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let provider = AgentProvider::Codex;
        let mut workspace = SetupWorkspace::open(&[provider], None).await;
        let panel = workspace.start(provider, None);
        assert_eq!(workspace.owner.screen().starting, Some(provider));
        assert!(workspace.launches(provider).is_empty());
        let confirmed = workspace
            .client
            .session()
            .core()
            .projection()
            .unwrap()
            .confirmed();
        assert!(!confirmed.document.panels.contains_key(&panel));
        let second = PanelId::new("second-agent-terminal").unwrap();
        let epoch = super::super::layout_session::editable_epoch(&workspace.client)
            .unwrap()
            .clone();
        let refused = workspace.owner.pick(
            &mut workspace.client,
            epoch,
            provider,
            None,
            Operation::CreatePanel {
                id: second.clone(),
                panel: Panel {
                    kind: PanelKind::Terminal,
                    title: "Second Terminal".into(),
                    canvas: None,
                    worktree: None,
                    fields: Default::default(),
                },
                target: PlacementTarget::window(WindowId::main()),
            },
        );
        assert_eq!(refused.unwrap_err(), "Another agent is still starting.");
        assert_eq!(workspace.owner.screen().starting, Some(provider));

        workspace.wait_until_running(&panel).await;
        workspace.wait_for_launch(provider).await;
        while workspace.owner.screen().starting.is_some() {
            workspace.step().await;
        }
        let running = &workspace.terminals.panes()[&panel];
        assert_eq!(running.session.id.panel, panel);
        assert_eq!(running.session.state, SessionState::Running);
        assert!(running.session.terminal.is_some());
        assert_eq!(workspace.launches(provider), [""]);
        let confirmed = workspace
            .client
            .session()
            .core()
            .projection()
            .unwrap()
            .confirmed();
        assert!(confirmed.document.panels.contains_key(&panel));
        assert!(!confirmed.document.panels.contains_key(&second));
        workspace.force_fixture_stop(&panel).await;
    })
    .await
    .expect("native agent startup progress deadline");
}

#[tokio::test]
#[ignore = "gap: native-agent-hook-inspection-error-notice"]
async fn providers_report_a_real_hook_policy_inspection_failure() {
    use cate_protocol::{RpcErrorCode, agent_rpc::HookModeChange};

    tokio::time::timeout(Duration::from_secs(12), async {
        let provider = AgentProvider::Codex;
        let mut workspace = SetupWorkspace::open(&[provider], None).await;
        workspace.wait_for_hook_policy().await;
        let good_policy = workspace.owner.screen().hooks.as_ref().unwrap().clone();
        assert!(good_policy.overrides.is_empty());

        let data = DataPaths::new(&workspace.workspace.parent().unwrap().join("d")).unwrap();
        let paths = WorkspacePaths::new(&workspace.workspace, &data).unwrap();
        let policy_path = paths.directory().join("agent-hook-policy.json");
        assert!(!policy_path.exists());
        fs::write(&policy_path, b"{").unwrap();

        assert!(workspace.client.request_agent_hooks(None));
        let source_error = loop {
            workspace.step_runtime().await;
            if let Some(result) = workspace.client.take_agent_hooks() {
                break result.unwrap_err();
            }
        };
        assert_eq!(source_error, RpcErrorCode::Internal);

        // A fresh Providers owner starts with no previously resolved policy.
        workspace.owner = AgentSpawn::default();
        workspace.watch(true);
        assert!(
            workspace
                .owner
                .reconcile(Some(&mut workspace.client), &workspace.terminals)
                .is_none()
        );

        // The native request lane refuses writes while the read is outstanding.
        // Queue an unchanged On only after that real read reply has arrived.
        let unchanged = HookModeChange {
            expected: good_policy.cursor.clone(),
            provider,
            mode: AgentHookMode::On,
        };
        assert!(
            !workspace
                .client
                .request_agent_hooks(Some(unchanged.clone()))
        );
        loop {
            workspace.step_runtime().await;
            if workspace
                .client
                .request_agent_hooks(Some(unchanged.clone()))
            {
                break;
            }
        }
        let notice = workspace
            .owner
            .reconcile(Some(&mut workspace.client), &workspace.terminals);
        assert!(workspace.owner.screen().hooks.is_none());

        fs::remove_file(&policy_path).unwrap();
        workspace.wait_for_hook_policy().await;
        assert_eq!(workspace.owner.screen().hooks.as_ref(), Some(&good_policy));
        assert!(
            notice
                .as_deref()
                .is_some_and(|text| text.contains("Could not check agent activity")),
            "the real hook-policy inspection returned Internal but Providers reported {notice:?}"
        );
    })
    .await
    .expect("native Providers hook-policy inspection deadline");
}
