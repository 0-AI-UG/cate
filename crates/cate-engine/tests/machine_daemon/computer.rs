//! The computer's agent CLIs: one owner for all its workspaces. A fake login
//! shell and fake CLIs stand for the person's.
use super::*;
use cate_model::{
    Batch, ClientId, Operation, Panel, PanelId, PanelKind, PlacementTarget, WindowId,
};
use cate_protocol::{
    DocumentMutation, OperationKey, document_rpc,
    runtime_rpc::{
        self as runtime, AgentSetupRun, AgentSetupStatus, ComputerAgents, ComputerAgentsQuery,
        ComputerCursor,
    },
    terminal_rpc::{self as terminal, AgentInstallation, AgentSignIn},
    terminal_screen::Size,
    trust_rpc::TrustChange,
};
use std::{collections::BTreeMap, os::unix::fs::PermissionsExt};

const SECRET: &str = "fixture-login-secret";
const ASK: ComputerAgentsQuery = ComputerAgentsQuery { refresh: false };

fn script(path: &Path, body: &str) {
    std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
}

/// A login shell that alone knows where the CLIs are, and the CLIs, which note
/// what ran them.
fn computer(root: &Path) -> cate_engine::ComputerConfig {
    let (bin, home, login) = (root.join("bin"), root.join("home"), root.join("login"));
    for folder in [&bin, &home, &login] {
        std::fs::create_dir(folder).unwrap();
    }
    let shell = login.join("sh");
    script(
        &shell,
        &format!(
            "echo run >> '{root}/logins'\nPATH='{bin}'; FIXTURE_TOKEN={SECRET}; export PATH FIXTURE_TOKEN\nexec /bin/sh -c \"$2\"",
            root = root.display(),
            bin = bin.display(),
        ),
    );
    let noted = format!(
        "[ \"$FIXTURE_TOKEN\" = {SECRET} ] || exit 9\nprintf '%s %s\\n' \"$*\" \"$PWD\" >> '{}/probes'",
        root.display()
    );
    script(
        &bin.join("claude"),
        &format!(
            "{noted}\nif [ \"$1\" = --version ]; then echo 2.0.0; else echo '{{\"loggedIn\":true,\"subscriptionType\":\"max\",\"email\":\"a@b.invalid\"}}'; fi"
        ),
    );
    script(
        &bin.join("codex"),
        &format!(
            "{noted}\ncase \"$1\" in --version) echo codex 1.0.0;; login) echo 'Logged in using ChatGPT';; app-server) read one; echo '{{\"id\":1,\"result\":{{}}}}'; read two; read three; echo '{{\"id\":2,\"result\":{{\"account\":{{\"planType\":\"pro\",\"email\":\"a@b.invalid\"}}}}}}';; esac"
        ),
    );
    script(
        &bin.join("gh"),
        &format!(
            "{noted}\ncase \"$1\" in --version) echo 'gh version 2.0.0';; auth) exit 0;; api) echo fixture-account;; esac"
        ),
    );
    cate_engine::ComputerConfig {
        shell: Some(cate_engine::TerminalShellProfile {
            preferred: Some(cate_engine::ShellCandidate {
                program: shell,
                args: vec![],
            }),
            fallbacks: vec![],
            home,
            terminal_type: "xterm-256color".into(),
            environment: BTreeMap::from([("PATH".into(), "/nowhere".into())]),
        }),
        login: Some("/usr/bin/env".into()),
        profiles: None,
        model_rates: false,
    }
}

fn lines(path: PathBuf) -> Vec<String> {
    std::fs::read_to_string(path).map_or_else(
        |_| Vec::new(),
        |text| text.lines().map(str::to_owned).collect(),
    )
}

fn codex_plan(answer: &ComputerAgents) -> Option<&str> {
    answer
        .agents
        .as_ref()?
        .iter()
        .find_map(|agent| match (agent.provider, &agent.sign_in) {
            (cate_model::AgentProvider::Codex, AgentSignIn::SignedIn { plan, .. }) => {
                plan.as_deref()
            }
            _ => None,
        })
}

