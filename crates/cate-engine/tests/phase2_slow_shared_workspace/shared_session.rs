use super::*;
use cate_client::{AgentReviewQuery, AgentReviewReply, SessionActionOutcome, TrustState};
use cate_engine::{ShellCandidate, TerminalShellProfile};
use cate_protocol::{
    agent_rpc::{EditHistoryPage, EditHistoryRequest, MAX_EDIT_HISTORY_PAGE},
    terminal_rpc as terminal,
    terminal_screen::Size,
    trust_rpc::TrustChange,
};

struct Workspace {
    _fixture: TestRun,
    a: LocalReconnectSession,
    b: LocalReconnectSession,
    stop: oneshot::Sender<()>,
    server: tokio::task::JoinHandle<io::Result<cate_engine::LocalServeReport>>,
    upstream: JoinSet<()>,
}

impl Workspace {
    async fn start() -> Self {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let project = fixture.root().join("project");
        let home = fixture.root().join("shell-home");
        fs::create_dir(&project).unwrap();
        fs::create_dir(&home).unwrap();
        let config = EngineConfig::new(&project, &fixture.root().join("d")).unwrap();
        let runtime = config
            .start_local_terminals_with_shell(TerminalShellProfile {
                preferred: Some(ShellCandidate {
                    program: "/bin/sh".into(),
                    args: vec!["-i".into()],
                }),
                fallbacks: vec![],
                home,
                terminal_type: "xterm-256color".into(),
                environment: [("PS1".into(), "lag-fixture> ".into())].into(),
            })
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
        drop(trust);
        let (stop, ending) = oneshot::channel();
        let server = tokio::spawn(runtime.serve(async { ending.await.unwrap() }));
        let mut upstream = JoinSet::new();
        let lagged = fixture.root().join("slow.sock");
        lagged_socket(&lagged, config.runtime.socket(), &mut upstream);
        let mut a = desktop("shared-session-fast", 81, config.runtime.socket());
        let mut b = desktop("shared-session-lagged", 82, lagged);
        for client in [&mut a, &mut b] {
            client.enable_trust().unwrap();
        }
        tokio::join!(settled(&mut a, 0), settled(&mut b, 0));
        timeout(WAIT, async {
            for client in [&mut a, &mut b] {
                while !client
                    .session()
                    .trust()
                    .is_some_and(|trust| trust.state() == TrustState::Trusted)
                {
                    client.step().await.unwrap();
                }
            }
        })
        .await
        .unwrap();
        Self {
            _fixture: fixture,
            a,
            b,
            stop,
            server,
            upstream,
        }
    }

    async fn finish(mut self) {
        drop((self.a, self.b));
        self.upstream.shutdown().await;
        self.stop.send(()).unwrap();
        timeout(WAIT, self.server).await.unwrap().unwrap().unwrap();
    }
}

fn target() -> PlacementTarget {
    PlacementTarget::Window {
        window: WindowId::main(),
        stack: DockId::new("shared-session").unwrap(),
    }
}

async fn observe_terminal(
    client: &mut LocalReconnectSession,
    panel: &PanelId,
    terminal: Option<u64>,
) -> terminal::SessionInfo {
    timeout(WAIT, async {
        loop {
            if let Some(state) =
                client
                    .session()
                    .terminal_sessions()
                    .catalog()
                    .and_then(|catalog| {
                        catalog
                            .sessions
                            .iter()
                            .find(|state| state.id.panel == *panel && state.terminal == terminal)
                    })
            {
                return state.clone();
            }
            client.refresh_terminal_sessions().unwrap();
            client.step().await.unwrap();
        }
    })
    .await
    .expect("terminal session did not reach the attached client")
}

