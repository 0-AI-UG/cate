#![cfg(unix)]

use cate_client::{DocumentConnectionState, LayoutHistoryDirection};
use cate_desktop::{
    CanvasArrangement, CanvasDirection, CanvasViewport, LocalDocumentSession, LocalReconnectSession,
};
use cate_engine::{EngineConfig, PanelDocumentGuard};
use cate_model::{
    Batch, Canvas, CanvasId, CanvasNode, CanvasRectChange, ClientId, Dock, DockId, Document,
    NodeId, Operation, Panel, PanelId, PanelKind, PanelSize, Placement, PlacementTarget, Point,
    Rect, WindowId, Worktree, WorktreeId, WorktreeStatus,
    canvas::{PlacementContext, PlacementPlan, plan_placement},
    node_minimum,
};
use cate_protocol::{ClientDeclaration, DocumentSnapshot, trust_rpc::TrustChange};
use cate_test_support::TestRun;
use std::{collections::BTreeSet, fs, path::Path, sync::Arc, time::Duration};
use tokio::{sync::oneshot, task::JoinHandle, time::timeout};

#[test]
#[ignore = "gap: canvas-store-creation-order"]
fn canvas_projection_preserves_creation_order_with_reverse_sorted_identifiers() {
    let panel = |kind, canvas| Panel {
        kind,
        title: String::new(),
        canvas,
        worktree: None,
        fields: Default::default(),
    };
    let canvas = CanvasId::new("canvas").unwrap();
    let mut operations = vec![Operation::CreatePanel {
        id: PanelId::new("canvas-panel").unwrap(),
        panel: panel(PanelKind::Canvas, Some(canvas.clone())),
        target: PlacementTarget::Window {
            window: WindowId::main(),
            stack: DockId::new("root").unwrap(),
        },
    }];
    let created = ["z-first", "m-second", "a-third"];
    for (index, id) in created.into_iter().enumerate() {
        operations.push(Operation::CreatePanel {
            id: PanelId::new(id).unwrap(),
            panel: panel(PanelKind::Surface, None),
            target: PlacementTarget::CanvasNode {
                canvas: canvas.clone(),
                node: NodeId::new(id).unwrap(),
                stack: DockId::new(id).unwrap(),
                rect: Rect {
                    x: 40.0 + index as f64 * 280.0,
                    y: 60.0,
                    width: 220.0,
                    height: 170.0,
                },
            },
        });
    }
    let mut document = Document::default();
    document
        .apply_batch(
            &Batch {
                operations,
                discard: Default::default(),
            },
            |_| Ok(()),
        )
        .unwrap();
    let camera = CanvasViewport::new(Point { x: 0.0, y: 0.0 }, 1.0, 1000.0, 800.0).unwrap();
    let projected = camera
        .projected_node_rects(&document.canvases[&canvas], |_| None)
        .map(|(id, _, _)| id.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        projected, created,
        "equal-z native projection must start from document creation order"
    );
}

#[test]
fn viewport_projection_reuses_visible_node_records_after_pan_and_zoom() {
    let node = |name, x| {
        (
            NodeId::new(name).unwrap(),
            CanvasNode {
                creation: 0,
                rect: Rect {
                    x,
                    y: 145.0,
                    width: 140.0,
                    height: 110.0,
                },
                dock: Dock::Stack {
                    id: DockId::new(name).unwrap(),
                    panels: vec![PanelId::new(name).unwrap()],
                },
            },
        )
    };
    let canvas = Canvas {
        nodes: [node("first", 120.0), node("second", 360.0)].into(),
    };
    let origin = CanvasViewport::new(Point { x: 0.0, y: 0.0 }, 1.0, 1000.0, 800.0).unwrap();
    let pan = origin.pan_by(Point { x: 10.0, y: 20.0 }).unwrap();
    let zoom = pan.zoom_at(Point { x: 0.0, y: 0.0 }, 2.0).unwrap();
    let before = origin
        .projected_node_rects(&canvas, |_| None)
        .collect::<Vec<_>>();
    let after = zoom
        .projected_node_rects(&canvas, |_| None)
        .collect::<Vec<_>>();
    assert_eq!(before.len(), 2);
    assert_eq!(after.len(), before.len());
    for ((id, node, world), (after_id, after_node, after_world)) in before.into_iter().zip(after) {
        assert_eq!(id, after_id);
        assert!(std::ptr::eq(node, after_node));
        assert_eq!(world, after_world);
        let point = Point {
            x: world.x,
            y: world.y,
        };
        assert_eq!(
            zoom.canvas_to_screen(point).unwrap(),
            Point {
                x: (world.x + 10.0) * 2.0,
                y: (world.y + 20.0) * 2.0
            },
        );
    }
}