#[test]
fn every_workspace_gets_the_computers_agent_clis() {
    run(async {
        let mut machine = Machine::new();
        let root = machine.fixture.root().canonicalize().unwrap();
        machine.computer = computer(&root);
        let (one, two) = (machine.folder("one"), machine.folder("two"));
        machine.start();
        let mut control = machine.control().await;
        let (one, two) = (control.add(&one).await, control.add(&two).await);

        let first = control.call::<runtime::ComputerAgentsState>(&ASK).await;
        let agents = first.agents.as_ref().expect("inspected");
        assert_eq!(agents.len(), 4);
        assert!(matches!(
            agents[0].installation,
            AgentInstallation::Installed { .. }
        ));
        assert_eq!(agents[2].installation, AgentInstallation::Missing);
        assert!(!format!("{first:?}").contains(SECRET));
        // The computer's clients get the account; Debug output never does.
        assert!(!format!("{first:?}").contains("a@b.invalid"));
        assert!(
            serde_json::to_string(&first)
                .unwrap()
                .contains("a@b.invalid")
        );
        // The account of Codex follows its login status.
        let mut enriched = first.clone();
        while codex_plan(&enriched) != Some("pro") {
            enriched = control
                .call::<runtime::PollComputerAgents>(&ComputerCursor {
                    epoch: enriched.epoch.clone(),
                    revision: enriched.revision,
                })
                .await;
        }
        let home = root.join("home").display().to_string();
        let probes = lines(root.join("probes"));
        assert!(
            probes.iter().all(|probe| probe.ends_with(&home)),
            "{probes:?}"
        );

        // Both workspaces get the same answer, fresh enough to probe nothing,
        // under the computer's epoch and not their own.
        for (id, key) in [(one, 1), (two, 1)] {
            let mut peer = machine.workspace(&id, key).await.unwrap();
            let answer = peer.call::<runtime::ComputerAgentsState>(&ASK).await;
            assert_eq!(answer, enriched);
        }
        assert_eq!(lines(root.join("probes")), probes);
        control
            .call::<runtime::ComputerAgentsState>(&ComputerAgentsQuery { refresh: true })
            .await;
        assert!(lines(root.join("probes")).len() > probes.len());
        assert_eq!(lines(root.join("logins")).len(), 1);

        // The limits are the computer's too: one read, then the same answer.
        let ask = runtime::ComputerLimitsQuery { refresh: false };
        let limits = control.call::<runtime::ComputerLimitsProbe>(&ask).await;
        assert_eq!(limits.epoch, first.epoch);
        assert_eq!(limits.limits.len(), 2);
        let read = lines(root.join("probes")).len();
        assert_eq!(
            control.call::<runtime::ComputerLimitsProbe>(&ask).await,
            limits
        );
        assert_eq!(lines(root.join("probes")).len(), read);

        // GitHub is the computer's account, the same for every workspace.
        use cate_protocol::github_rpc as github;
        let account = control.call::<github::Connection>(&()).await;
        assert_eq!(account.account.as_deref(), Some("fixture-account"));
        let id = control.add(&machine.folder("three")).await;
        let mut peer = machine.workspace(&id, 1).await.unwrap();
        assert_eq!(peer.call::<github::Connection>(&()).await, account);

        // Watched, the computer looks again by itself and tells what changed.
        let watched = control.call::<runtime::ComputerAgentsState>(&ASK).await;
        std::fs::remove_file(root.join("bin/claude")).unwrap();
        let mut changed = watched.clone();
        while matches!(
            changed.agents.as_ref().unwrap()[0].installation,
            AgentInstallation::Installed { .. }
        ) {
            changed = control
                .call::<runtime::PollComputerAgents>(&ComputerCursor {
                    epoch: changed.epoch.clone(),
                    revision: changed.revision,
                })
                .await;
        }

        // A peer that declared no client may not ask.
        let undeclared = NegotiatedConnection::connect(
            connect_local(&machine.socket()).await.unwrap(),
            VersionInfo::default(),
            deadline(),
        )
        .await
        .unwrap();
        let mut undeclared = Peer::new(undeclared);
        let refused = undeclared.send::<runtime::ComputerAgentsState>(&ASK).await;
        assert!(
            matches!(refused, Ok(Reply::Error(_)) | Err(_)),
            "{refused:?}"
        );
        let refused = undeclared
            .send::<runtime::ComputerLimitsProbe>(&runtime::ComputerLimitsQuery { refresh: false })
            .await;
        assert!(
            matches!(refused, Ok(Reply::Error(_)) | Err(_)),
            "{refused:?}"
        );
        let refused = undeclared.send::<github::Connection>(&()).await;
        assert!(
            matches!(refused, Ok(Reply::Error(_)) | Err(_)),
            "{refused:?}"
        );
        let start = github::GitHubLoginRequest {
            operation: github::GitHubLoginOperation::Start,
        };
        let refused = undeclared.send::<github::Login>(&start).await;
        assert!(
            matches!(refused, Ok(Reply::Error(_)) | Err(_)),
            "{refused:?}"
        );
        machine.stop().await;
    });
}

