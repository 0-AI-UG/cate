#![cfg(unix)]

use cate_client::{
    DocumentConnectionIssue, DocumentConnectionState, LayoutHistoryDirection, ProjectionError,
};
use cate_desktop::{LocalDocumentSession, LocalReconnectSession};
use cate_engine::{
    DocumentHandle, EngineConfig, ShellCandidate, TerminalSessions, TerminalShellProfile,
};
use cate_model::{
    Axis, Batch, CanvasId, ClientId, Dock, DockId, Document, NodeId, Operation, Panel, PanelId,
    PanelKind, Placement, PlacementTarget, Rect, Relation, RelationId, WindowId,
};
use cate_protocol::{
    ClientDeclaration, DocumentCommandError, DocumentMutation, OperationKey,
    terminal_rpc as terminal, terminal_screen::Size, trust_rpc::TrustChange,
};
use cate_test_support::TestRun;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};
use tokio::{sync::oneshot, task::JoinHandle, time::timeout};

const NESTED_CANVAS: &str = "canvas cannot be placed on a canvas";
const FIXTURE_PATH: &str = "/usr/bin:/bin";

struct Pair {
    _fixture: TestRun,
    workspace: PathBuf,
    owner: DocumentHandle,
    terminals: TerminalSessions,
    stop: oneshot::Sender<()>,
    server: JoinHandle<()>,
    a: LocalReconnectSession,
    b: LocalReconnectSession,
}

#[derive(Clone, Copy)]
enum Peer {
    A,
    B,
}

impl Pair {
    async fn start() -> Self {
        Self::start_workspace(false).await
    }