#[tokio::test]
async fn a_command_sent_through_the_delayed_client_reaches_the_fast_clients_pty_screen() {
    let mut workspace = Workspace::start().await;
    let panel = PanelId::new("terminal").unwrap();
    submit(&mut workspace.a, terminal_at(&panel, target()));
    tokio::join!(settled(&mut workspace.a, 1), settled(&mut workspace.b, 1));
    let idle = observe_terminal(&mut workspace.a, &panel, None).await;
    assert_eq!(idle.state, terminal::SessionState::Idle);
    workspace
        .a
        .launch_terminal_shell(terminal::ShellLaunchRequest {
            session: idle.id.clone(),
            operation: 1,
            size: Size {
                rows: 14,
                cols: 120,
                pixel_width: 0,
                pixel_height: 0,
            },
            history_lines: 40,
            palette: terminal::LaunchPalette {
                ansi: [[0; 3]; 16],
                foreground: [255; 3],
                background: [0; 3],
                cursor: [255; 3],
            },
        })
        .unwrap();
    let launch = timeout(WAIT, async {
        loop {
            if let Some(result) = workspace.a.take_terminal_action_result() {
                break result.result.unwrap();
            }
            workspace.a.step().await.unwrap();
        }
    })
    .await
    .unwrap();
    let SessionActionOutcome::Shell {
        outcome: terminal::LaunchOutcome::Started { terminal },
        ..
    } = launch
    else {
        panic!("expected an actual running PTY: {launch:?}");
    };
    let (a, b) = tokio::join!(
        observe_terminal(&mut workspace.a, &panel, Some(terminal)),
        observe_terminal(&mut workspace.b, &panel, Some(terminal)),
    );
    assert_eq!(a.id, idle.id);
    assert_eq!(a, b);
    assert_eq!(b.state, terminal::SessionState::Running);
    let view = workspace.a.open_screen(terminal).unwrap();
    timeout(WAIT, async {
        while !workspace
            .b
            .session()
            .terminals()
            .catalog()
            .is_some_and(|catalog| {
                catalog
                    .terminals
                    .iter()
                    .any(|entry| entry.cursor.terminal == terminal && entry.exit.is_none())
            })
        {
            workspace.b.refresh_terminals().unwrap();
            workspace.b.step().await.unwrap();
        }
    })
    .await
    .unwrap();
    let input = b"echo slow-$((20+22))\r";
    let request = workspace
        .b
        .terminal_input(terminal, input.to_vec())
        .unwrap();
    timeout(WAIT, async {
        loop {
            if let Some(receipt) = workspace.b.take_terminal_result()
                && receipt.intent == request
            {
                assert!(receipt.result.is_ok());
                assert_eq!(receipt.accepted as usize, input.len());
                break;
            }
            workspace.b.step().await.unwrap();
        }
    })
    .await
    .unwrap();
    timeout(WAIT, async {
        loop {
            if let Some(frame) = workspace.a.session().screens().frame(view)
                && frame
                    .cells
                    .iter()
                    .map(|cell| cell.text.as_str())
                    .collect::<String>()
                    .contains("slow-42")
            {
                assert_eq!(frame.cursor.terminal, terminal);
                break;
            }
            workspace.a.step().await.unwrap();
        }
    })
    .await
    .expect("the fast peer did not see the computed response");
    workspace.finish().await;
}

#[tokio::test]
async fn a_delayed_client_reads_the_replacement_review_in_the_same_surface_placement() {
    let mut workspace = Workspace::start().await;
    let id = PanelId::new("surface-to-review").unwrap();
    let record = Panel {
        kind: PanelKind::Surface,
        title: "Surface".into(),
        canvas: None,
        worktree: None,
        fields: Default::default(),
    };
    submit(
        &mut workspace.a,
        Operation::CreatePanel {
            id: id.clone(),
            panel: record.clone(),
            target: target(),
        },
    );
    let (_, initial) = tokio::join!(settled(&mut workspace.a, 1), settled(&mut workspace.b, 1));
    assert_eq!(initial.document.panels[&id], record);
    let placement = initial.document.placements().unwrap()[&id].clone();
    submit(
        &mut workspace.a,
        Operation::ReplacePanel {
            id: id.clone(),
            panel: Panel {
                kind: PanelKind::Review,
                title: "Diff Review".into(),
                ..record
            },
        },
    );
    let (a, b) = tokio::join!(settled(&mut workspace.a, 2), settled(&mut workspace.b, 2));
    assert_eq!(a.document, b.document);
    assert_eq!(b.document.panels[&id].kind, PanelKind::Review);
    assert_eq!(b.document.placements().unwrap()[&id], placement);
    let (a, b) = tokio::join!(
        review_history(&mut workspace.a, &id),
        review_history(&mut workspace.b, &id)
    );
    assert_eq!(a, b);
    assert!(a.records.is_empty() && a.lines.is_empty() && a.next.is_none() && !a.incomplete);
    workspace.finish().await;
}

async fn review_history(client: &mut LocalReconnectSession, panel: &PanelId) -> EditHistoryPage {
    client.agent_review().submit(
        panel,
        AgentReviewQuery::History(EditHistoryRequest {
            checkout: None,
            source: None,
            before: None,
            limit: MAX_EDIT_HISTORY_PAGE,
        }),
    );
    timeout(WAIT, async {
        loop {
            if let Some(result) = client.agent_review().take_reply(panel) {
                let AgentReviewReply::History(history) = result.unwrap() else {
                    panic!("expected a settled native Review page");
                };
                return history;
            }
            client.step().await.unwrap();
        }
    })
    .await
    .expect("the Review owner did not publish its current history")
}