struct Workspace {
    _fixture: TestRun,
    owner: LocalReconnectSession,
    viewer: LocalReconnectSession,
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

fn tracked(client: &LocalReconnectSession) -> &DocumentSnapshot {
    client.session().core().projection().unwrap().confirmed()
}

async fn connect(config: &EngineConfig, name: &str, key: u8) -> LocalReconnectSession {
    let mut client = LocalReconnectSession::new(
        LocalDocumentSession::new(ClientId::new(name).unwrap()),
        config.runtime.socket(),
        ClientDeclaration {
            public_key: vec![key; 32],
            name: name.into(),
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

async fn revision(client: &mut LocalReconnectSession, sequence: u64) {
    timeout(Duration::from_secs(8), async {
        while tracked(client).sequence < sequence {
            client.step().await.unwrap();
        }
        assert_eq!(tracked(client).sequence, sequence);
    })
    .await
    .unwrap();
}

impl Workspace {
    async fn start() -> Self {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().join("p");
        fs::create_dir(&root).unwrap();
        let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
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
        let (stop, done) = oneshot::channel();
        let task = tokio::spawn(async move {
            runtime.serve(async { done.await.unwrap() }).await.unwrap();
        });
        let owner = connect(&config, "canvas-owner", 92).await;
        let viewer = connect(&config, "canvas-viewer", 93).await;
        let mut workspace = Self {
            _fixture: fixture,
            owner,
            viewer,
            stop,
            task,
        };
        workspace.submit(seed()).await;
        workspace
    }

    async fn submit(&mut self, operations: Vec<Operation>) {
        let expected = tracked(&self.owner).sequence + 1;
        self.owner
            .submit(Batch {
                operations,
                discard: Default::default(),
            })
            .unwrap();
        self.confirm(expected).await;
    }

    async fn confirm(&mut self, expected: u64) {
        revision(&mut self.owner, expected).await;
        revision(&mut self.viewer, expected).await;
        assert_eq!(
            tracked(&self.owner).document,
            tracked(&self.viewer).document
        );
    }

    async fn undo(&mut self) {
        let expected = tracked(&self.owner).sequence + 1;
        self.owner
            .submit_layout_history(LayoutHistoryDirection::Undo)
            .unwrap();
        self.confirm(expected).await;
    }

    async fn finish(self) {
        drop(self.owner);
        drop(self.viewer);
        self.stop.send(()).unwrap();
        timeout(Duration::from_secs(8), self.task)
            .await
            .unwrap()
            .unwrap();
    }
}

fn scene() -> CanvasId {
    CanvasId::new("canvas-store").unwrap()
}

fn seed() -> Vec<Operation> {
    let root = DockId::new("root").unwrap();
    let panel = |kind, canvas, title: &str| Panel {
        kind,
        title: title.into(),
        canvas,
        worktree: None,
        fields: Default::default(),
    };
    let mut operations = vec![
        Operation::CreatePanel {
            id: PanelId::new("canvas-owner").unwrap(),
            panel: panel(PanelKind::Canvas, Some(scene()), "Canvas"),
            target: PlacementTarget::Window {
                window: WindowId::main(),
                stack: root.clone(),
            },
        },
        Operation::CreatePanel {
            id: PanelId::new("move-me").unwrap(),
            panel: panel(PanelKind::Surface, None, "From main dock"),
            target: PlacementTarget::Tab {
                stack: root,
                index: 1,
            },
        },
    ];
    for (name, x, y, width, height) in [
        ("z-first", 100.0, 100.0, 290.0, 185.0),
        ("m-second", 430.0, 145.0, 230.0, 190.0),
        ("a-third", 312.0, 390.0, 265.0, 175.0),
    ] {
        operations.push(Operation::CreatePanel {
            id: PanelId::new(name).unwrap(),
            panel: panel(PanelKind::Surface, None, name),
            target: PlacementTarget::CanvasNode {
                canvas: scene(),
                node: NodeId::new(name).unwrap(),
                stack: DockId::new(name).unwrap(),
                rect: Rect {
                    x,
                    y,
                    width,
                    height,
                },
            },
        });
    }
    operations
}

#[test]
fn moving_a_canvas_node_and_seeding_worktree_bindings_are_document_edits() {
    let apply = |document: &mut Document, operations| {
        document
            .apply_batch(
                &Batch {
                    operations,
                    discard: Default::default(),
                },
                |_| Ok(()),
            )
            .unwrap();
    };
    let mut document = Document::default();
    apply(&mut document, seed());
    let canvas = scene();
    let node = NodeId::new("m-second").unwrap();
    let panel = PanelId::new("m-second").unwrap();
    let mut expected = document.clone();
    let moved = Rect {
        x: 420.0,
        y: 40.0,
        ..document.canvases[&canvas].nodes[&node].rect
    };
    apply(
        &mut document,
        vec![Operation::SetNodeRect {
            canvas: canvas.clone(),
            node: node.clone(),
            rect: moved,
        }],
    );
    expected
        .canvases
        .get_mut(&canvas)
        .unwrap()
        .nodes
        .get_mut(&node)
        .unwrap()
        .rect = moved;
    assert_eq!(document, expected);

    let mut seed = Vec::new();
    let fixture = TestRun::new().unwrap();
    for (name, color) in [("green", "#00ff00"), ("blue", "#0000ff")] {
        let id = WorktreeId::new(name).unwrap();
        let path = fixture.root().join(name);
        let worktree = Worktree {
            path: path.to_str().unwrap().into(),
            color: color.into(),
            label: None,
            pr_number: None,
            status: WorktreeStatus::Ready,
        };
        expected.worktrees.insert(id.clone(), worktree.clone());
        seed.push(Operation::SetWorktree { id, worktree });
    }
    apply(&mut document, seed);
    assert_eq!(document, expected);

    let second = WorktreeId::new("blue").unwrap();
    apply(
        &mut document,
        vec![Operation::SetPanelWorktree {
            id: panel.clone(),
            worktree: Some(second.clone()),
        }],
    );
    expected.panels.get_mut(&panel).unwrap().worktree = Some(second);
    assert_eq!(document, expected);
}

#[tokio::test]
async fn each_arrangement_plan_commits_one_runtime_revision_and_undo_restores_its_members() {
    let mut workspace = Workspace::start().await;
    let canvas = scene();
    let origin = CanvasViewport::new(Point { x: 23.0, y: -16.0 }, 1.0, 1000.0, 800.0).unwrap();
    let original = tracked(&workspace.owner).document.clone();
    let selected = BTreeSet::from([
        NodeId::new("z-first").unwrap(),
        NodeId::new("m-second").unwrap(),
    ]);
    for action in [
        CanvasArrangement::AutoLayout,
        CanvasArrangement::StackColumn,
        CanvasArrangement::TidyGrid,
    ] {
        let entire_canvas = action == CanvasArrangement::AutoLayout;
        let current = &tracked(&workspace.owner).document;
        let nodes = &current.canvases[&canvas];
        let plan = origin
            .arrange_nodes(
                current,
                nodes,
                action,
                (!entire_canvas).then_some(&selected),
            )
            .unwrap();
        assert_eq!(plan.len(), if entire_canvas { 3 } else { 2 });
        let mut changes = plan
            .into_iter()
            .map(|plan| {
                let from = &nodes.nodes[&plan.node];
                CanvasRectChange {
                    node: plan.node,
                    expected: from.rect,
                    replacement: plan.rect,
                    minimum: node_minimum(&current.panels, &from.dock),
                }
            })
            .collect::<Vec<_>>();
        changes.sort_by(|a, b| a.node.cmp(&b.node));
        assert!(nodes.arrangement_is_current(&current.panels, entire_canvas, &changes));
        assert!(
            changes
                .iter()
                .any(|change| change.expected != change.replacement)
        );
        let before = tracked(&workspace.owner).sequence;
        workspace
            .submit(vec![Operation::CompareCanvasArrangement {
                canvas: canvas.clone(),
                entire_canvas,
                changes: changes.clone(),
            }])
            .await;
        let after = tracked(&workspace.viewer);
        for change in changes {
            assert_eq!(
                after.document.canvases[&canvas].nodes[&change.node].rect,
                change.replacement
            );
        }
        if !entire_canvas {
            let untouched = NodeId::new("a-third").unwrap();
            assert_eq!(
                after.document.canvases[&canvas].nodes[&untouched],
                original.canvases[&canvas].nodes[&untouched]
            );
        }
        workspace.undo().await;
        assert_eq!(tracked(&workspace.viewer).sequence, before + 2);
        assert_eq!(tracked(&workspace.viewer).document, original);
        println!("{action:?} committed one guarded edit and one inverse on both clients");
    }
    workspace.finish().await;
}

#[tokio::test]
async fn a_numbered_free_placement_moves_the_existing_panel_once_and_preserves_neighbors() {
    let mut workspace = Workspace::start().await;
    let canvas = scene();
    let dock_panel = PanelId::new("move-me").unwrap();
    let before = tracked(&workspace.owner).clone();
    assert!(matches!(
        before.document.placements().unwrap()[&dock_panel],
        Placement::Window { .. }
    ));
    let occupied = before.document.canvases[&canvas]
        .nodes
        .values()
        .map(|node| node.rect)
        .collect::<Vec<_>>();
    let PlacementPlan::Pick(candidates) = plan_placement(
        &occupied,
        PanelSize {
            width: 400.0,
            height: 300.0,
        },
        PlacementContext {
            view: Some(Rect {
                x: 0.0,
                y: 0.0,
                width: 1000.0,
                height: 800.0,
            }),
            ..Default::default()
        },
        true,
    ) else {
        panic!("a populated Canvas should offer numbered candidates");
    };
    let [first, ..] = candidates.as_slice() else {
        panic!("no numbered candidate was available")
    };
    let intersects = |a: Rect, b: Rect| {
        a.x < b.x + b.width && b.x < a.x + a.width && a.y < b.y + b.height && b.y < a.y + a.height
    };
    assert!(occupied.iter().all(|other| !intersects(*first, *other)));
    assert_eq!(tracked(&workspace.viewer).sequence, before.sequence);
    let node = NodeId::new("picked-free-node").unwrap();
    let stack = DockId::new("picked-free-stack").unwrap();
    workspace
        .submit(vec![Operation::MovePanel {
            id: dock_panel.clone(),
            target: PlacementTarget::CanvasNode {
                canvas: canvas.clone(),
                node: node.clone(),
                stack: stack.clone(),
                rect: *first,
            },
        }])
        .await;
    let observed = tracked(&workspace.viewer);
    assert_eq!(observed.sequence, before.sequence + 1);
    let document = &observed.document;
    assert_eq!(
        document.panels[&dock_panel],
        before.document.panels[&dock_panel]
    );
    assert_eq!(document.canvases[&canvas].nodes[&node].rect, *first);
    assert_eq!(
        document.placements().unwrap()[&dock_panel],
        Placement::Canvas {
            canvas: canvas.clone(),
            node: node.clone(),
            stack,
            index: 0
        }
    );
    for (old_id, old_node) in &before.document.canvases[&canvas].nodes {
        assert_eq!(&document.canvases[&canvas].nodes[old_id], old_node);
    }
    assert_eq!(document.canvases[&canvas].nodes.len(), occupied.len() + 1);
    workspace.undo().await;
    assert_eq!(tracked(&workspace.viewer).document, before.document);
    println!(
        "production candidate 1 moved the exact existing dock panel in one guarded revision without overlap; undo restored the dock placement"
    );
    workspace.finish().await;
}

#[tokio::test]
async fn removing_the_only_panel_retires_its_canvas_node_on_both_clients() {
    let mut workspace = Workspace::start().await;
    let before = tracked(&workspace.viewer).clone();
    let scene = scene();
    let panel = PanelId::new("m-second").unwrap();
    let node = NodeId::new("m-second").unwrap();
    assert!(matches!(
        &before.document.placements().unwrap()[&panel],
        Placement::Canvas { node: placed, .. } if placed == &node
    ));
    let viewport = CanvasViewport::new(Point { x: 0.0, y: 0.0 }, 1.0, 1000.0, 800.0).unwrap();
    assert!(
        viewport
            .visible_nodes(&before.document.canvases[&scene])
            .any(|(id, _)| id == &node)
    );

    workspace
        .submit(vec![Operation::RemovePanel { id: panel.clone() }])
        .await;

    let after = tracked(&workspace.viewer);
    assert_eq!(after.sequence, before.sequence + 1);
    assert!(!after.document.panels.contains_key(&panel));
    assert!(!after.document.placements().unwrap().contains_key(&panel));
    let visible = viewport
        .visible_nodes(&after.document.canvases[&scene])
        .collect::<Vec<_>>();
    assert_eq!(visible.len(), 2);
    for (id, survivor) in visible {
        assert_ne!(id, &node);
        assert_eq!(survivor, &before.document.canvases[&scene].nodes[id]);
    }
    workspace.finish().await;
}

#[tokio::test]
async fn canvas_arrows_find_the_neighbor_and_return_from_the_new_selection() {
    let workspace = Workspace::start().await;
    let snapshot = tracked(&workspace.viewer);
    let canvas = &snapshot.document.canvases[&scene()];
    let first = NodeId::new("z-first").unwrap();
    let second = NodeId::new("m-second").unwrap();
    let third = NodeId::new("a-third").unwrap();
    let viewport = CanvasViewport::new(Point { x: 23.0, y: -16.0 }, 1.4, 500.0, 800.0).unwrap();
    assert!(viewport.visible_nodes(canvas).all(|(id, _)| id != &second));

    let right = viewport.node_in_direction(canvas, Some(&first), None, CanvasDirection::Right);
    assert_eq!(right, Some(&second));
    assert_eq!(
        viewport.node_in_direction(canvas, right, Some(&third), CanvasDirection::Left),
        Some(&first)
    );
    workspace.finish().await;
}