    async fn start_workspace(with_git: bool) -> Self {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().join("project");
        let home = fixture.root().join("shell-home");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&home).unwrap();
        if with_git {
            git(&root, &home, &["init", "-b", "main"]);
            git(
                &root,
                &home,
                &[
                    "-c",
                    "user.name=Cate Fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                    "commit",
                    "--allow-empty",
                    "--no-gpg-sign",
                    "-m",
                    "Fixture",
                ],
            );
        }
        let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
        let runtime = config
            .start_local_terminals_with_shell(TerminalShellProfile {
                preferred: Some(ShellCandidate {
                    program: "/bin/sh".into(),
                    args: vec![
                        "-c".into(),
                        "printf 'SHARED-PTY-READY\\n'; pwd -P; read input".into(),
                    ],
                }),
                fallbacks: vec![],
                home,
                terminal_type: "xterm-256color".into(),
                environment: [
                    ("PATH".into(), FIXTURE_PATH.into()),
                    ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
                    ("GIT_CONFIG_GLOBAL".into(), "/dev/null".into()),
                ]
                .into(),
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
        let owner = runtime.document_handle().clone();
        let terminals = runtime.terminal_sessions().unwrap();
        let (stop, stopped) = oneshot::channel();
        let server = tokio::spawn(async move {
            runtime
                .serve(async {
                    let _ = stopped.await;
                })
                .await
                .unwrap();
        });
        let a = connect(&config, "layout-a", 61).await;
        let b = connect(&config, "layout-b", 62).await;
        Self {
            _fixture: fixture,
            workspace: config.runtime.workspace().to_owned(),
            owner,
            terminals,
            stop,
            server,
            a,
            b,
        }
    }

    async fn change(&mut self, peer: Peer, operations: Vec<Operation>) {
        let (author, observer) = match peer {
            Peer::A => (&mut self.a, &mut self.b),
            Peer::B => (&mut self.b, &mut self.a),
        };
        let sequence = confirmed(author).sequence + 1;
        author.submit(batch(operations)).unwrap();
        await_sequence(author, sequence).await;
        await_sequence(observer, sequence).await;
        assert_eq!(confirmed(author).document, confirmed(observer).document);
    }

    async fn start_canvas(&mut self) {
        self.change(
            Peer::A,
            vec![create_canvas("first-canvas", "canvas", main_target())],
        )
        .await;
    }

    async fn assert_live_shell_in_both_clients(&mut self, id: &PanelId, cwd: &Path) {
        let session = self
            .terminals
            .snapshot()
            .unwrap()
            .into_iter()
            .find(|entry| &entry.id.panel == id)
            .expect("committed terminal has a runtime session");
        let reply = self
            .terminals
            .launch_shell(terminal::ShellLaunchRequest {
                session: session.id,
                operation: 1,
                size: Size {
                    rows: 8,
                    cols: 120,
                    pixel_width: 0,
                    pixel_height: 0,
                },
                history_lines: 24,
                palette: terminal::LaunchPalette {
                    ansi: [[0; 3]; 16],
                    foreground: [255; 3],
                    background: [0; 3],
                    cursor: [255; 3],
                },
            })
            .await
            .unwrap();
        let terminal::LaunchOutcome::Started { terminal } = reply.launch.outcome else {
            panic!("the terminal shell did not start");
        };
        let cwd = cwd.canonicalize().unwrap();
        for client in [&mut self.a, &mut self.b] {
            let view = client.open_screen(terminal).unwrap();
            timeout(Duration::from_secs(8), async {
                loop {
                    if let Some(frame) = client.session().screens().frame(view) {
                        let text: String =
                            frame.cells.iter().map(|cell| cell.text.as_str()).collect();
                        if text.contains("SHARED-PTY-READY") && text.contains(cwd.to_str().unwrap())
                        {
                            break;
                        }
                    }
                    client.step().await.unwrap();
                }
            })
            .await
            .unwrap_or_else(|_| panic!("terminal {id:?} did not publish shell output in {cwd:?}"));
        }
        let running = self
            .terminals
            .snapshot()
            .unwrap()
            .into_iter()
            .find(|entry| &entry.id.panel == id)
            .expect("shell session remains published");
        assert_eq!(running.terminal, Some(terminal));
        assert_eq!(running.state, terminal::SessionState::Running);
    }

    async fn finish(self) {
        drop(self.a);
        drop(self.b);
        self.stop.send(()).unwrap();
        timeout(Duration::from_secs(8), self.server)
            .await
            .unwrap()
            .unwrap();
    }
}

fn git(root: &Path, home: &Path, args: &[&str]) {
    let output = Command::new("/usr/bin/git")
        .env_clear()
        .env("HOME", home)
        .env("PATH", FIXTURE_PATH)
        .current_dir(root)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?} failed with {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

async fn connect(config: &EngineConfig, name: &str, key: u8) -> LocalReconnectSession {
    let mut session = LocalReconnectSession::new(
        LocalDocumentSession::new(ClientId::new(name).unwrap()),
        config.runtime.socket(),
        ClientDeclaration {
            public_key: vec![key],
            name: name.into(),
            features: vec![],
        },
    );
    session.enable_trust().unwrap();
    timeout(Duration::from_secs(8), async {
        while session.session().core().state() != DocumentConnectionState::Live
            || !session.session().workspace_ready()
        {
            session.step().await.unwrap();
        }
    })
    .await
    .unwrap();
    session
}

fn confirmed(session: &LocalReconnectSession) -> &cate_protocol::DocumentSnapshot {
    session.session().core().projection().unwrap().confirmed()
}

async fn await_sequence(client: &mut LocalReconnectSession, sequence: u64) {
    timeout(Duration::from_secs(8), async {
        while confirmed(client).sequence < sequence {
            client.step().await.unwrap();
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "expected document sequence {sequence}, got {}",
            confirmed(client).sequence
        )
    });
    assert_eq!(confirmed(client).sequence, sequence);
}

fn batch(operations: Vec<Operation>) -> Batch {
    Batch {
        operations,
        discard: Default::default(),
    }
}

fn panel_id(id: &str) -> PanelId {
    PanelId::new(id).unwrap()
}
fn dock_id(id: &str) -> DockId {
    DockId::new(id).unwrap()
}
fn canvas_id(id: &str) -> CanvasId {
    CanvasId::new(id).unwrap()
}
fn node_id(id: &str) -> NodeId {
    NodeId::new(id).unwrap()
}

fn record(kind: PanelKind, title: &str) -> Panel {
    Panel {
        kind,
        title: title.into(),
        canvas: None,
        worktree: None,
        fields: Default::default(),
    }
}

fn create(id: &str, kind: PanelKind, target: PlacementTarget) -> Operation {
    Operation::CreatePanel {
        id: panel_id(id),
        panel: record(kind, id),
        target,
    }
}

fn create_canvas(id: &str, canvas: &str, target: PlacementTarget) -> Operation {
    Operation::CreatePanel {
        id: panel_id(id),
        panel: Panel {
            canvas: Some(canvas_id(canvas)),
            ..record(PanelKind::Canvas, id)
        },
        target,
    }
}

fn main_target() -> PlacementTarget {
    PlacementTarget::Window {
        window: WindowId::main(),
        stack: dock_id("main-stack"),
    }
}

fn rect(x: f64, y: f64) -> Rect {
    Rect {
        x,
        y,
        width: 420.0,
        height: 320.0,
    }
}

fn canvas_target(node: &str, stack: &str, rect: Rect) -> PlacementTarget {
    PlacementTarget::CanvasNode {
        canvas: canvas_id("canvas"),
        node: node_id(node),
        stack: dock_id(stack),
        rect,
    }
}

fn main_dock(document: &Document) -> &Dock {
    document.windows[&WindowId::main()].dock.as_ref().unwrap()
}

fn stacks(dock: &Dock) -> usize {
    match dock {
        Dock::Stack { .. } => 1,
        Dock::Split { children, .. } => children.iter().map(stacks).sum(),
    }
}

#[tokio::test]
async fn either_client_can_move_and_resize_a_node_and_undo_belongs_to_the_author() {
    let mut pair = Pair::start().await;
    pair.start_canvas().await;
    let original = rect(100.0, 100.0);
    pair.change(
        Peer::A,
        vec![create(
            "moving",
            PanelKind::Terminal,
            canvas_target("node", "node-stack", original),
        )],
    )
    .await;
    let change_rect = |rect| Operation::SetNodeRect {
        canvas: canvas_id("canvas"),
        node: node_id("node"),
        rect,
    };
    let node_rect = |client: &LocalReconnectSession| {
        confirmed(client).document.canvases[&canvas_id("canvas")].nodes[&node_id("node")].rect
    };
    let moved = rect(700.0, 120.0);
    pair.change(Peer::B, vec![change_rect(moved)]).await;
    assert_eq!(node_rect(&pair.a), moved);
    let resized = Rect {
        width: 777.0,
        height: 555.0,
        ..moved
    };
    pair.change(Peer::A, vec![change_rect(resized)]).await;
    assert_eq!(node_rect(&pair.b), resized);
    let moved_again = Rect {
        x: 1400.0,
        y: 800.0,
        ..resized
    };
    pair.change(Peer::A, vec![change_rect(moved_again)]).await;
    assert_eq!(node_rect(&pair.b), moved_again);
    let sequence = confirmed(&pair.a).sequence + 1;
    pair.a
        .submit_layout_history(LayoutHistoryDirection::Undo)
        .unwrap();
    await_sequence(&mut pair.a, sequence).await;
    await_sequence(&mut pair.b, sequence).await;
    assert_eq!(node_rect(&pair.a), resized);
    assert_eq!(node_rect(&pair.b), resized);
    assert!(
        !pair
            .b
            .session()
            .core()
            .projection()
            .unwrap()
            .layout_history()
            .can_redo
    );
    pair.finish().await;
}

#[tokio::test]
async fn a_peer_rename_and_stack_leave_two_ordered_tabs_in_one_canvas_node() {
    let mut pair = Pair::start().await;
    pair.start_canvas().await;
    pair.change(
        Peer::A,
        vec![
            create(
                "first",
                PanelKind::Terminal,
                canvas_target("first-node", "first-stack", rect(100.0, 1500.0)),
            ),
            create(
                "second",
                PanelKind::Editor,
                canvas_target("second-node", "second-stack", rect(900.0, 1500.0)),
            ),
        ],
    )
    .await;
    pair.change(
        Peer::B,
        vec![Operation::SetTitle {
            id: panel_id("first"),
            title: "Renamed by B".into(),
        }],
    )
    .await;
    assert_eq!(
        confirmed(&pair.a).document.panels[&panel_id("first")].title,
        "Renamed by B"
    );
    pair.change(
        Peer::B,
        vec![Operation::MovePanel {
            id: panel_id("second"),
            target: PlacementTarget::Tab {
                stack: dock_id("first-stack"),
                index: 1,
            },
        }],
    )
    .await;
    let document = &confirmed(&pair.a).document;
    let canvas = &document.canvases[&canvas_id("canvas")];
    assert!(!canvas.nodes.contains_key(&node_id("second-node")));
    assert!(
        matches!(&canvas.nodes[&node_id("first-node")].dock, Dock::Stack { panels, .. }
        if panels == &[panel_id("first"), panel_id("second")])
    );
    pair.finish().await;
}

#[tokio::test]
async fn peers_share_dock_split_ratios_canvas_to_dock_moves_and_collapse() {
    let mut pair = Pair::start().await;
    pair.start_canvas().await;
    let split = dock_id("split");
    let right = dock_id("right");
    pair.change(
        Peer::A,
        vec![create(
            "right-panel",
            PanelKind::Surface,
            PlacementTarget::Split {
                stack: dock_id("main-stack"),
                new_stack: right.clone(),
                split: split.clone(),
                axis: Axis::Horizontal,
                ratio: 0.5,
                before: false,
            },
        )],
    )
    .await;
    assert_eq!(stacks(main_dock(&confirmed(&pair.b).document)), 2);
    pair.change(
        Peer::B,
        vec![Operation::SetSplitRatios {
            split,
            ratios: vec![0.7, 0.3],
        }],
    )
    .await;
    assert!(
        matches!(main_dock(&confirmed(&pair.a).document), Dock::Split { ratios, .. } if ratios == &[0.7, 0.3])
    );
    pair.change(
        Peer::A,
        vec![create(
            "moving",
            PanelKind::Surface,
            canvas_target("moving-node", "moving-stack", rect(1400.0, 1500.0)),
        )],
    )
    .await;
    pair.change(
        Peer::B,
        vec![Operation::MovePanel {
            id: panel_id("moving"),
            target: PlacementTarget::Tab {
                stack: right.clone(),
                index: 1,
            },
        }],
    )
    .await;
    let document = &confirmed(&pair.a).document;
    assert_eq!(
        document.placements().unwrap()[&panel_id("moving")],
        Placement::Window {
            window: WindowId::main(),
            stack: right,
            index: 1
        }
    );
    assert!(
        !document.canvases[&canvas_id("canvas")]
            .nodes
            .contains_key(&node_id("moving-node"))
    );
    pair.change(
        Peer::B,
        vec![
            Operation::RemovePanel {
                id: panel_id("right-panel"),
            },
            Operation::RemovePanel {
                id: panel_id("moving"),
            },
        ],
    )
    .await;
    assert_eq!(stacks(main_dock(&confirmed(&pair.a).document)), 1);
    pair.finish().await;
}

#[tokio::test]
async fn a_secondary_canvas_appears_in_the_peers_dock_and_is_removed_there() {
    let mut pair = Pair::start().await;
    pair.start_canvas().await;
    pair.change(
        Peer::A,
        vec![create_canvas(
            "second-canvas",
            "secondary",
            PlacementTarget::Tab {
                stack: dock_id("main-stack"),
                index: 1,
            },
        )],
    )
    .await;
    let before = confirmed(&pair.b).clone();
    assert_eq!(before.document.canvases.len(), 2);
    assert_eq!(
        before.document.placements().unwrap()[&panel_id("second-canvas")],
        Placement::Window {
            window: WindowId::main(),
            stack: dock_id("main-stack"),
            index: 1
        }
    );
    let nested = Operation::MovePanel {
        id: panel_id("second-canvas"),
        target: canvas_target("invalid-node", "invalid-stack", rect(0.0, 0.0)),
    };
    let result = pair
        .owner
        .apply(DocumentMutation {
            epoch: before.epoch,
            base_sequence: before.sequence,
            key: OperationKey {
                client: ClientId::new("invalid-canvas-move").unwrap(),
                counter: 1,
            },
            batch: batch(vec![nested]),
        })
        .await;
    assert_eq!(
        result.unwrap_err(),
        DocumentCommandError::InvalidBatch(NESTED_CANVAS.into())
    );
    assert_eq!(
        pair.owner.snapshot().await.unwrap().document,
        before.document
    );
    pair.change(
        Peer::B,
        vec![Operation::RemovePanel {
            id: panel_id("second-canvas"),
        }],
    )
    .await;
    let document = &confirmed(&pair.a).document;
    assert_eq!(document.canvases.len(), 1);
    assert!(!document.panels.contains_key(&panel_id("second-canvas")));
    pair.finish().await;
}

#[tokio::test]
async fn detaching_and_closing_a_window_updates_both_durable_projections() {
    let mut pair = Pair::start().await;
    pair.start_canvas().await;
    pair.change(
        Peer::A,
        vec![create(
            "detached-panel",
            PanelKind::Surface,
            canvas_target("detach-node", "detach-node-stack", rect(100.0, 2200.0)),
        )],
    )
    .await;
    let window = WindowId::new("detached-window").unwrap();
    let stack = dock_id("detached-stack");
    let id = panel_id("detached-panel");
    pair.change(
        Peer::A,
        vec![Operation::MovePanel {
            id: id.clone(),
            target: PlacementTarget::Window {
                window: window.clone(),
                stack: stack.clone(),
            },
        }],
    )
    .await;
    assert_eq!(
        confirmed(&pair.b).document.placements().unwrap()[&id],
        Placement::Window {
            window: window.clone(),
            stack,
            index: 0
        }
    );
    pair.change(
        Peer::B,
        vec![Operation::CloseWindow {
            window: window.clone(),
        }],
    )
    .await;
    assert!(!confirmed(&pair.a).document.windows.contains_key(&window));
    assert!(!confirmed(&pair.a).document.panels.contains_key(&id));
    pair.finish().await;
}

#[tokio::test]
async fn a_peer_observes_relation_creation_then_the_other_peers_label_kind_and_removal() {
    let mut pair = Pair::start().await;
    pair.start_canvas().await;
    pair.change(
        Peer::A,
        vec![create(
            "terminal",
            PanelKind::Terminal,
            canvas_target("terminal-node", "terminal-stack", rect(900.0, 2200.0)),
        )],
    )
    .await;
    pair.change(
        Peer::B,
        vec![create(
            "editor",
            PanelKind::Editor,
            canvas_target("editor-node", "editor-stack", rect(1700.0, 2200.0)),
        )],
    )
    .await;
    let id = RelationId::new("editor-context").unwrap();
    let context = Relation {
        from: panel_id("terminal"),
        to: panel_id("editor"),
        from_side: None,
        to_side: None,
        waypoint: None,
    };
    pair.change(
        Peer::A,
        vec![Operation::AddRelation {
            id: id.clone(),
            relation: context.clone(),
        }],
    )
    .await;
    assert_eq!(confirmed(&pair.b).document.relations[&id], context);
    let updated = Relation { ..context.clone() };
    pair.change(
        Peer::B,
        vec![Operation::CompareRelation {
            id: id.clone(),
            expected: Some(Box::new(context)),
            replacement: Some(Box::new(updated.clone())),
        }],
    )
    .await;
    assert_eq!(confirmed(&pair.a).document.relations[&id], updated);
    pair.change(Peer::B, vec![Operation::RemoveRelation { id: id.clone() }])
        .await;
    assert!(!confirmed(&pair.a).document.relations.contains_key(&id));
    pair.finish().await;
}

#[tokio::test]
async fn surface_replacement_keeps_identity_and_the_runtime_rejects_a_nested_canvas() {
    let mut pair = Pair::start().await;
    pair.start_canvas().await;
    let target = canvas_target("picker-node", "picker-stack", rect(80.0, 80.0));
    pair.change(Peer::A, vec![create("picker", PanelKind::Surface, target)])
        .await;
    let id = panel_id("picker");
    let before = confirmed(&pair.b).clone();
    assert_eq!(before.document.panels[&id].kind, PanelKind::Surface);
    let placement = before.document.placements().unwrap()[&id].clone();
    let nested = Operation::ReplacePanel {
        id: id.clone(),
        panel: Panel {
            canvas: Some(canvas_id("invalid-nested")),
            ..record(PanelKind::Canvas, "Forbidden canvas")
        },
    };
    assert_eq!(
        pair.b.submit(batch(vec![nested.clone()])).unwrap_err(),
        DocumentConnectionIssue::Projection(ProjectionError::InvalidEdit(NESTED_CANVAS.into()))
    );
    assert_eq!(
        pair.b.session().core().projection().unwrap().visible(),
        &before.document
    );
    let result = pair
        .owner
        .apply(DocumentMutation {
            epoch: before.epoch,
            base_sequence: before.sequence,
            key: OperationKey {
                client: ClientId::new("invalid-surface-replacement").unwrap(),
                counter: 1,
            },
            batch: batch(vec![nested]),
        })
        .await;
    assert_eq!(
        result.unwrap_err(),
        DocumentCommandError::InvalidBatch(NESTED_CANVAS.into())
    );
    let rejected = pair.owner.snapshot().await.unwrap();
    assert_eq!(rejected.sequence, before.sequence);
    assert_eq!(rejected.document, before.document);
    assert_eq!(
        confirmed(&pair.a).document.panels[&id].kind,
        PanelKind::Surface
    );
    assert_eq!(
        confirmed(&pair.b).document.panels[&id].kind,
        PanelKind::Surface
    );

    pair.change(
        Peer::B,
        vec![Operation::ReplacePanel {
            id: id.clone(),
            panel: record(PanelKind::Review, "Agent Review"),
        }],
    )
    .await;
    let document = &confirmed(&pair.a).document;
    assert_eq!(document.panels[&id].kind, PanelKind::Review);
    assert_eq!(document.placements().unwrap()[&id], placement);
    pair.finish().await;
}

#[tokio::test]
async fn five_shared_dock_stacks_keep_the_primary_canvas_and_collapse_after_cleanup() {
    let mut pair = Pair::start().await;
    pair.start_canvas().await;
    let mut root = dock_id("main-stack");
    let mut added = Vec::new();
    for (index, axis) in [
        Axis::Horizontal,
        Axis::Vertical,
        Axis::Horizontal,
        Axis::Vertical,
    ]
    .into_iter()
    .enumerate()
    {
        let panel = format!("split-panel-{index}");
        let next = dock_id(&format!("split-{index}"));
        pair.change(
            Peer::A,
            vec![create(
                &panel,
                PanelKind::Surface,
                PlacementTarget::Split {
                    stack: root,
                    new_stack: dock_id(&format!("split-stack-{index}")),
                    split: next.clone(),
                    axis,
                    ratio: 0.5,
                    before: false,
                },
            )],
        )
        .await;
        root = next;
        added.push(Operation::RemovePanel {
            id: panel_id(&panel),
        });
    }
    let document = &confirmed(&pair.b).document;
    assert_eq!(stacks(main_dock(document)), 5);
    assert_eq!(
        document.placements().unwrap()[&panel_id("first-canvas")],
        Placement::Window {
            window: WindowId::main(),
            stack: dock_id("main-stack"),
            index: 0
        }
    );
    pair.change(Peer::A, added).await;
    assert_eq!(stacks(main_dock(&confirmed(&pair.b).document)), 1);
    pair.finish().await;
}

fn linked_terminal_operations(
    name: &str,
    source: PanelId,
    target: PlacementTarget,
    worktree: Option<cate_model::WorktreeId>,
) -> Vec<Operation> {
    let id = panel_id(name);
    vec![
        Operation::CreatePanel {
            id: id.clone(),
            panel: Panel {
                worktree,
                ..record(PanelKind::Terminal, name)
            },
            target,
        },
        Operation::AddRelation {
            id: RelationId::new(name).unwrap(),
            relation: Relation {
                from: source,
                to: id,
                from_side: None,
                to_side: None,
                waypoint: None,
            },
        },
    ]
}

#[tokio::test]
async fn either_peer_can_create_a_linked_terminal_from_each_supported_origin_and_share_the_pty() {
    let mut pair = Pair::start().await;
    pair.start_canvas().await;
    let cwd = pair.workspace.clone();
    for (author, client) in [("a", Peer::A), ("b", Peer::B)] {
        for (origin, kind) in [
            ("terminal", PanelKind::Terminal),
            ("editor", PanelKind::Editor),
            ("browser", PanelKind::Browser),
            ("review", PanelKind::Review),
        ] {
            let source = format!("{author}-{origin}-source");
            let link = format!("{author}-{origin}-linked");
            pair.change(
                Peer::A,
                vec![create(
                    &source,
                    kind,
                    canvas_target(&source, &source, rect(80.0, 80.0)),
                )],
            )
            .await;
            pair.change(
                client,
                linked_terminal_operations(
                    &link,
                    panel_id(&source),
                    canvas_target(&link, &link, rect(340.0, 100.0)),
                    None,
                ),
            )
            .await;
            let relation = &confirmed(&pair.a).document.relations[&RelationId::new(&link).unwrap()];
            assert_eq!(relation.from, panel_id(&source));
            assert_eq!(relation.to, panel_id(&link));
            pair.assert_live_shell_in_both_clients(&panel_id(&link), &cwd)
                .await;
        }
    }
    pair.finish().await;
}

#[tokio::test]
async fn replacing_a_canvas_surface_with_terminal_keeps_the_node_and_shares_actual_pty_output() {
    let mut pair = Pair::start().await;
    pair.start_canvas().await;
    let id = panel_id("becomes-terminal");
    pair.change(
        Peer::A,
        vec![create(
            "becomes-terminal",
            PanelKind::Surface,
            canvas_target("picker", "picker-stack", rect(900.0, 80.0)),
        )],
    )
    .await;
    let place = confirmed(&pair.b).document.placements().unwrap()[&id].clone();
    pair.change(
        Peer::B,
        vec![Operation::ReplacePanel {
            id: id.clone(),
            panel: record(PanelKind::Terminal, "From surface"),
        }],
    )
    .await;
    assert_eq!(
        confirmed(&pair.a).document.placements().unwrap()[&id],
        place
    );
    assert_eq!(
        confirmed(&pair.a).document.panels[&id].kind,
        PanelKind::Terminal
    );
    let cwd = pair.workspace.clone();
    pair.assert_live_shell_in_both_clients(&id, &cwd).await;
    pair.finish().await;
}

struct LinkedWorktreeTerminal {
    pair: Pair,
    worktree: cate_model::WorktreeId,
    removal: cate_protocol::repository_rpc::RemoveWorktreeRequest,
}

async fn start_linked_worktree_terminal() -> LinkedWorktreeTerminal {
    use cate_model::WorktreeStatus;
    use cate_protocol::{
        file_rpc::FilePath,
        repository_rpc::{CreateWorktreeRequest, LinkedCheckout, RemoveWorktreeRequest},
    };

    let mut pair = Pair::start_workspace(true).await;
    pair.start_canvas().await;
    let commit = pair.b.repository_status().await.unwrap().head.unwrap();
    let linked = pair
        .b
        .repository_create_worktree(&CreateWorktreeRequest {
            name: "shared-feature".into(),
            commit,
        })
        .await
        .unwrap();
    let LinkedCheckout::Ready {
        path: FilePath::Utf8(path),
    } = linked.checkout
    else {
        panic!("expected a ready UTF-8 worktree path");
    };
    let ready = pair.owner.snapshot().await.unwrap();
    let (worktree, worktree_record) = ready
        .document
        .worktrees
        .iter()
        .find(|(_, record)| record.path == path)
        .expect("durable worktree record");
    assert_eq!(worktree_record.status, WorktreeStatus::Ready);
    await_sequence(&mut pair.a, ready.sequence).await;
    await_sequence(&mut pair.b, ready.sequence).await;
    assert_eq!(
        confirmed(&pair.a).document.worktrees[worktree],
        *worktree_record
    );
    assert_eq!(
        confirmed(&pair.b).document.worktrees[worktree],
        *worktree_record
    );
    let listed = pair.a.repository_worktrees().await.unwrap();
    assert!(
        listed
            .linked
            .iter()
            .any(|entry| entry.registration == linked.registration
                && entry.checkout
                    == LinkedCheckout::Ready {
                        path: FilePath::Utf8(path.clone())
                    })
    );

    let source = panel_id("worktree-source");
    pair.change(
        Peer::A,
        vec![Operation::CreatePanel {
            id: source.clone(),
            panel: Panel {
                worktree: Some(worktree.clone()),
                ..record(PanelKind::Terminal, "From worktree")
            },
            target: canvas_target("worktree-source", "worktree-source", rect(80.0, 80.0)),
        }],
    )
    .await;
    let linked_id = panel_id("worktree-link");
    pair.change(
        Peer::B,
        linked_terminal_operations(
            "worktree-link",
            source.clone(),
            canvas_target("worktree-link", "worktree-link", rect(340.0, 100.0)),
            Some(worktree.clone()),
        ),
    )
    .await;
    let relation_id = RelationId::new("worktree-link").unwrap();
    assert_eq!(
        confirmed(&pair.b).document.relations[&relation_id].from,
        source
    );
    assert_eq!(
        confirmed(&pair.a).document.relations[&relation_id].to,
        linked_id
    );
    pair.assert_live_shell_in_both_clients(&linked_id, Path::new(&path))
        .await;

    LinkedWorktreeTerminal {
        pair,
        worktree: worktree.clone(),
        removal: RemoveWorktreeRequest {
            registration: linked.registration,
            observation: linked.observation.unwrap(),
        },
    }
}

#[tokio::test]
async fn a_worktree_created_by_one_peer_hosts_a_linked_pty_visible_to_both() {
    start_linked_worktree_terminal().await.pair.finish().await;
}

#[tokio::test]
#[ignore = "gap: shared-worktree-removal-panel-retirement"]
async fn removing_a_shared_worktree_retires_its_running_terminal_and_bound_panels() {
    let LinkedWorktreeTerminal {
        mut pair,
        worktree,
        removal,
    } = start_linked_worktree_terminal().await;
    let result = pair.a.repository_remove_worktree(&removal).await;
    assert!(
        result.is_ok(),
        "worktree removal should close its bound panels. Observed {result:?}"
    );
    let removed = pair.owner.snapshot().await.unwrap();
    await_sequence(&mut pair.a, removed.sequence).await;
    await_sequence(&mut pair.b, removed.sequence).await;
    for client in [&pair.a, &pair.b] {
        let document = &confirmed(client).document;
        assert!(!document.worktrees.contains_key(&worktree));
        assert!(!document.panels.contains_key(&panel_id("worktree-link")));
        assert!(!document.panels.contains_key(&panel_id("worktree-source")));
        assert!(
            !document
                .relations
                .contains_key(&RelationId::new("worktree-link").unwrap())
        );
    }
    pair.finish().await;
}

#[tokio::test]
async fn an_observing_peer_cannot_undo_the_authors_move() {
    let mut pair = Pair::start().await;
    pair.start_canvas().await;
    let origin = rect(100.0, 800.0);
    pair.change(
        Peer::A,
        vec![create(
            "moving",
            PanelKind::Terminal,
            canvas_target("node", "node-stack", origin),
        )],
    )
    .await;
    let moved = rect(1400.0, 800.0);
    pair.change(
        Peer::A,
        vec![Operation::SetNodeRect {
            canvas: canvas_id("canvas"),
            node: node_id("node"),
            rect: moved,
        }],
    )
    .await;
    let before = confirmed(&pair.b).clone();
    assert_eq!(
        before.document.canvases[&canvas_id("canvas")].nodes[&node_id("node")].rect,
        moved
    );
    assert_eq!(
        pair.b
            .submit_layout_history(LayoutHistoryDirection::Undo)
            .unwrap_err(),
        DocumentConnectionIssue::Projection(ProjectionError::NoHistory)
    );
    assert_eq!(*confirmed(&pair.b), before);

    pair.a
        .submit_layout_history(LayoutHistoryDirection::Undo)
        .unwrap();
    await_sequence(&mut pair.a, before.sequence + 1).await;
    await_sequence(&mut pair.b, before.sequence + 1).await;
    assert_eq!(
        confirmed(&pair.b).document.canvases[&canvas_id("canvas")].nodes[&node_id("node")].rect,
        origin
    );
    assert_eq!(confirmed(&pair.a), confirmed(&pair.b));
    pair.finish().await;
}

#[tokio::test]
async fn moving_a_canvas_panel_into_its_dock_inserts_it_beside_the_canvas_and_retires_the_node() {
    let mut pair = Pair::start().await;
    pair.start_canvas().await;
    let stack = dock_id("main-stack");
    let canvas = canvas_id("canvas");
    let moving_node = node_id("moving-node");
    let moved = panel_id("moving");
    pair.change(
        Peer::A,
        vec![
            create(
                "neighbor",
                PanelKind::Surface,
                PlacementTarget::Tab {
                    stack: stack.clone(),
                    index: 1,
                },
            ),
            create(
                "moving",
                PanelKind::Surface,
                canvas_target("moving-node", "moving-stack", rect(600.0, 400.0)),
            ),
        ],
    )
    .await;
    let before = &confirmed(&pair.b).document;
    assert_eq!(
        main_dock(before),
        &Dock::Stack {
            id: stack.clone(),
            panels: vec![panel_id("first-canvas"), panel_id("neighbor")]
        }
    );
    assert!(before.canvases[&canvas].nodes.contains_key(&moving_node));
    pair.change(
        Peer::B,
        vec![Operation::MovePanel {
            id: moved.clone(),
            target: PlacementTarget::Tab {
                stack: stack.clone(),
                index: 1,
            },
        }],
    )
    .await;
    for client in [&pair.a, &pair.b] {
        let doc = &confirmed(client).document;
        assert_eq!(
            main_dock(doc),
            &Dock::Stack {
                id: stack.clone(),
                panels: vec![
                    panel_id("first-canvas"),
                    moved.clone(),
                    panel_id("neighbor")
                ]
            }
        );
        assert_eq!(
            doc.placements().unwrap()[&moved],
            Placement::Window {
                window: WindowId::main(),
                stack: stack.clone(),
                index: 1
            }
        );
        assert!(!doc.canvases[&canvas].nodes.contains_key(&moving_node));
    }
    pair.finish().await;
}

#[tokio::test]
async fn a_group_move_updates_both_selected_nodes_in_one_revision_and_keeps_neighbors_fixed() {
    use cate_model::{CanvasRectChange, node_minimum};

    let mut pair = Pair::start().await;
    pair.start_canvas().await;
    let canvas = canvas_id("canvas");
    let positions = [
        ("left", rect(0.0, 0.0)),
        ("right", rect(600.0, 110.0)),
        ("unselected", rect(1200.0, 10.0)),
    ];
    pair.change(
        Peer::A,
        positions
            .iter()
            .map(|(id, at)| {
                create(
                    id,
                    PanelKind::Surface,
                    canvas_target(id, &format!("{id}-stack"), *at),
                )
            })
            .collect(),
    )
    .await;
    let before = confirmed(&pair.b).sequence;
    let document = &confirmed(&pair.b).document;
    let changes: Vec<_> = positions[..2]
        .iter()
        .map(|(id, at)| CanvasRectChange {
            node: node_id(id),
            expected: *at,
            replacement: Rect {
                x: at.x + 64.0,
                y: at.y - 32.0,
                ..*at
            },
            minimum: node_minimum(
                &document.panels,
                &document.canvases[&canvas].nodes[&node_id(id)].dock,
            ),
        })
        .collect();
    pair.change(
        Peer::B,
        vec![Operation::CompareCanvasArrangement {
            canvas: canvas.clone(),
            entire_canvas: false,
            changes: changes.clone(),
        }],
    )
    .await;
    for client in [&pair.a, &pair.b] {
        let snapshot = confirmed(client);
        assert_eq!(snapshot.sequence, before + 1);
        let nodes = &snapshot.document.canvases[&canvas].nodes;
        for change in &changes {
            assert_eq!(nodes[&change.node].rect, change.replacement);
        }
        assert_eq!(nodes[&node_id(positions[2].0)].rect, positions[2].1);
    }
    pair.finish().await;
}

#[tokio::test]
async fn implicit_primary_is_a_terminal_checkout_and_browser_has_no_checkout() {
    let LinkedWorktreeTerminal {
        mut pair, worktree, ..
    } = start_linked_worktree_terminal().await;
    let workspace = pair.workspace.clone();
    let primary = panel_id("implicit-primary");
    let browser = panel_id("unbound-browser");
    pair.change(
        Peer::A,
        vec![
            create(
                browser.as_str(),
                PanelKind::Browser,
                canvas_target("browser-node", "browser-stack", rect(900.0, 100.0)),
            ),
            create(
                primary.as_str(),
                PanelKind::Terminal,
                canvas_target("primary-node", "primary-stack", rect(1200.0, 100.0)),
            ),
        ],
    )
    .await;

    let document = &confirmed(&pair.b).document;
    assert_eq!(document.panels[&primary].worktree, None);
    assert_eq!(document.panels[&browser].worktree, None);
    assert_eq!(
        document.panels[&panel_id("worktree-link")].worktree,
        Some(worktree)
    );
    assert!(
        pair.terminals
            .snapshot()
            .unwrap()
            .into_iter()
            .all(|entry| entry.id.panel != browser),
        "a Browser must not have a terminal worktree launch context"
    );
    pair.assert_live_shell_in_both_clients(&primary, &workspace)
        .await;
    pair.finish().await;
}

#[tokio::test]
async fn a_terminal_binding_and_an_editor_file_route_keep_their_distinct_checkout_scopes() {
    use cate_protocol::file_rpc::FilePath;

    let LinkedWorktreeTerminal {
        mut pair,
        worktree,
        removal,
    } = start_linked_worktree_terminal().await;
    let linked_path = PathBuf::from(&confirmed(&pair.a).document.worktrees[&worktree].path);
    let primary_file = pair.workspace.join("checkout-source.txt");
    let linked_file = linked_path.join("checkout-source.txt");
    let outside_file = pair._fixture.root().join("outside-checkout.txt");
    fs::write(&primary_file, "primary file\n").unwrap();
    fs::write(&linked_file, "linked editor file\n").unwrap();
    fs::write(&outside_file, "outside file\n").unwrap();

    let running = pair
        .terminals
        .snapshot()
        .unwrap()
        .into_iter()
        .find(|entry| entry.id.panel == panel_id("worktree-link"))
        .unwrap();
    let request = |path| terminal::TerminalLinkRequest {
        epoch: running.id.epoch.clone(),
        terminal: running.terminal.unwrap(),
        path,
    };
    let relative = FilePath::Utf8("checkout-source.txt".into());
    let into_primary = pair
        .a
        .resolve_terminal_link(&request(primary_file.to_str().unwrap().into()))
        .await
        .unwrap();
    assert_eq!(into_primary.file, Some(relative.clone()));
    assert!(into_primary.checkout.is_none());
    let outside = pair
        .a
        .resolve_terminal_link(&request(outside_file.to_str().unwrap().into()))
        .await
        .unwrap();
    assert!(outside.file.is_none());
    assert!(outside.checkout.is_none());

    let from_linked_terminal = pair
        .a
        .resolve_terminal_link(&request("checkout-source.txt".into()))
        .await
        .unwrap();
    assert_eq!(from_linked_terminal.file, Some(relative.clone()));
    let checkout = from_linked_terminal
        .checkout
        .expect("the linked editor source must keep its checkout");
    assert_eq!(checkout.registration, removal.registration);

    let editor = panel_id("from-linked-file");
    pair.change(
        Peer::A,
        vec![Operation::CreatePanel {
            id: editor.clone(),
            panel: Panel {
                worktree: Some(worktree.clone()),
                fields: [("filePath".into(), serde_json::to_value(&relative).unwrap())].into(),
                ..record(PanelKind::Editor, "checkout-source.txt")
            },
            target: canvas_target("editor-node", "editor-stack", rect(600.0, 200.0)),
        }],
    )
    .await;
    let peer_editor = &confirmed(&pair.b).document.panels[&editor];
    assert_eq!(peer_editor.worktree, Some(worktree));
    assert_eq!(peer_editor.editor_file_path(), Some(relative.clone()));
    let read = pair
        .b
        .read_worktree_file_owned(checkout, relative.clone(), 32)
        .unwrap();
    let opened = timeout(Duration::from_secs(8), async {
        loop {
            if let Some(result) = pair.b.take_file_result_for(read) {
                break result;
            }
            pair.b.step().await.unwrap();
        }
    })
    .await
    .expect("the linked editor read should receive the selected checkout's bytes");
    assert_eq!(opened.path, relative);
    assert_eq!(opened.result.unwrap().bytes, b"linked editor file\n");
    pair.finish().await;
}

#[tokio::test]
async fn moving_a_tab_from_a_multi_tab_canvas_node_preserves_the_original_node() {
    let mut pair = Pair::start().await;
    pair.start_canvas().await;
    let origin = rect(100.0, 1_000.0);
    let neighbor = rect(600.0, 1_000.0);
    let destination = rect(1_100.0, 1_000.0);
    pair.change(
        Peer::A,
        vec![
            create(
                "p1",
                PanelKind::Terminal,
                canvas_target("n1", "stack-n1", origin),
            ),
            create(
                "p2",
                PanelKind::Terminal,
                canvas_target("n2", "stack-n2", neighbor),
            ),
            create(
                "p3",
                PanelKind::Terminal,
                PlacementTarget::Tab {
                    stack: dock_id("stack-n1"),
                    index: 1,
                },
            ),
        ],
    )
    .await;
    let before = confirmed(&pair.b).clone();
    let original = &before.document.canvases[&canvas_id("canvas")];
    assert_eq!(
        original.nodes[&node_id("n1")].dock,
        Dock::Stack {
            id: dock_id("stack-n1"),
            panels: vec![panel_id("p1"), panel_id("p3")],
        }
    );
    let terminal_id = || {
        pair.terminals
            .snapshot()
            .unwrap()
            .into_iter()
            .find(|terminal| terminal.id.panel == panel_id("p3"))
            .unwrap()
            .id
    };
    let original_session = terminal_id();

    pair.change(
        Peer::A,
        vec![Operation::MovePanel {
            id: panel_id("p3"),
            target: canvas_target("detached-p3", "detached-stack", destination),
        }],
    )
    .await;
    let observed = confirmed(&pair.b);
    assert_eq!(observed.sequence, before.sequence + 1);
    assert_eq!(observed.document.panels, before.document.panels);
    assert_eq!(observed.document.windows, before.document.windows);
    let nodes = &observed.document.canvases[&canvas_id("canvas")].nodes;
    assert_eq!(nodes[&node_id("n1")].rect, origin);
    assert_eq!(
        nodes[&node_id("n1")].dock,
        Dock::Stack {
            id: dock_id("stack-n1"),
            panels: vec![panel_id("p1")],
        }
    );
    assert_eq!(nodes[&node_id("n2")], original.nodes[&node_id("n2")]);
    assert_eq!(nodes[&node_id("detached-p3")].rect, destination);
    assert_eq!(
        nodes[&node_id("detached-p3")].dock,
        Dock::Stack {
            id: dock_id("detached-stack"),
            panels: vec![panel_id("p3")],
        }
    );
    assert_eq!(nodes.len(), original.nodes.len() + 1);
    assert_eq!(
        pair.terminals
            .snapshot()
            .unwrap()
            .into_iter()
            .find(|terminal| terminal.id.panel == panel_id("p3"))
            .unwrap()
            .id,
        original_session,
    );
    pair.a
        .submit_layout_history(LayoutHistoryDirection::Undo)
        .unwrap();
    await_sequence(&mut pair.a, before.sequence + 2).await;
    await_sequence(&mut pair.b, before.sequence + 2).await;
    assert_eq!(confirmed(&pair.a).document, before.document);
    assert_eq!(confirmed(&pair.b).document, before.document);
    pair.finish().await;
}

#[tokio::test]
async fn moving_a_panel_between_canvas_panes_retires_only_the_emptied_source_node() {
    let mut pair = Pair::start().await;
    let (source, destination) = (canvas_id("C"), canvas_id("D"));
    let (source_node, target_node) = (node_id("N1"), node_id("D1"));
    let drop_rect = Rect {
        x: 105.0,
        y: 405.0,
        width: 200.0,
        height: 150.0,
    };
    let on_canvas =
        |canvas: &CanvasId, node: &NodeId, stack: &str, rect| PlacementTarget::CanvasNode {
            canvas: canvas.clone(),
            node: node.clone(),
            stack: dock_id(stack),
            rect,
        };
    pair.change(
        Peer::A,
        vec![
            create_canvas(
                "cv",
                "C",
                PlacementTarget::Window {
                    window: WindowId::main(),
                    stack: dock_id("s1"),
                },
            ),
            create(
                "n1",
                PanelKind::Terminal,
                on_canvas(
                    &source,
                    &source_node,
                    "ns1",
                    Rect {
                        x: 100.0,
                        y: 100.0,
                        width: 200.0,
                        height: 150.0,
                    },
                ),
            ),
            create_canvas(
                "cv2",
                "D",
                PlacementTarget::Split {
                    stack: dock_id("s1"),
                    new_stack: dock_id("s2"),
                    split: dock_id("sp"),
                    axis: Axis::Horizontal,
                    ratio: 0.5,
                    before: false,
                },
            ),
            create(
                "target-sentinel",
                PanelKind::Terminal,
                on_canvas(
                    &destination,
                    &target_node,
                    "target-stack",
                    rect(170.0, 100.0),
                ),
            ),
        ],
    )
    .await;
    let before = confirmed(&pair.b).clone();
    assert_eq!(
        main_dock(&before.document),
        &Dock::Split {
            id: dock_id("sp"),
            axis: Axis::Horizontal,
            ratios: vec![0.5, 0.5],
            children: vec![
                Dock::Stack {
                    id: dock_id("s1"),
                    panels: vec![panel_id("cv")]
                },
                Dock::Stack {
                    id: dock_id("s2"),
                    panels: vec![panel_id("cv2")]
                },
            ],
        }
    );
    let moved = panel_id("n1");
    let terminal = pair
        .terminals
        .snapshot()
        .unwrap()
        .into_iter()
        .find(|terminal| terminal.id.panel == moved)
        .unwrap()
        .id;
    let new_node = node_id("N1-on-D");
    pair.change(
        Peer::A,
        vec![Operation::MovePanel {
            id: moved.clone(),
            target: on_canvas(&destination, &new_node, "ns1-on-D", drop_rect),
        }],
    )
    .await;
    let after = confirmed(&pair.b);
    assert_eq!(after.sequence, before.sequence + 1);
    assert_eq!(after.document.windows, before.document.windows);
    assert_eq!(after.document.panels, before.document.panels);
    assert!(after.document.canvases[&source].nodes.is_empty());
    let targets = &after.document.canvases[&destination].nodes;
    assert_eq!(
        targets[&target_node],
        before.document.canvases[&destination].nodes[&target_node]
    );
    assert_eq!(targets[&new_node].rect, drop_rect);
    assert_eq!(targets.len(), 2);
    assert_eq!(
        after.document.placements().unwrap()[&moved],
        Placement::Canvas {
            canvas: destination,
            node: new_node,
            stack: dock_id("ns1-on-D"),
            index: 0,
        }
    );
    assert!(
        pair.terminals
            .snapshot()
            .unwrap()
            .iter()
            .any(|entry| entry.id == terminal)
    );

    pair.a
        .submit_layout_history(LayoutHistoryDirection::Undo)
        .unwrap();
    await_sequence(&mut pair.a, before.sequence + 2).await;
    await_sequence(&mut pair.b, before.sequence + 2).await;
    assert_eq!(confirmed(&pair.a).document, before.document);
    assert_eq!(confirmed(&pair.b).document, before.document);
    pair.finish().await;
}