/// Opens a terminal panel in the workspace and returns its session.
async fn setup_panel(peer: &mut Peer, name: &str) -> terminal::SessionId {
    let cate_protocol::DocumentRpcResult::Value(snapshot) =
        peer.call::<document_rpc::Snapshot>(&()).await
    else {
        panic!("no snapshot");
    };
    let panel = PanelId::new(name).unwrap();
    peer.call::<document_rpc::Apply>(&DocumentMutation {
        epoch: snapshot.epoch.clone(),
        base_sequence: snapshot.sequence,
        key: OperationKey {
            client: ClientId::new(format!("machine-setups-{name}")).unwrap(),
            counter: 1,
        },
        batch: Batch {
            operations: vec![Operation::CreatePanel {
                id: panel.clone(),
                panel: Panel {
                    kind: PanelKind::Terminal,
                    title: "terminal".into(),
                    canvas: None,
                    worktree: None,
                    fields: Default::default(),
                },
                target: PlacementTarget::window(WindowId::main()),
            }],
            discard: Default::default(),
        },
    })
    .await;
    let sessions = peer.call::<terminal::Sessions>(&()).await.sessions;
    let session = sessions.into_iter().find(|one| one.id.panel == panel);
    session.unwrap().id
}

async fn sign_in(peer: &mut Peer, session: &terminal::SessionId) -> terminal::LaunchOutcome {
    peer.call::<terminal::LaunchAgent>(&terminal::AgentLaunchRequest {
        provider: cate_model::AgentProvider::Codex,
        setup: Some(terminal::AgentSetupAction::SignIn),
        prompt: None,
        terminal: terminal::ShellLaunchRequest {
            session: session.clone(),
            operation: 1,
            size: Size {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            },
            history_lines: 0,
            palette: terminal::LaunchPalette {
                ansi: [[10, 20, 30]; 16],
                foreground: [40, 50, 60],
                background: [1, 2, 3],
                cursor: [70, 80, 90],
            },
        },
    })
    .await
    .outcome
}

async fn setups(control: &mut Peer) -> (ComputerAgents, Vec<AgentSetupRun>) {
    let answer = control.call::<runtime::ComputerAgentsState>(&ASK).await;
    let setups = answer.setups.clone();
    (answer, setups)
}

