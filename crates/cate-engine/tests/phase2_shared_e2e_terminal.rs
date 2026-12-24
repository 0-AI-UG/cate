#![cfg(unix)]

#[cfg(target_os = "macos")]
#[path = "phase2_shared_e2e_terminal/foreground_processes.rs"]
mod foreground_processes;
#[path = "phase2_shared_e2e_terminal/lifecycle_and_links.rs"]
mod lifecycle_and_links;
#[path = "phase2_shared_e2e_terminal/perf_stress.rs"]
mod perf_stress;
#[path = "phase2_shared_e2e_terminal/phase4_clipboard.rs"]
mod phase4_clipboard;
#[path = "phase2_shared_e2e_terminal/shared_session.rs"]
mod shared_session;
#[path = "phase2_shared_e2e_terminal/split_focus.rs"]
mod split_focus;

use cate_client::{
    DocumentConnectionState, PresenceView, ReconnectState, ScreenViewId, SessionActionId,
    SessionActionOutcome, SessionActionResult, TerminalConnectionIssue, TerminalInputEvent,
    TerminalKey, TerminalKeyEvent, TerminalKeyPhase,
};
use cate_desktop::{LocalDocumentSession, LocalReconnectSession};
use cate_engine::{EngineConfig, ScreenFeedMonitor, ShellCandidate, TerminalShellProfile};
use cate_model::{
    Batch, CanvasId, ClientId, Discard, Dock, DockId, NodeId, Operation, Panel, PanelId, PanelKind,
    PlacementTarget, Rect, WindowId,
};
use cate_protocol::{
    ClientDeclaration, ClientFeature, DocumentSnapshot,
    presence_rpc::Attention,
    runtime_rpc::{WorkspaceSettingChange, WorkspaceSettingsFeed},
    terminal_rpc as terminal,
    terminal_screen::{Cursor, Size},
    trust_rpc::TrustChange,
};
use cate_test_support::TestRun;
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    sync::oneshot,
    task::JoinHandle,
    time::{Instant, sleep, timeout},
};

const WAIT: Duration = Duration::from_secs(8);
const PROMPT: &str = "fixture> ";

struct SharedTerminal {
    fixture: TestRun,
    workspace: PathBuf,
    stop: oneshot::Sender<()>,
    server: JoinHandle<()>,
    a: LocalReconnectSession,
    b: LocalReconnectSession,
    session: terminal::SessionId,
    terminal: u64,
    a_screen: ScreenViewId,
    b_screen: ScreenViewId,
    screen_feeds: ScreenFeedMonitor,
    cold_attachment_elapsed: Duration,
    terminal_start_elapsed: Duration,
}

impl SharedTerminal {
    async fn start() -> Self {
        Self::start_with_workspace_files(0).await
    }

    async fn start_with_workspace_files(files: usize) -> Self {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().join("project");
        let home = fixture.root().join("shell-home");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&home).unwrap();
        if files > 0 {
            let source = root.join("src");
            fs::create_dir(&source).unwrap();
            for index in 0..files {
                fs::write(
                    source.join(format!("file-{index}.ts")),
                    format!("export const value{index} = {index};\n"),
                )
                .unwrap();
            }
        }
        let cold = Instant::now();
        let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
        let runtime = config
            .start_local_terminals_with_shell(private_shell_profile(home))
            .await
            .unwrap();
        let screen_feeds = runtime.screen_feed_monitor();
        let trust = runtime.trust();
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let (stop, stopped) = oneshot::channel();
        let server = tokio::spawn(async move {
            runtime
                .serve(async {
                    let _ = stopped.await;
                })
                .await
                .unwrap();
        });
        let mut a = connect(&config, "terminal-a", 71).await;
        let cold_attachment_elapsed = cold.elapsed();
        let mut b = connect(&config, "terminal-b", 72).await;
        let terminal_started = Instant::now();
        a.submit(seed_terminal()).unwrap();
        at_sequence(&mut a, 1).await;
        at_sequence(&mut b, 1).await;
        assert_eq!(confirmed(&a).document, confirmed(&b).document);
        let session = await_session(&mut a, &terminal_panel(), |entry| {
            entry.state == terminal::SessionState::Idle
        })
        .await
        .id;
        let outcome = launch_shell(&mut a, &session, 1).await;
        let terminal = launched(outcome);
        let a_screen = a.open_screen(terminal).unwrap();
        let b_screen = b.open_screen(terminal).unwrap();
        for (client, view) in [(&mut a, a_screen), (&mut b, b_screen)] {
            let entry = await_session(client, &terminal_panel(), |entry| {
                entry.state == terminal::SessionState::Running && entry.terminal == Some(terminal)
            })
            .await;
            assert_eq!(entry.id, session);
            let cursor = wait_screen(client, view, PROMPT.trim_end()).await;
            assert_eq!(cursor.terminal, terminal);
            await_terminal(client, terminal, |entry| {
                entry.exit.is_none() && !entry.blocked
            })
            .await;
        }
        Self {
            fixture,
            workspace: config.runtime.workspace().to_owned(),
            stop,
            server,
            a,
            b,
            session,
            terminal,
            a_screen,
            b_screen,
            screen_feeds,
            cold_attachment_elapsed,
            terminal_start_elapsed: terminal_started.elapsed(),
        }
    }

    async fn finish(self) {
        drop(self.a);
        drop(self.b);
        self.stop.send(()).unwrap();
        timeout(WAIT, self.server).await.unwrap().unwrap();
    }
}

fn private_shell_profile(home: PathBuf) -> TerminalShellProfile {
    TerminalShellProfile {
        preferred: Some(ShellCandidate {
            program: "/bin/sh".into(),
            args: vec!["-i".into()],
        }),
        fallbacks: vec![],
        home,
        terminal_type: "xterm-256color".into(),
        environment: [("PS1".into(), PROMPT.into()), ("LC_ALL".into(), "C".into())].into(),
    }
}

#[tokio::test]
#[ignore = "gap: terminal-screen-echo-exceeds-legacy-latency"]
async fn cold_workspace_attachment_and_twenty_native_screen_round_trips_meet_the_legacy_budgets() {
    let mut fixture = SharedTerminal::start_with_workspace_files(200).await;
    let mut echoes = Vec::with_capacity(20);
    for index in 0..20 {
        let marker = format!("{}QZ", 7000 + index);
        let command = format!("echo $((7000+{index}))QZ\r");
        let started = Instant::now();
        raw_input(&mut fixture.a, fixture.terminal, command.as_bytes()).await;
        let frame = wait_screen(&mut fixture.a, fixture.a_screen, &marker).await;
        assert_eq!(frame.terminal, fixture.terminal);
        echoes.push(started.elapsed());
        sleep(Duration::from_millis(50)).await;
    }
    echoes.sort_unstable();
    let config = EngineConfig::new(&fixture.workspace, &fixture.fixture.root().join("d")).unwrap();
    let started = Instant::now();
    let mut attached = connect(&config, "warm-attachment", 73).await;
    let screen = attached.open_screen(fixture.terminal).unwrap();
    let retained = wait_screen(&mut attached, screen, "7019QZ").await;
    let warm_elapsed = started.elapsed();
    assert_eq!(retained.terminal, fixture.terminal);
    assert_eq!(retained.epoch, confirmed(&fixture.a).epoch);
    let cold_elapsed = fixture.cold_attachment_elapsed;
    let terminal_elapsed = fixture.terminal_start_elapsed;
    let p50 = echoes[10];
    let p90 = echoes[18];
    drop(attached);
    fixture.finish().await;
    println!(
        "cold attachment {cold_elapsed:?}, first terminal {terminal_elapsed:?}, screen echo p50 {p50:?}, p90 {p90:?}, warm attachment {warm_elapsed:?}",
    );
    assert!(cold_elapsed < Duration::from_secs(2));
    assert!(warm_elapsed < Duration::from_secs(5));
    assert!(
        p90 < Duration::from_millis(60),
        "the native screen echo p90 {p90:?} exceeded the 60 ms allowance"
    );
}

fn terminal_panel() -> PanelId {
    PanelId::new("shared-term").unwrap()
}
fn terminal_node() -> NodeId {
    NodeId::new("terminal-node").unwrap()
}
fn canvas() -> CanvasId {
    CanvasId::new("canvas").unwrap()
}

fn panel(kind: PanelKind, title: &str, canvas: Option<CanvasId>) -> Panel {
    Panel {
        kind,
        title: title.into(),
        canvas,
        worktree: None,
        fields: Default::default(),
    }
}

fn seed_terminal() -> Batch {
    Batch {
        operations: vec![
            Operation::CreatePanel {
                id: PanelId::new("canvas-panel").unwrap(),
                panel: panel(PanelKind::Canvas, "Shared Canvas", Some(canvas())),
                target: PlacementTarget::Window {
                    window: WindowId::main(),
                    stack: DockId::new("main-dock").unwrap(),
                },
            },
            Operation::CreatePanel {
                id: terminal_panel(),
                panel: panel(PanelKind::Terminal, "Shared live shell", None),
                target: PlacementTarget::CanvasNode {
                    canvas: canvas(),
                    node: terminal_node(),
                    stack: DockId::new("terminal-dock").unwrap(),
                    rect: Rect {
                        x: 80.0,
                        y: 80.0,
                        width: 640.0,
                        height: 480.0,
                    },
                },
            },
        ],
        discard: Default::default(),
    }
}