#[test]
fn an_agent_cli_is_set_up_once_at_a_time_on_the_computer() {
    run(async {
        let mut machine = Machine::new();
        let root = machine.fixture.root().canonicalize().unwrap();
        machine.computer = computer(&root);
        // A sign-in that stays, until it is told how to end.
        script(
            &root.join("bin/codex"),
            &format!(
                "case \"$*\" in\n--version) echo codex 1.0.0;;\n'login status') echo 'Not logged in';;\n'login --device-auth') while [ ! -f '{root}/end' ]; do /bin/sleep 0.02; done; exit 3;;\nesac",
                root = root.display(),
            ),
        );
        let (one, two) = (machine.folder("one"), machine.folder("two"));
        let profile = machine.computer.shell.clone().unwrap();
        machine.start_with(Arc::new(move |config: EngineConfig| {
            let profile = profile.clone();
            Box::pin(async move {
                let mut runtime = config.start_local_terminals_with_shell(profile).await?;
                runtime
                    .enable_agent_discovery(None)
                    .map_err(io::Error::other)?;
                let trust = runtime.trust();
                trust
                    .change(TrustChange {
                        expected: trust.current().cursor,
                        trusted: true,
                    })
                    .await
                    .map_err(io::Error::other)?;
                Ok(runtime)
            })
        }));
        // It has no workspace open.
        let mut control = machine.control().await;
        let (first_id, second_id) = (control.add(&one).await, control.add(&two).await);
        let mut first = machine.workspace(&first_id, 1).await.unwrap();
        let mut second = machine.workspace(&second_id, 1).await.unwrap();
        let running = setup_panel(&mut first, "first").await;
        let refused = setup_panel(&mut second, "second").await;

        let started = sign_in(&mut first, &running).await;
        assert!(matches!(started, terminal::LaunchOutcome::Started { .. }));
        let (_, runs) = setups(&mut control).await;
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].status, AgentSetupStatus::Running);
        assert_eq!(
            (runs[0].workspace.as_str(), runs[0].panel.as_ref()),
            (one.as_str(), Some(&running.panel))
        );
        // Asked from another workspace, it is the running one.
        assert_eq!(
            sign_in(&mut second, &refused).await,
            terminal::LaunchOutcome::Rejected {
                reason: terminal::LaunchRejection::SetupRunning
            }
        );
        assert_eq!(setups(&mut control).await.1, runs);

        // Cancel, from no workspace at all, ends its command.
        let (answer, _) = setups(&mut control).await;
        let cancelled = control
            .call::<runtime::CancelAgentSetup>(&runtime::CancelAgentSetupRequest {
                epoch: answer.epoch,
                id: runs[0].id,
            })
            .await;
        assert_eq!(cancelled.setups[0].status, AgentSetupStatus::Cancelled);
        while first.call::<terminal::Sessions>(&()).await.sessions[0].state
            == terminal::SessionState::Running
        {
            sleep(Duration::from_millis(10)).await;
        }

        // Then the other workspace may, and its command's failure is told.
        let started = sign_in(&mut second, &refused).await;
        assert!(matches!(started, terminal::LaunchOutcome::Started { .. }));
        std::fs::write(root.join("end"), "").unwrap();
        let failed = loop {
            let run = setups(&mut control).await.1.remove(0);
            if run.status != AgentSetupStatus::Running {
                break run;
            }
            sleep(Duration::from_millis(10)).await;
        };
        assert_eq!(failed.status, AgentSetupStatus::Failed);
        assert!(
            failed
                .message
                .unwrap()
                .contains("exited without completing")
        );
        std::fs::remove_file(root.join("end")).unwrap();

        // One whose workspace closes has failed.
        let closing = setup_panel(&mut first, "closing").await;
        let started = sign_in(&mut first, &closing).await;
        assert!(matches!(started, terminal::LaunchOutcome::Started { .. }));
        control
            .call::<rpc::Close>(&rpc::CloseWorkspace { id: first_id })
            .await;
        let run = setups(&mut control).await.1.remove(0);
        assert_eq!(run.status, AgentSetupStatus::Failed);
        assert!(run.message.unwrap().starts_with("The workspace closed"));
        machine.stop().await;
    });
}