async fn connect(config: &EngineConfig, name: &str, public_key: u8) -> LocalReconnectSession {
    let mut client = LocalReconnectSession::new(
        LocalDocumentSession::new(ClientId::new(name).unwrap()),
        config.runtime.socket(),
        ClientDeclaration {
            public_key: vec![public_key],
            name: name.into(),
            features: vec!["canvas".into()],
        },
    );
    client.enable_trust().unwrap();
    timeout(WAIT, async {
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

fn confirmed(client: &LocalReconnectSession) -> &DocumentSnapshot {
    client.session().core().projection().unwrap().confirmed()
}

async fn at_sequence(client: &mut LocalReconnectSession, sequence: u64) {
    timeout(WAIT, async {
        while confirmed(client).sequence < sequence {
            client.step().await.unwrap();
            assert!(
                client.session().core().issue().is_none(),
                "document edit failed with {:?}",
                client.session().core().issue()
            );
        }
    })
    .await
    .unwrap();
    assert_eq!(confirmed(client).sequence, sequence);
}

fn frame_text(frame: &cate_protocol::terminal_screen::Frame) -> String {
    frame.cells.iter().map(|cell| cell.text.as_str()).collect()
}

async fn wait_screen(
    client: &mut LocalReconnectSession,
    view: ScreenViewId,
    expected: &str,
) -> Cursor {
    wait_screen_for(client, view, expected, WAIT).await
}

async fn wait_screen_for(
    client: &mut LocalReconnectSession,
    view: ScreenViewId,
    expected: &str,
    deadline: Duration,
) -> Cursor {
    timeout(deadline, async {
        loop {
            if let Some(frame) = client.session().screens().frame(view)
                && frame_text(frame).contains(expected)
            {
                return frame.cursor.clone();
            }
            client.step().await.unwrap();
        }
    })
    .await
    .unwrap_or_else(|_| {
        let last = client.session().screens().frame(view).map(frame_text);
        panic!("expected screen text {expected:?}, last frame {last:?}");
    })
}

async fn await_session(
    client: &mut LocalReconnectSession,
    panel: &PanelId,
    matches: impl Fn(&terminal::SessionInfo) -> bool,
) -> terminal::SessionInfo {
    timeout(WAIT, async {
        loop {
            if let Some(entry) = client.session().terminal_sessions().catalog()
                .and_then(|cat| cat.sessions.iter().find(|entry| &entry.id.panel == panel && matches(entry))) {
                return entry.clone();
            }
            client.refresh_terminal_sessions().unwrap();
            tokio::select! { progress = client.step() => { progress.unwrap(); }, _ = sleep(Duration::from_millis(40)) => {} }
        }
    }).await.expect("expected terminal session state")
}

async fn await_terminal(
    client: &mut LocalReconnectSession,
    terminal: u64,
    matches: impl Fn(&terminal::TerminalInfo) -> bool,
) -> terminal::TerminalInfo {
    timeout(WAIT, async {
        loop {
            if let Some(entry) = client.session().terminals().catalog()
                .and_then(|cat| cat.terminals.iter().find(|entry| entry.cursor.terminal == terminal && matches(entry))) {
                return entry.clone();
            }
            client.refresh_terminals().unwrap();
            tokio::select! { progress = client.step() => { progress.unwrap(); }, _ = sleep(Duration::from_millis(40)) => {} }
        }
    }).await.expect("expected live PTY catalog observation")
}

async fn action_result(
    client: &mut LocalReconnectSession,
    action: SessionActionId,
) -> SessionActionResult {
    let result = timeout(WAIT, async {
        loop {
            if let Some(result) = client.take_terminal_action_result() {
                return result;
            }
            client.step().await.unwrap();
        }
    })
    .await
    .expect("expected terminal lifecycle receipt");
    assert_eq!(result.action, action);
    assert!(!result.uncertain);
    result
}

async fn launch_shell(
    client: &mut LocalReconnectSession,
    session: &terminal::SessionId,
    operation: u64,
) -> SessionActionResult {
    let action = client
        .launch_terminal_shell(shell_request(session, operation))
        .expect("desktop shell launch should accept the current session");
    let receipt = action_result(client, action).await;
    assert_eq!(receipt.operation, operation);
    assert_eq!(&receipt.session, session);
    receipt
}

fn shell_request(session: &terminal::SessionId, operation: u64) -> terminal::ShellLaunchRequest {
    terminal::ShellLaunchRequest {
        session: session.clone(),
        operation,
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
    }
}

fn launched(receipt: SessionActionResult) -> u64 {
    let Ok(SessionActionOutcome::Shell {
        outcome: terminal::LaunchOutcome::Started { terminal },
        ..
    }) = receipt.result
    else {
        panic!(
            "expected a fresh running PTY, observed {:?}",
            receipt.result
        );
    };
    terminal
}

/// Restart Terminal: the panel replaced by its own record, whatever it runs.
/// Returns its new, still idle session.
async fn restart_panel(
    client: &mut LocalReconnectSession,
    previous: &terminal::SessionId,
) -> terminal::SessionId {
    let panel = confirmed(client).document.panels[&terminal_panel()].clone();
    client
        .submit(Batch {
            operations: vec![Operation::ReplacePanel {
                id: terminal_panel(),
                panel,
            }],
            discard: [(terminal_panel(), Discard::Anything)].into(),
        })
        .unwrap();
    await_session(client, &terminal_panel(), |entry| {
        entry.id != *previous && entry.state == terminal::SessionState::Idle
    })
    .await
    .id
}

async fn stop_shell(
    client: &mut LocalReconnectSession,
    session: &terminal::SessionId,
    operation: u64,
    discard: bool,
) -> terminal::StopOutcome {
    let action = client
        .stop_terminal(terminal::StopRequest {
            session: session.clone(),
            operation,
            discard,
        })
        .unwrap();
    let receipt = action_result(client, action).await;
    assert_eq!(receipt.operation, operation);
    assert_eq!(&receipt.session, session);
    let SessionActionOutcome::Stop(outcome) = receipt.result.unwrap() else {
        panic!("expected the typed stop receipt");
    };
    outcome
}

fn type_command(client: &mut LocalReconnectSession, view: ScreenViewId, command: &str) {
    let cursor = client
        .session()
        .screens()
        .frame(view)
        .unwrap()
        .cursor
        .clone();
    assert!(
        client
            .terminal_event(view, &cursor, TerminalInputEvent::Text(command))
            .unwrap()
            .is_some()
    );
    assert!(
        client
            .terminal_event(
                view,
                &cursor,
                TerminalInputEvent::Key(TerminalKeyEvent {
                    key: TerminalKey::Enter,
                    modifiers: 0,
                    phase: TerminalKeyPhase::Press,
                    text: None,
                    shifted: None,
                    base_layout: None,
                })
            )
            .unwrap()
            .is_some()
    );
}

async fn raw_input(client: &mut LocalReconnectSession, terminal: u64, input: &[u8]) {
    let intent = client.terminal_input(terminal, input.to_vec()).unwrap();
    let result = timeout(WAIT, async {
        loop {
            if let Some(result) = client.take_terminal_result()
                && result.intent == intent
            {
                return result;
            }
            client.step().await.unwrap();
        }
    })
    .await
    .expect("expected accepted input receipt");
    assert!(
        result.result.is_ok(),
        "input failed with {:?}",
        result.result
    );
    assert_eq!(result.terminal, terminal);
    assert_eq!(result.accepted as usize, input.len());
    assert!(!result.uncertain);
}

#[tokio::test]
async fn two_desktop_sessions_share_a_runtime_and_observe_each_others_canvas_changes() {
    let mut fixture = SharedTerminal::start().await;
    for session in [&fixture.a, &fixture.b] {
        assert!(matches!(session.state(), ReconnectState::Live { .. }));
    }
    assert_eq!(confirmed(&fixture.a).epoch, confirmed(&fixture.b).epoch);
    let node = &confirmed(&fixture.b).document.canvases[&canvas()].nodes[&terminal_node()];
    let Dock::Stack { panels, .. } = &node.dock else {
        panic!("the remote terminal should occupy one Canvas node");
    };
    assert_eq!(panels, &[terminal_panel()]);
    assert_eq!((node.rect.x, node.rect.y), (80.0, 80.0));

    let moved = Rect {
        x: 640.0,
        y: 360.0,
        ..node.rect
    };
    fixture
        .b
        .submit(Batch {
            operations: vec![Operation::SetNodeRect {
                canvas: canvas(),
                node: terminal_node(),
                rect: moved,
            }],
            discard: Default::default(),
        })
        .unwrap();
    at_sequence(&mut fixture.b, 2).await;
    at_sequence(&mut fixture.a, 2).await;
    let node = &confirmed(&fixture.a).document.canvases[&canvas()].nodes[&terminal_node()];
    assert_eq!(node.rect, moved);
    assert_eq!(
        confirmed(&fixture.a).document,
        confirmed(&fixture.b).document
    );
    fixture.finish().await;
}

#[tokio::test]
async fn the_second_desktop_observes_the_first_desktops_admitted_canvas_capability() {
    let mut fixture = SharedTerminal::start().await;
    for client in [&mut fixture.a, &mut fixture.b] {
        assert!(client.enable_presence().unwrap());
        client
            .publish_presence(
                PresenceView {
                    viewed: [terminal_panel()].into(),
                    focused: Some(terminal_panel()),
                    attention: Attention::Active,
                },
                true,
            )
            .unwrap();
    }
    let (publisher, observer) = (&mut fixture.a, &mut fixture.b);
    timeout(WAIT, async {
        loop {
            if let Some(snapshot) = observer
                .session()
                .presence()
                .and_then(|presence| presence.projection().snapshot())
                .filter(|snapshot| snapshot.entries.len() == 2)
            {
                let first = snapshot
                    .entries
                    .iter()
                    .find(|entry| entry.name == "terminal-a")
                    .unwrap();
                let second = snapshot
                    .entries
                    .iter()
                    .find(|entry| entry.name == "terminal-b")
                    .unwrap();
                assert_ne!(first.connection, second.connection);
                assert_ne!(first.device, second.device);
                assert_eq!(second.connection, snapshot.connection);
                assert_eq!(second.device, snapshot.local_device);
                assert_eq!(first.features, [ClientFeature::Canvas].into());
                assert_eq!(first.focused.as_ref(), Some(&terminal_panel()));
                break;
            }
            tokio::select! {
                progress = publisher.step() => { progress.unwrap(); }
                progress = observer.step() => { progress.unwrap(); }
            }
        }
    })
    .await
    .expect("the second local session must observe both connected clients");
    fixture.finish().await;
}

#[tokio::test]
async fn both_peers_attach_to_one_pty_and_see_typed_commands_from_each_other() {
    let mut fixture = SharedTerminal::start().await;
    type_command(&mut fixture.b, fixture.b_screen, "echo from-b-$((20+22))");
    wait_screen(&mut fixture.b, fixture.b_screen, "from-b-42").await;
    assert_eq!(
        wait_screen(&mut fixture.a, fixture.a_screen, "from-b-42")
            .await
            .terminal,
        fixture.terminal
    );
    type_command(&mut fixture.a, fixture.a_screen, "echo from-a-$((50+5))");
    wait_screen(&mut fixture.a, fixture.a_screen, "from-a-55").await;
    assert_eq!(
        wait_screen(&mut fixture.b, fixture.b_screen, "from-a-55")
            .await
            .terminal,
        fixture.terminal
    );
    fixture.finish().await;
}

#[tokio::test]
async fn peer_text_enter_and_raw_input_reach_the_same_shell_and_preserve_its_cwd() {
    let mut fixture = SharedTerminal::start().await;
    type_command(&mut fixture.b, fixture.b_screen, "echo submitted-$((3*3))");
    wait_screen(&mut fixture.b, fixture.b_screen, "submitted-9").await;
    wait_screen(&mut fixture.a, fixture.a_screen, "submitted-9").await;
    raw_input(&mut fixture.b, fixture.terminal, b"echo input-$((4*4))\r").await;
    wait_screen(&mut fixture.a, fixture.a_screen, "input-16").await;

    raw_input(
        &mut fixture.a,
        fixture.terminal,
        b"/bin/mkdir -p shared-dir && cd shared-dir && echo changed-$((2*3))\r",
    )
    .await;
    wait_screen(&mut fixture.a, fixture.a_screen, "changed-6").await;
    raw_input(&mut fixture.b, fixture.terminal, b"pwd -P\r").await;
    let cwd = fixture.workspace.join("shared-dir");
    for (client, view) in [
        (&mut fixture.a, fixture.a_screen),
        (&mut fixture.b, fixture.b_screen),
    ] {
        assert_eq!(
            wait_screen(client, view, cwd.to_str().unwrap())
                .await
                .terminal,
            fixture.terminal
        );
    }
    fixture.finish().await;
}

#[tokio::test]
async fn a_foreground_program_is_visible_to_both_and_cannot_be_stopped_without_discard() {
    let mut fixture = SharedTerminal::start().await;
    raw_input(&mut fixture.a, fixture.terminal, b"/bin/sleep 120\r").await;
    for client in [&mut fixture.a, &mut fixture.b] {
        await_terminal(client, fixture.terminal, |entry| {
            entry
                .foreground
                .as_ref()
                .and_then(|program| program.name.as_deref())
                == Some("sleep")
        })
        .await;
    }
    assert_eq!(
        stop_shell(&mut fixture.b, &fixture.session, 1, false).await,
        terminal::StopOutcome::DiscardRequired
    );
    for client in [&mut fixture.a, &mut fixture.b] {
        await_session(client, &terminal_panel(), |entry| {
            entry.terminal == Some(fixture.terminal)
                && entry.state == terminal::SessionState::Running
        })
        .await;
    }
    assert!(
        matches!(stop_shell(&mut fixture.b, &fixture.session, 2, true).await, terminal::StopOutcome::Stopped { terminal, .. } if terminal == fixture.terminal)
    );
    fixture.finish().await;
}

#[tokio::test]
async fn a_peer_can_restart_the_same_terminal_panel_with_discard_and_get_a_fresh_pty() {
    let mut fixture = SharedTerminal::start().await;
    raw_input(&mut fixture.a, fixture.terminal, b"/bin/sleep 120\r").await;
    await_terminal(&mut fixture.b, fixture.terminal, |entry| {
        entry.foreground.is_some()
    })
    .await;
    let session = restart_panel(&mut fixture.b, &fixture.session).await;
    let action = fixture
        .b
        .launch_terminal_shell(shell_request(&session, 1))
        .unwrap();
    let next = launched(action_result(&mut fixture.b, action).await);
    assert_ne!(next, fixture.terminal);
    for client in [&mut fixture.a, &mut fixture.b] {
        await_session(client, &terminal_panel(), |entry| {
            entry.state == terminal::SessionState::Running && entry.terminal == Some(next)
        })
        .await;
    }
    await_terminal(&mut fixture.b, next, |entry| entry.exit.is_none()).await;
    let a_screen = fixture.a.open_screen(next).unwrap();
    raw_input(&mut fixture.b, next, b"echo fresh-$((1+1))\r").await;
    wait_screen(&mut fixture.a, a_screen, "fresh-2").await;
    fixture.finish().await;
}

#[tokio::test]
async fn a_peer_terminates_the_shell_and_both_keep_the_final_screen() {
    let mut fixture = SharedTerminal::start().await;
    raw_input(
        &mut fixture.a,
        fixture.terminal,
        b"echo retained-$((1+1))\r",
    )
    .await;
    wait_screen(&mut fixture.b, fixture.b_screen, "retained-2").await;
    assert!(
        matches!(stop_shell(&mut fixture.a, &fixture.session, 1, true).await, terminal::StopOutcome::Stopped { terminal, .. } if terminal == fixture.terminal)
    );
    for (client, view) in [
        (&mut fixture.a, fixture.a_screen),
        (&mut fixture.b, fixture.b_screen),
    ] {
        await_terminal(client, fixture.terminal, |entry| entry.exit.is_some()).await;
        assert!(frame_text(client.session().screens().frame(view).unwrap()).contains("retained-2"));
    }
    assert_eq!(
        fixture
            .b
            .terminal_input(fixture.terminal, b"x".to_vec())
            .unwrap_err(),
        TerminalConnectionIssue::NotReady
    );
    fixture.finish().await;
}

#[tokio::test]
async fn closing_the_exited_terminal_in_b_removes_the_panel_and_canvas_node_for_a() {
    let mut fixture = SharedTerminal::start().await;
    assert!(
        matches!(stop_shell(&mut fixture.b, &fixture.session, 1, true).await, terminal::StopOutcome::Stopped { terminal, .. } if terminal == fixture.terminal)
    );
    await_session(&mut fixture.b, &terminal_panel(), |entry| {
        entry.terminal == Some(fixture.terminal) && entry.state == terminal::SessionState::Exited
    })
    .await;
    fixture
        .b
        .submit(Batch {
            operations: vec![Operation::RemovePanel {
                id: terminal_panel(),
            }],
            discard: Default::default(),
        })
        .unwrap();
    at_sequence(&mut fixture.b, 2).await;
    for client in [&mut fixture.a, &mut fixture.b] {
        at_sequence(client, 2).await;
        let document = &confirmed(client).document;
        assert!(!document.panels.contains_key(&terminal_panel()));
        assert!(
            !document.canvases[&canvas()]
                .nodes
                .contains_key(&terminal_node())
        );
    }
    fixture.finish().await;
}

#[tokio::test]
async fn either_peer_can_read_the_same_revision_bound_native_terminal_text() {
    let mut fixture = SharedTerminal::start().await;
    raw_input(
        &mut fixture.a,
        fixture.terminal,
        b"echo api-read-$((7*6))\r",
    )
    .await;
    let mut reads = Vec::new();
    for (client, view) in [
        (&mut fixture.a, fixture.a_screen),
        (&mut fixture.b, fixture.b_screen),
    ] {
        let cursor = wait_screen(client, view, "api-read-42").await;
        let size = client.session().screens().frame(view).unwrap().size;
        let selection = terminal::TerminalSelection {
            start: terminal::TerminalTextPoint { line: 0, col: 0 },
            end: terminal::TerminalTextPoint {
                line: size.rows as i16 - 1,
                col: size.cols - 1,
            },
            kind: terminal::TerminalSelectionKind::Visible,
        };
        let pending = client
            .copy_terminal_text(cursor.clone(), selection.clone())
            .unwrap();
        let result = timeout(WAIT, async {
            loop {
                if let Some(result) = client.take_terminal_text() {
                    break result;
                }
                client.step().await.unwrap();
            }
        })
        .await
        .expect("expected terminal text response");
        assert_eq!(result.read, pending);
        assert_eq!(
            result.target,
            terminal::TerminalTextTarget::Observed { cursor, selection }
        );
        let response = result.result.unwrap();
        assert!(response.text.contains("api-read-42"));
        reads.push(response.text);
    }
    assert_eq!(reads[0], reads[1]);
    fixture.finish().await;
}

#[tokio::test]
async fn screen_feeds_retire_independently_and_reopen_against_the_same_terminal() {
    let mut fixture = SharedTerminal::start().await;
    let second_view = fixture.a.open_screen(fixture.terminal).unwrap();
    assert_ne!(second_view, fixture.a_screen);
    wait_screen(&mut fixture.a, second_view, PROMPT.trim_end()).await;
    assert_eq!(fixture.screen_feeds.usage().viewers, 3);

    retire_screen(&mut fixture.a, fixture.a_screen).await;
    assert_eq!(fixture.screen_feeds.usage().viewers, 2);
    assert!(!fixture.a.close_screen(fixture.a_screen));
    type_command(&mut fixture.b, fixture.b_screen, "echo observed-$((6*7))");
    wait_screen(&mut fixture.b, fixture.b_screen, "observed-42").await;
    let shared = wait_screen(&mut fixture.a, second_view, "observed-42").await;
    assert_eq!(shared.terminal, fixture.terminal);

    retire_screen(&mut fixture.a, second_view).await;
    retire_screen(&mut fixture.b, fixture.b_screen).await;
    let leases = fixture.screen_feeds.usage();
    assert_eq!(leases.viewers, 0);
    assert_eq!(leases.retained_bytes, 0);

    let reopened = fixture.a.open_screen(fixture.terminal).unwrap();
    assert_ne!(reopened, second_view);
    let retained = wait_screen(&mut fixture.a, reopened, "observed-42").await;
    assert_eq!(retained.terminal, shared.terminal);
    assert_eq!(retained.epoch, shared.epoch);
    assert_eq!(fixture.screen_feeds.usage().viewers, 1);
    fixture.finish().await;
}

async fn retire_screen(client: &mut LocalReconnectSession, view: ScreenViewId) {
    assert!(client.close_screen(view));
    timeout(WAIT, async {
        while client.session().screens().state(view).is_some() {
            client.step().await.unwrap();
        }
    })
    .await
    .expect("the runtime did not acknowledge closing its screen feed");
    assert!(client.session().screens().frame(view).is_none());
}

#[tokio::test]
async fn two_owned_ptys_keep_mixed_output_history_and_heartbeat_across_screen_remounts() {
    let mut fixture = SharedTerminal::start().await;
    let second = PanelId::new("second-history-terminal").unwrap();
    fixture
        .b
        .submit(Batch {
            operations: vec![Operation::CreatePanel {
                id: second.clone(),
                panel: panel(PanelKind::Terminal, "Second history fixture", None),
                target: PlacementTarget::CanvasNode {
                    canvas: canvas(),
                    node: NodeId::new("second-history-node").unwrap(),
                    stack: DockId::new("second-history-dock").unwrap(),
                    rect: Rect {
                        x: 760.0,
                        y: 80.0,
                        width: 640.0,
                        height: 480.0,
                    },
                },
            }],
            discard: Default::default(),
        })
        .unwrap();
    at_sequence(&mut fixture.b, 2).await;
    let other_session = await_session(&mut fixture.b, &second, |entry| {
        entry.state == terminal::SessionState::Idle
    })
    .await
    .id;
    let other_terminal = launched(launch_shell(&mut fixture.b, &other_session, 1).await);
    assert_ne!(other_terminal, fixture.terminal);
    let other_view = fixture.b.open_screen(other_terminal).unwrap();
    wait_screen(&mut fixture.b, other_view, PROMPT.trim_end()).await;
    assert!(fixture.b.close_screen(fixture.b_screen));

    let command = concat!(
        "/usr/bin/awk 'BEGIN { for (i = 0; i < 10000; i++) ",
        "printf \"\\033[32mAGENT-%05d\\033[0m src/task.ts {\\\"ok\\\":true} ",
        "caf\\303\\251 \\347\\225\\214 \\360\\237\\232\\200 e\\314\\201\\n\", i }'; ",
        "echo AGENT-'WORK-DONE'\r",
    );
    tokio::join!(
        raw_input(&mut fixture.a, fixture.terminal, command.as_bytes()),
        raw_input(&mut fixture.b, other_terminal, command.as_bytes()),
    );

    for (client, view, expected_terminal) in [
        (&mut fixture.a, fixture.a_screen, fixture.terminal),
        (&mut fixture.b, other_view, other_terminal),
    ] {
        let filled =
            wait_screen_for(client, view, "AGENT-WORK-DONE", Duration::from_secs(40)).await;
        assert_eq!(filled.terminal, expected_terminal);
        let frame = client.session().screens().frame(view).unwrap();
        let tail = frame_text(frame);
        for marker in ["AGENT-09999", "café", "界", "🚀", "e\u{301}"] {
            assert!(tail.contains(marker), "missing live PTY marker {marker:?}");
        }
        assert!(frame.metadata.history_lines >= 128);
        assert!(client.set_screen_history_offset(view, 128).unwrap());
        let history = wait_screen(client, view, "AGENT-098").await;
        assert_eq!(history.terminal, expected_terminal);
        assert_eq!(history.viewport, 128);
        retire_screen(client, view).await;
    }

    tokio::join!(
        raw_input(&mut fixture.a, fixture.terminal, b"echo HEART'BEAT'\r"),
        raw_input(&mut fixture.b, other_terminal, b"echo HEART'BEAT'\r"),
    );
    for (client, previous, terminal) in [
        (&mut fixture.a, fixture.a_screen, fixture.terminal),
        (&mut fixture.b, other_view, other_terminal),
    ] {
        let new_view = client.open_screen(terminal).unwrap();
        assert_ne!(new_view, previous);
        let resumed = wait_screen(client, new_view, "HEARTBEAT").await;
        assert_eq!(resumed.terminal, terminal);
        assert_eq!(resumed.viewport, 0);
    }
    fixture.finish().await;
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn three_live_alternate_screen_ptys_keep_modes_and_input_across_screen_remounts() {
    use cate_protocol::terminal_screen::modes;

    let mut fixture = SharedTerminal::start().await;
    fs::write(
        fixture.workspace.join("tui.pl"),
        r#"$| = 1;
binmode(STDIN);
binmode(STDOUT);
print "\e[?1049h\e[?1h\e[?1000h\e[?1006h";
my ($tick, $input) = (0, "");
while (1) {
    print "\e[H\e[2J\e[32mAGENT-TUI heartbeat=", ++$tick,
          "\e[0m\r\nINPUT=", $input, "\r\nReady";
    my $readable = "";
    vec($readable, fileno(STDIN), 1) = 1;
    if (select($readable, undef, undef, 0.1) > 0) {
        my $length = sysread(STDIN, my $bytes, 32);
        last if !$length;
        $input = unpack("H*", $bytes);
    }
}
"#,
    )
    .unwrap();
    let panels: Vec<_> = (1..=2)
        .map(|index| PanelId::new(format!("alternate-terminal-{index}")).unwrap())
        .collect();
    fixture
        .a
        .submit(Batch {
            operations: panels
                .iter()
                .enumerate()
                .map(|(index, id)| Operation::CreatePanel {
                    id: id.clone(),
                    panel: panel(PanelKind::Terminal, "Alternate screen fixture", None),
                    target: PlacementTarget::CanvasNode {
                        canvas: canvas(),
                        node: NodeId::new(format!("alternate-node-{index}")).unwrap(),
                        stack: DockId::new(format!("alternate-stack-{index}")).unwrap(),
                        rect: Rect {
                            x: 120.0 + index as f64 * 40.0,
                            y: 120.0 + index as f64 * 40.0,
                            width: 640.0,
                            height: 480.0,
                        },
                    },
                })
                .collect(),
            discard: Default::default(),
        })
        .unwrap();
    at_sequence(&mut fixture.a, 2).await;

    let mut terminals = vec![(fixture.session.clone(), fixture.terminal, fixture.a_screen)];
    for id in panels {
        let session = await_session(&mut fixture.a, &id, |entry| {
            entry.state == terminal::SessionState::Idle
        })
        .await
        .id;
        let terminal = launched(launch_shell(&mut fixture.a, &session, 1).await);
        let view = fixture.a.open_screen(terminal).unwrap();
        wait_screen(&mut fixture.a, view, PROMPT.trim_end()).await;
        terminals.push((session, terminal, view));
    }
    retire_screen(&mut fixture.b, fixture.b_screen).await;
    for (_, terminal, _) in &terminals {
        raw_input(
            &mut fixture.a,
            *terminal,
            b"/bin/stty raw -echo; exec /usr/bin/perl ./tui.pl\r",
        )
        .await;
    }
    let expected_modes =
        modes::ALT_SCREEN | modes::APP_CURSOR | modes::MOUSE_REPORT_CLICK | modes::SGR_MOUSE;
    let mut original = Vec::new();
    for (_, terminal, view) in &terminals {
        let cursor = wait_screen(&mut fixture.a, *view, "AGENT-TUI heartbeat=").await;
        assert_eq!(cursor.terminal, *terminal);
        let frame = fixture.a.session().screens().frame(*view).unwrap();
        assert_eq!(frame.metadata.modes & expected_modes, expected_modes);
        original.push(cursor);
    }
    let (_, terminal, third) = &terminals[2];
    let cursor = &original[2];
    fixture
        .a
        .terminal_event(*third, cursor, TerminalInputEvent::Text("z"))
        .unwrap()
        .unwrap();
    let cursor = wait_screen(&mut fixture.a, *third, "INPUT=7a").await;
    fixture
        .a
        .terminal_event(
            *third,
            &cursor,
            TerminalInputEvent::Key(TerminalKeyEvent {
                key: TerminalKey::Up,
                modifiers: 0,
                phase: TerminalKeyPhase::Press,
                text: None,
                shifted: None,
                base_layout: None,
            }),
        )
        .unwrap()
        .unwrap();
    original[2] = wait_screen(&mut fixture.a, *third, "INPUT=1b4f41").await;
    assert_eq!(original[2].terminal, *terminal);

    for (_, _, view) in &terminals {
        retire_screen(&mut fixture.a, *view).await;
    }
    assert_eq!(fixture.screen_feeds.usage().viewers, 0);
    sleep(Duration::from_millis(350)).await;
    for (index, ((session, terminal, old), previous)) in terminals.iter().zip(original).enumerate()
    {
        let view = fixture.a.open_screen(*terminal).unwrap();
        assert_ne!(view, *old);
        let cursor = wait_screen(&mut fixture.a, view, "AGENT-TUI heartbeat=").await;
        assert_eq!(cursor.terminal, *terminal);
        assert!(cursor.revision > previous.revision);
        let observed = await_session(&mut fixture.a, &session.panel, |entry| {
            entry.state == terminal::SessionState::Running
        })
        .await;
        assert_eq!(&observed.id, session);
        assert_eq!(observed.terminal, Some(*terminal));
        assert_eq!(
            fixture
                .a
                .session()
                .screens()
                .frame(view)
                .unwrap()
                .metadata
                .modes
                & expected_modes,
            expected_modes
        );
        if index == 2 {
            fixture
                .a
                .terminal_event(view, &cursor, TerminalInputEvent::Text("x"))
                .unwrap()
                .unwrap();
            assert_eq!(
                wait_screen(&mut fixture.a, view, "INPUT=78").await.terminal,
                *terminal
            );
        }
    }
    fixture.finish().await;
}

#[tokio::test]
async fn viewing_a_shared_pty_keeps_its_grid_until_an_explicit_resize() {
    let mut fixture = SharedTerminal::start().await;
    let terminal = fixture.terminal;
    let initial = Size {
        rows: 14,
        cols: 120,
        pixel_width: 0,
        pixel_height: 0,
    };
    let second_view = fixture.b.open_screen(terminal).unwrap();
    wait_screen(&mut fixture.b, second_view, PROMPT.trim_end()).await;
    for view in [fixture.b_screen, second_view] {
        assert_eq!(
            fixture.b.session().screens().frame(view).unwrap().size,
            initial
        );
    }

    let requested = Size {
        rows: 70,
        cols: 45,
        pixel_width: 0,
        pixel_height: 0,
    };
    let intent = fixture.a.resize_terminal(terminal, requested).unwrap();
    timeout(WAIT, async {
        loop {
            if let Some(result) = fixture.a.take_terminal_result()
                && result.intent == intent
            {
                result.result.unwrap();
                break;
            }
            fixture.a.step().await.unwrap();
        }
    })
    .await
    .expect("explicit resize must be acknowledged");
    raw_input(&mut fixture.a, terminal, b"/bin/stty size\r").await;
    for view in [fixture.b_screen, second_view] {
        let cursor = wait_screen(&mut fixture.b, view, "70 45").await;
        assert_eq!(cursor.terminal, terminal);
        assert_eq!(
            fixture.b.session().screens().frame(view).unwrap().size,
            requested
        );
    }
    fixture.finish().await;
}

#[tokio::test]
async fn twenty_native_screen_views_release_and_remount_the_same_terminal_history() {
    let mut fixture = SharedTerminal::start().await;
    let config = EngineConfig::new(&fixture.workspace, &fixture.fixture.root().join("d")).unwrap();
    let mut third = connect(&config, "terminal-profile-c", 73).await;
    let size = Size {
        rows: 30,
        cols: 120,
        pixel_width: 0,
        pixel_height: 0,
    };
    fixture.a.resize_terminal(fixture.terminal, size).unwrap();
    set_terminal_setting(&mut fixture.a, "terminalScrollback", serde_json::json!(500)).await;
    set_terminal_setting(
        &mut fixture.a,
        "terminalScrollback",
        serde_json::json!(2000),
    )
    .await;
    raw_input(
        &mut fixture.a,
        fixture.terminal,
        concat!(
            "/usr/bin/awk 'BEGIN { for (i = 0; i < 10000; i++) ",
            "printf \"\\033[32mRAM-%05d\\033[0m src/task.ts {\\\"ok\\\":true} ",
            "caf\\303\\251 \\347\\225\\214 \\360\\237\\232\\200 e\\314\\201\\n\", i }'; ",
            "echo RAM-'DONE'\r",
        )
        .as_bytes(),
    )
    .await;

    let mut clients = [&mut fixture.a, &mut fixture.b, &mut third];
    let mut views = [vec![fixture.a_screen], vec![fixture.b_screen], Vec::new()];
    let terminal = fixture.terminal;
    for (client, (views, count)) in clients.iter_mut().zip(views.iter_mut().zip([7, 7, 6])) {
        while views.len() < count {
            views.push(client.open_screen(terminal).unwrap());
        }
        for &view in views.iter() {
            let cursor = wait_screen_for(client, view, "RAM-DONE", Duration::from_secs(30)).await;
            assert_eq!(cursor.terminal, terminal);
            let frame = client.session().screens().frame(view).unwrap();
            assert_eq!(frame.size, size);
            let text = frame_text(frame);
            for marker in ["RAM-09999", "café", "界", "🚀"] {
                assert!(
                    text.contains(marker),
                    "missing live screen marker {marker:?}"
                );
            }
            assert!(frame.metadata.history_lines > 0);
        }
    }
    let charged = fixture.screen_feeds.usage();
    assert_eq!(charged.viewers, 20);
    assert!(charged.retained_bytes > 0);

    for (client, views) in clients.iter_mut().zip(views.iter()) {
        for &view in views {
            retire_screen(client, view).await;
        }
    }
    let released = fixture.screen_feeds.usage();
    assert_eq!(released.viewers, 0);
    assert_eq!(released.retained_bytes, 0);

    raw_input(clients[0], terminal, b"echo RAM-'AFTER'\r").await;
    for (client, closed) in clients.iter_mut().zip(views.iter()) {
        for old in closed {
            let reopened = client.open_screen(terminal).unwrap();
            assert_ne!(reopened, *old);
            let cursor =
                wait_screen_for(client, reopened, "RAM-AFTER", Duration::from_secs(30)).await;
            assert_eq!(cursor.terminal, terminal);
            let frame = client.session().screens().frame(reopened).unwrap();
            assert!(frame_text(frame).contains("RAM-09999"));
        }
    }
    let remounted = fixture.screen_feeds.usage();
    assert_eq!(remounted.viewers, 20);
    println!(
        "20 screen feeds retained {} bytes, released {}, remounted with {} bytes",
        charged.retained_bytes, released.retained_bytes, remounted.retained_bytes
    );
    drop(third);
    fixture.finish().await;
}

#[tokio::test]
#[ignore = "gap: terminal-history-reported-limit-exceeds-reachable-rows"]
async fn desktop_screen_reaches_the_oldest_row_of_a_5000_line_workspace_history() {
    let mut fixture = SharedTerminal::start().await;
    set_terminal_setting(
        &mut fixture.a,
        "terminalScrollback",
        serde_json::json!(5000),
    )
    .await;

    raw_input(
        &mut fixture.a,
        fixture.terminal,
        b"/usr/bin/awk 'BEGIN { for (i = 1; i <= 10000; i++) printf \"SCROLL-%05d\\n\", i }'; echo SCROLL-'DONE'\r",
    )
    .await;
    let live = wait_screen(&mut fixture.b, fixture.b_screen, "SCROLL-DONE").await;
    assert_eq!(live.terminal, fixture.terminal);

    let available = fixture
        .b
        .session()
        .screens()
        .frame(fixture.b_screen)
        .unwrap()
        .metadata
        .history_lines;
    if available != 5000 {
        fixture.finish().await;
        panic!(
            "configured 5000-line history is unavailable in the desktop view: retained {available}"
        );
    }

    assert!(fixture.b.close_screen(fixture.b_screen));
    let view = fixture.b.open_screen_at(fixture.terminal, 5000).unwrap();
    timeout(WAIT, async {
        loop {
            if let Some(frame) = fixture.b.session().screens().frame(view) {
                assert_eq!(frame.cursor.terminal, live.terminal);
                assert_eq!(frame.cursor.viewport, 5000);
                let first: String = frame
                    .cells
                    .iter()
                    .take(usize::from(frame.size.cols))
                    .map(|cell| cell.text.as_str())
                    .collect();
                let row: u16 = first
                    .trim_end()
                    .strip_prefix("SCROLL-")
                    .unwrap()
                    .parse()
                    .unwrap();
                assert!(
                    (4980..5001).contains(&row),
                    "expected an oldest retained output row, got {row}"
                );
                break;
            }
            fixture.b.step().await.unwrap();
        }
    })
    .await
    .expect("the recreated desktop view did not reach the oldest output");
    fixture.finish().await;
}

async fn set_terminal_setting(
    client: &mut LocalReconnectSession,
    key: &str,
    value: serde_json::Value,
) {
    assert!(client.set_workspace_setting(&WorkspaceSettingChange {
        key: key.into(),
        value: value.clone(),
    }));
    timeout(WAIT, async {
        loop {
            if let Some((reply, observed)) = client.take_workspace_settings_reply() {
                assert!(!observed);
                assert!(matches!(
                    reply.unwrap(),
                    WorkspaceSettingsFeed::Change { patch, .. } if patch[key] == value
                ));
                break;
            }
            client.step().await.unwrap();
        }
    })
    .await
    .unwrap_or_else(|_| panic!("workspace setting {key:?} did not commit"));
}

#[tokio::test]
#[ignore = "gap: canvas-forty-eight-pty-capacity"]
async fn forty_eight_canvas_terminal_jobs_can_enter_alternate_screen_concurrently() {
    let mut fixture = SharedTerminal::start().await;
    retire_screen(&mut fixture.a, fixture.a_screen).await;
    retire_screen(&mut fixture.b, fixture.b_screen).await;
    let ids: Vec<_> = (1..48)
        .map(|index| PanelId::new(format!("overscan-pty-{index}")).unwrap())
        .collect();
    fixture
        .a
        .submit(Batch {
            operations: ids
                .iter()
                .enumerate()
                .map(|(slot, id)| {
                    let index = slot + 1;
                    Operation::CreatePanel {
                        id: id.clone(),
                        panel: panel(PanelKind::Terminal, "Overscan job", None),
                        target: PlacementTarget::CanvasNode {
                            canvas: canvas(),
                            node: NodeId::new(format!("overscan-node-{index}")).unwrap(),
                            stack: DockId::new(format!("overscan-stack-{index}")).unwrap(),
                            rect: Rect {
                                x: (index % 8) as f64 * 660.0,
                                y: (index / 8) as f64 * 420.0,
                                width: 640.0,
                                height: 400.0,
                            },
                        },
                    }
                })
                .collect(),
            discard: Default::default(),
        })
        .unwrap();
    at_sequence(&mut fixture.a, 2).await;
    assert_eq!(
        confirmed(&fixture.a).document.canvases[&canvas()]
            .nodes
            .len(),
        48
    );

    let mut started = vec![fixture.terminal];
    let mut capacity = Vec::new();
    for id in &ids {
        let session = await_session(&mut fixture.a, id, |entry| {
            entry.state == terminal::SessionState::Idle
        })
        .await
        .id;
        match launch_shell(&mut fixture.a, &session, 1)
            .await
            .result
            .unwrap()
        {
            SessionActionOutcome::Shell {
                outcome: terminal::LaunchOutcome::Started { terminal },
                ..
            } => started.push(terminal),
            SessionActionOutcome::Shell {
                outcome:
                    terminal::LaunchOutcome::Rejected {
                        reason: terminal::LaunchRejection::Capacity,
                    },
                ..
            } => capacity.push(id.clone()),
            outcome => panic!("unexpected launch receipt for {id:?}: {outcome:?}"),
        }
    }

    assert_eq!(
        started
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        started.len()
    );
    for &terminal in &started {
        let view = fixture.a.open_screen(terminal).unwrap();
        wait_screen(&mut fixture.a, view, PROMPT.trim_end()).await;
        raw_input(
            &mut fixture.a,
            terminal,
            b"printf '\\033[?1049h\\033[?1h\\033[HALTERNATE-'READY'\\n'\r",
        )
        .await;
        let cursor = wait_screen(&mut fixture.a, view, "ALTERNATE-READY").await;
        assert_eq!(cursor.terminal, terminal);
        let frame = fixture.a.session().screens().frame(view).unwrap();
        assert_ne!(
            frame.metadata.modes & cate_protocol::terminal_screen::modes::ALT_SCREEN,
            0
        );
        retire_screen(&mut fixture.a, view).await;
    }
    assert_eq!(fixture.screen_feeds.usage().viewers, 0);
    fixture.finish().await;
    println!(
        "48 persisted nodes; {} distinct PTYs entered alternate screen; {} launch receipts reported Capacity; first rejected panel {:?}",
        started.len(),
        capacity.len(),
        capacity.first()
    );
    assert_eq!(
        started.len(),
        48,
        "the native overscan workload requires 48 concurrent PTYs"
    );
}

#[tokio::test]
async fn live_pty_link_frames_keep_every_hyperlink_cell_and_resolve_the_local_path_at_both_widths()
{
    const URL: &str = "https://example.com/docs?q=42";
    const LABEL: &str = "Read full guide";
    const FILE_PATH: &str = "src/parts/linkTarget.ts";
    const FILE_TEXT: &str = "src/parts/linkTarget.ts:42:7";
    let mut fixture = SharedTerminal::start().await;
    fs::create_dir_all(fixture.workspace.join("src/parts")).unwrap();
    fs::write(fixture.workspace.join(FILE_PATH), "export {}\n").unwrap();

    for columns in [50, 80] {
        let size = Size {
            rows: 30,
            cols: columns,
            pixel_width: 0,
            pixel_height: 0,
        };
        let resize = fixture.a.resize_terminal(fixture.terminal, size).unwrap();
        timeout(WAIT, async {
            loop {
                if let Some(result) = fixture.a.take_terminal_result()
                    && result.intent == resize
                {
                    assert!(result.result.is_ok());
                    break;
                }
                fixture.a.step().await.unwrap();
            }
        })
        .await
        .expect("fixture terminal did not acknowledge the resize");

        let output = format!(
            "printf '\\033[H\\033[2J\\033]8;;{URL}\\033\\\\{LABEL}\\033]8;;\\033\\\\\\n{FILE_TEXT}\\n'; echo LINK-'SETTLED'\r"
        );
        raw_input(&mut fixture.a, fixture.terminal, output.as_bytes()).await;
        let cursor = wait_screen(&mut fixture.a, fixture.a_screen, "LINK-SETTLED").await;
        let frame = fixture
            .a
            .session()
            .screens()
            .frame(fixture.a_screen)
            .unwrap();
        assert_eq!(frame.size.cols, columns);
        let rows: Vec<_> = frame.cells.chunks_exact(usize::from(columns)).collect();
        let label_row = rows
            .iter()
            .find(|row| {
                row.iter()
                    .map(|cell| cell.text.as_str())
                    .collect::<String>()
                    .trim_end()
                    == LABEL
            })
            .expect("OSC 8 label must remain on one displayed row");
        for (index, cell) in label_row[..LABEL.len()].iter().enumerate() {
            let link = cell
                .link
                .expect("every label cell must keep the OSC 8 target");
            assert_eq!(
                frame.metadata.links[usize::from(link)].uri,
                URL,
                "cell {index}"
            );
        }
        assert!(rows.iter().any(|row| {
            row.iter()
                .map(|cell| cell.text.as_str())
                .collect::<String>()
                .trim_end()
                == FILE_TEXT
        }));

        let reply = fixture
            .a
            .resolve_terminal_link(&terminal::TerminalLinkRequest {
                epoch: cursor.epoch,
                terminal: cursor.terminal,
                path: FILE_PATH.into(),
            })
            .await
            .unwrap();
        assert_eq!(
            reply.file,
            Some(cate_protocol::file_rpc::FilePath::Utf8(FILE_PATH.into()))
        );
        assert!(reply.checkout.is_none());
        println!(
            "{columns} columns retained {} OSC 8 cells and exact file location text",
            LABEL.len()
        );
    }
    fixture.finish().await;
}

#[tokio::test]
async fn five_filled_pty_screen_feeds_release_offscreen_and_keep_history_until_closed() {
    let mut fixture = SharedTerminal::start().await;
    retire_screen(&mut fixture.b, fixture.b_screen).await;
    let additional: Vec<_> = (1..5)
        .map(|index| PanelId::new(format!("graphics-pty-{index}")).unwrap())
        .collect();
    fixture
        .a
        .submit(Batch {
            operations: additional
                .iter()
                .enumerate()
                .map(|(slot, id)| {
                    let step = slot as f64 + 1.0;
                    Operation::CreatePanel {
                        id: id.clone(),
                        panel: panel(PanelKind::Terminal, "Graphics history fixture", None),
                        target: PlacementTarget::CanvasNode {
                            canvas: canvas(),
                            node: NodeId::new(format!("graphics-node-{slot}")).unwrap(),
                            stack: DockId::new(format!("graphics-stack-{slot}")).unwrap(),
                            rect: Rect {
                                x: 20.0 + step * 60.0,
                                y: 20.0 + step * 50.0,
                                width: 640.0,
                                height: 480.0,
                            },
                        },
                    }
                })
                .collect(),
            discard: Default::default(),
        })
        .unwrap();
    at_sequence(&mut fixture.a, 2).await;

    let mut terminals = vec![(fixture.session.clone(), fixture.terminal, fixture.a_screen)];
    for id in additional {
        let session = await_session(&mut fixture.a, &id, |entry| {
            entry.state == terminal::SessionState::Idle
        })
        .await
        .id;
        let terminal = launched(launch_shell(&mut fixture.a, &session, 1).await);
        let view = fixture.a.open_screen(terminal).unwrap();
        terminals.push((session, terminal, view));
    }

    for (index, (_, terminal, view)) in terminals.iter().enumerate() {
        wait_screen(&mut fixture.a, *view, PROMPT.trim_end()).await;
        let command = format!(
            "/usr/bin/awk 'BEGIN {{ for (i = 1; i <= 3000; ++i) printf \"GRAPHICS-{index}-%04d abcdefghijklmnopqrstuvwxyz0123456789\\n\", i }}'; echo GRAPHICS-{index}-'DONE'\r"
        );
        raw_input(&mut fixture.a, *terminal, command.as_bytes()).await;
    }
    for (index, (_, terminal, view)) in terminals.iter().enumerate() {
        let receipt = wait_screen_for(
            &mut fixture.a,
            *view,
            &format!("GRAPHICS-{index}-DONE"),
            Duration::from_secs(30),
        )
        .await;
        assert_eq!(receipt.terminal, *terminal);
        let frame = fixture.a.session().screens().frame(*view).unwrap();
        assert!(frame_text(frame).contains(&format!("GRAPHICS-{index}-3000")));
        assert!(frame.metadata.history_lines > 0);
    }
    let mounted = fixture.screen_feeds.usage();
    assert_eq!(mounted.viewers, 5);
    assert!(mounted.retained_bytes > 0);

    for (_, _, view) in &terminals {
        retire_screen(&mut fixture.a, *view).await;
    }
    let unmounted = fixture.screen_feeds.usage();
    assert_eq!(unmounted.viewers, 0);
    assert_eq!(unmounted.retained_bytes, 0);
    let mut remounted = Vec::new();
    for (index, (session, terminal, previous)) in terminals.iter().enumerate() {
        let view = fixture.a.open_screen(*terminal).unwrap();
        assert_ne!(view, *previous);
        let current = wait_screen(&mut fixture.a, view, &format!("GRAPHICS-{index}-DONE")).await;
        assert_eq!(current.terminal, *terminal);
        assert!(fixture.a.set_screen_history_offset(view, 8).unwrap());
        timeout(WAIT, async {
            loop {
                if let Some(frame) = fixture.a.session().screens().frame(view)
                    && frame.cursor.viewport == 8
                {
                    assert_eq!(frame.cursor.terminal, *terminal);
                    assert!(frame_text(frame).contains(&format!("GRAPHICS-{index}-298")));
                    break;
                }
                fixture.a.step().await.unwrap();
            }
        })
        .await
        .expect("reopened terminal did not present its requested history viewport");
        remounted.push(view);
        let live = await_session(&mut fixture.a, &session.panel, |entry| {
            entry.state == terminal::SessionState::Running
        })
        .await;
        assert_eq!(live.terminal, Some(*terminal));
    }
    let reopened = fixture.screen_feeds.usage();
    assert_eq!(reopened.viewers, 5);
    assert!(reopened.retained_bytes > 0);
    for view in remounted {
        retire_screen(&mut fixture.a, view).await;
    }
    fixture
        .a
        .submit(Batch {
            operations: terminals
                .iter()
                .map(|(session, _, _)| Operation::RemovePanel {
                    id: session.panel.clone(),
                })
                .collect(),
            discard: terminals
                .iter()
                .map(|(session, _, _)| (session.panel.clone(), cate_model::Discard::Anything))
                .collect(),
        })
        .unwrap();
    at_sequence(&mut fixture.a, 3).await;
    assert!(
        confirmed(&fixture.a).document.canvases[&canvas()]
            .nodes
            .is_empty()
    );
    let closed = fixture.screen_feeds.usage();
    assert_eq!(closed.viewers, 0);
    assert_eq!(closed.retained_bytes, 0);
    println!(
        "five views retained {} bytes; offscreen {}; reopened {}; closed {}",
        mounted.retained_bytes,
        unmounted.retained_bytes,
        reopened.retained_bytes,
        closed.retained_bytes
    );
    fixture.finish().await;
}

#[tokio::test]
async fn a_four_million_line_shell_flood_delivers_live_frames_and_stops_on_control_c() {
    const MARKER: &str = "0123456789ABCDEFGHIJ";
    let mut fixture = SharedTerminal::start().await;
    retire_screen(&mut fixture.b, fixture.b_screen).await;
    let original = wait_screen(&mut fixture.a, fixture.a_screen, PROMPT.trim_end()).await;
    raw_input(
        &mut fixture.a,
        fixture.terminal,
        b"/usr/bin/yes 0123456789ABCDEFGHIJ | /usr/bin/head -n 4000000\r",
    )
    .await;

    timeout(WAIT, async {
        loop {
            let frame = fixture
                .a
                .session()
                .screens()
                .frame(fixture.a_screen)
                .unwrap();
            if frame.cursor.revision > original.revision
                && frame_text(frame).matches(MARKER).count() >= 3
            {
                break;
            }
            fixture.a.step().await.unwrap();
        }
    })
    .await
    .expect("the real shell never produced repeated flood output");

    let mut revisions = Vec::new();
    for _ in 0..12 {
        let until = Instant::now() + Duration::from_millis(400);
        loop {
            tokio::select! {
                biased;
                _ = tokio::time::sleep_until(until) => break,
                step = fixture.a.step() => { step.unwrap(); }
            }
        }
        let frame = fixture
            .a
            .session()
            .screens()
            .frame(fixture.a_screen)
            .unwrap();
        assert_eq!(frame.cursor.terminal, fixture.terminal);
        assert!(frame_text(frame).contains(MARKER));
        revisions.push(frame.cursor.revision);
    }

    let observed = fixture
        .a
        .session()
        .screens()
        .frame(fixture.a_screen)
        .unwrap()
        .cursor
        .clone();
    let interrupt = fixture
        .a
        .terminal_event(
            fixture.a_screen,
            &observed,
            TerminalInputEvent::Key(TerminalKeyEvent {
                key: TerminalKey::Character('c'),
                modifiers: cate_client::terminal_modifiers::CONTROL,
                phase: TerminalKeyPhase::Press,
                text: None,
                shifted: None,
                base_layout: None,
            }),
        )
        .unwrap()
        .expect("Control-C must be admitted by the same live terminal view");
    timeout(WAIT, async {
        loop {
            if let Some(result) = fixture.a.take_terminal_result()
                && result.intent == interrupt
            {
                assert!(result.result.is_ok());
                assert_eq!(result.accepted, 1);
                break;
            }
            fixture.a.step().await.unwrap();
        }
    })
    .await
    .expect("the PTY did not acknowledge the interrupt");

    wait_screen_for(
        &mut fixture.a,
        fixture.a_screen,
        PROMPT.trim_end(),
        Duration::from_secs(20),
    )
    .await;
    raw_input(&mut fixture.a, fixture.terminal, b"echo SHELL-'RESPONDS'\r").await;
    let recovered = wait_screen(&mut fixture.a, fixture.a_screen, "SHELL-RESPONDS").await;
    assert_eq!(recovered.terminal, original.terminal);
    assert!(recovered.revision > *revisions.last().unwrap());
    println!(
        "Actual PTY frames across twelve 400 ms samples: {revisions:?}. Control-C restored input in the original shell."
    );
    fixture.finish().await;
}
