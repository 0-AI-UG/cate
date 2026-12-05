use super::{
    CanvasViewport, Dock, DockId, NodeId, PanelId, Rect, node_scene_rect, window_stack_frames,
};
use cate_model::{Axis, Point, canvas::dock_frames};

#[test]
#[ignore = "gap: workspace-document-detached-canvas-dock-target"]
fn canvas_dock_destination_follows_an_owner_tab_into_a_detached_window() {
    use super::canvas_host_stack;
    use cate_model::{
        Batch, CanvasId, Document, Operation, Panel, PanelKind, PlacementTarget, WindowId,
    };

    let mut document = Document::default();
    let canvas = CanvasId::new("canvas").unwrap();
    let owner = PanelId::new("owner").unwrap();
    let main = DockId::new("main-tabs").unwrap();
    let detached = DockId::new("detached-tabs").unwrap();
    let panel = |kind, canvas| Panel {
        title: String::new(),
        kind,
        canvas,
        worktree: None,
        fields: Default::default(),
    };
    document
        .apply_batch(
            &Batch {
                operations: vec![
                    Operation::CreatePanel {
                        id: PanelId::new("main-tab").unwrap(),
                        panel: panel(PanelKind::Surface, None),
                        target: PlacementTarget::Window {
                            window: WindowId::main(),
                            stack: main.clone(),
                        },
                    },
                    Operation::CreatePanel {
                        id: owner.clone(),
                        panel: panel(PanelKind::Canvas, Some(canvas.clone())),
                        target: PlacementTarget::Tab {
                            stack: main.clone(),
                            index: 1,
                        },
                    },
                    Operation::CreatePanel {
                        id: PanelId::new("detached-tab").unwrap(),
                        panel: panel(PanelKind::Surface, None),
                        target: PlacementTarget::Window {
                            window: WindowId::new("detached").unwrap(),
                            stack: detached.clone(),
                        },
                    },
                    Operation::CreatePanel {
                        id: PanelId::new("canvas-child").unwrap(),
                        panel: panel(PanelKind::Review, None),
                        target: PlacementTarget::CanvasNode {
                            canvas: canvas.clone(),
                            node: NodeId::new("node").unwrap(),
                            stack: DockId::new("node-tabs").unwrap(),
                            rect: Rect {
                                x: 0.0,
                                y: 0.0,
                                width: 400.0,
                                height: 300.0,
                            },
                        },
                    },
                ],
                discard: Default::default(),
            },
            |_| Ok(()),
        )
        .unwrap();
    assert_eq!(canvas_host_stack(&document, Some(&canvas)), Some((main, 1)));

    document
        .apply_batch(
            &Batch {
                operations: vec![Operation::MovePanel {
                    id: owner,
                    target: PlacementTarget::Tab {
                        stack: detached.clone(),
                        index: 1,
                    },
                }],
                discard: Default::default(),
            },
            |_| Ok(()),
        )
        .unwrap();
    assert_eq!(
        canvas_host_stack(&document, Some(&canvas)),
        Some((detached, 1))
    );
}

#[test]
fn all_seven_canvas_tabs_remain_in_the_dock_but_only_the_selected_tab_is_projected() {
    use super::super::node_dock::active_panels;
    use std::collections::BTreeMap;

    let stack = DockId::new("canvas-tabs").unwrap();
    let tabs: Vec<_> = (0..7)
        .map(|index| PanelId::new(format!("canvas-tab-{index}")).unwrap())
        .collect();
    let dock = Dock::Stack {
        id: stack.clone(),
        panels: tabs.clone(),
    };
    let frames = window_stack_frames(
        &dock,
        Rect {
            x: 0.0,
            y: 0.0,
            width: 1200.0,
            height: 800.0,
        },
        None,
        None,
    );
    assert_eq!(frames.stacks.len(), 1);
    assert_eq!(frames.stacks[0].panels, tabs);
    for selected in [&tabs[6], &tabs[5], &tabs[6]] {
        let selection = BTreeMap::from([(stack.clone(), selected.clone())]);
        let mut shown = vec![];
        active_panels(&selection, &dock, &mut shown);
        assert_eq!(shown, [selected]);
    }
}

fn split_dock() -> Dock {
    Dock::Split {
        id: DockId::new("split").unwrap(),
        axis: Axis::Horizontal,
        ratios: vec![0.5, 0.5],
        children: vec![
            Dock::Stack {
                id: DockId::new("left").unwrap(),
                panels: vec![PanelId::new("terminal-a").unwrap()],
            },
            Dock::Stack {
                id: DockId::new("right").unwrap(),
                panels: vec![PanelId::new("terminal-b").unwrap()],
            },
        ],
    }
}

#[test]
fn maximizing_a_split_canvas_node_keeps_both_leaves_and_restores_its_original_frame() {
    let active = NodeId::new("active").unwrap();
    let other = NodeId::new("other").unwrap();
    let panel_a = PanelId::new("terminal-a").unwrap();
    let panel_b = PanelId::new("terminal-b").unwrap();
    let dock = split_dock();
    let original = dock.clone();
    let width = 1400.0;
    let height = 850.0;
    let viewport = CanvasViewport::new(Point { x: 0.0, y: 0.0 }, 0.65, width, height).unwrap();
    let bounds = Rect {
        x: 1000.0,
        y: 100.0,
        width: 640.0,
        height: 400.0,
    };
    let other_bounds = Rect { x: 300.0, ..bounds };
    let initial = node_scene_rect(None, &active, viewport, bounds, width, height).unwrap();
    let other_initial =
        node_scene_rect(None, &other, viewport, other_bounds, width, height).unwrap();
    assert!(initial.width < width);

    let max = node_scene_rect(Some(&active), &active, viewport, bounds, width, height).unwrap();
    assert_eq!(
        max,
        Rect {
            x: 0.0,
            y: 0.0,
            width,
            height
        }
    );
    assert!(
        node_scene_rect(Some(&active), &other, viewport, other_bounds, width, height).is_none()
    );
    let maximized_leaves = dock_frames(&dock, max).stacks;
    assert_eq!(maximized_leaves.len(), 2);
    assert_eq!(maximized_leaves[0].panels, [panel_a]);
    assert_eq!(maximized_leaves[1].panels, [panel_b]);
    assert_eq!(dock, original);

    let restored = node_scene_rect(None, &active, viewport, bounds, width, height).unwrap();
    assert_eq!(restored, initial);
    assert_eq!(
        node_scene_rect(None, &other, viewport, other_bounds, width, height),
        Some(other_initial)
    );
    assert_eq!(dock_frames(&dock, restored).stacks.len(), 2);
}

#[test]
fn main_dock_maximize_and_restore_only_change_the_requesting_clients_frames() {
    let dock = split_dock();
    let original = dock.clone();
    let bounds = Rect {
        x: 0.0,
        y: 0.0,
        width: 1040.0,
        height: 700.0,
    };
    let left = DockId::new("left").unwrap();
    let split = window_stack_frames(&dock, bounds, None, None);
    assert_eq!(split.stacks.len(), 2);
    assert_eq!(split.handles.len(), 1);

    let maximized = window_stack_frames(&dock, bounds, None, Some(&left));
    assert_eq!(maximized.stacks.len(), 1);
    assert_eq!(maximized.stacks[0].stack, &left);
    assert_eq!(maximized.stacks[0].rect, bounds);
    assert!(maximized.handles.is_empty());
    assert_eq!(dock, original);

    let other_client = window_stack_frames(&dock, bounds, None, None);
    let restored = window_stack_frames(&dock, bounds, None, None);
    assert_eq!(other_client.stacks, split.stacks);
    assert_eq!(restored.stacks, split.stacks);
    assert_eq!(restored.handles, split.handles);
}

#[test]
fn one_hundred_editors_and_a_terminal_keep_exact_visible_docks_through_120_zoom_steps() {
    use cate_model::{Canvas, CanvasNode, EDITOR_DEFINITION, TERMINAL_DEFINITION};
    use std::collections::{BTreeMap, BTreeSet};

    let terminal = NodeId::new("canvas-terminal").unwrap();
    let mut canvas = Canvas::default();
    for index in 0..=100 {
        let (id, size, x, y) = if index == 0 {
            (
                terminal.clone(),
                TERMINAL_DEFINITION.default_size,
                40.0,
                40.0,
            )
        } else {
            let slot = index - 1;
            (
                NodeId::new(format!("canvas-editor-{slot}")).unwrap(),
                EDITOR_DEFINITION.default_size,
                800.0 + f64::from(slot % 10) * 720.0,
                40.0 + f64::from(slot / 10) * 540.0,
            )
        };
        canvas.nodes.insert(
            id,
            CanvasNode {
                creation: 0,
                rect: Rect {
                    x,
                    y,
                    width: size.width,
                    height: size.height,
                },
                dock: Dock::Stack {
                    id: DockId::new(format!("canvas-stack-{index}")).unwrap(),
                    panels: vec![PanelId::new(format!("canvas-panel-{index}")).unwrap()],
                },
            },
        );
    }

    let original = canvas.clone();
    let width = 1100.0;
    let height = 720.0;
    let mut counts = BTreeSet::new();
    for step in 0..120 {
        let zoom = 0.55 + 0.25 * (f64::from(step) / 9.0).sin();
        let viewport = CanvasViewport::new(Point { x: 0.0, y: 0.0 }, zoom, width, height).unwrap();
        let projected: BTreeMap<_, _> = viewport
            .projected_node_rects(&canvas, |_| None)
            .map(|(id, node, rect)| {
                let frame = node_scene_rect(None, id, viewport, rect, width, height)
                    .expect("an on-screen node must retain a frame");
                let dock = window_stack_frames(&node.dock, frame, None, None);
                assert_eq!(dock.stacks.len(), 1);
                (id, (frame, dock.stacks[0].panels[0].clone()))
            })
            .collect();
        let expected: BTreeSet<_> = original
            .nodes
            .iter()
            .filter(|(_, node)| node.rect.x * zoom < width && node.rect.y * zoom < height)
            .map(|(id, _)| id)
            .collect();
        assert_eq!(projected.keys().copied().collect::<BTreeSet<_>>(), expected);
        assert!(projected.contains_key(&terminal));
        assert!(projected.len() - 1 <= 25, "too many visible Editor docks");
        counts.insert(projected.len());
        for (id, (frame, panel)) in projected {
            let CanvasNode { rect, dock, .. } = &original.nodes[id];
            let Dock::Stack { panels, .. } = dock else {
                panic!("fixture dock is a single stack");
            };
            assert_eq!(panel, panels[0]);
            assert!((frame.x - rect.x * zoom).abs() < 0.000001);
            assert!((frame.y - rect.y * zoom).abs() < 0.000001);
            assert!(frame.width > 0.0 && frame.height > 0.0);
        }
    }

    assert!(
        counts.len() > 5,
        "the zoom must visibly cull and restore nodes"
    );
    assert_eq!(canvas, original);
    println!(
        "120 zoom steps retained the terminal and produced these projected dock counts: {counts:?}"
    );
}

#[test]
fn a_removed_maximized_stack_projects_the_surviving_dock_instead_of_an_empty_window() {
    use cate_model::{Batch, Document, Operation, Panel, PanelKind, Window, WindowId};

    let left = DockId::new("left").unwrap();
    let right = DockId::new("right").unwrap();
    let removed = PanelId::new("terminal-a").unwrap();
    let retained = PanelId::new("terminal-b").unwrap();
    let main = WindowId::main();
    let panel = |title: &str| Panel {
        title: title.into(),
        kind: PanelKind::Surface,
        fields: Default::default(),
        canvas: None,
        worktree: None,
    };
    let mut document = Document {
        panels: [
            (removed.clone(), panel("Left")),
            (retained.clone(), panel("Right")),
        ]
        .into(),
        windows: [(
            main.clone(),
            Window {
                dock: Some(split_dock()),
            },
        )]
        .into(),
        ..Document::default()
    };
    let full = Rect {
        x: 0.0,
        y: 0.0,
        width: 1040.0,
        height: 700.0,
    };
    let frames = window_stack_frames(
        document.windows[&main].dock.as_ref().unwrap(),
        full,
        None,
        Some(&left),
    );
    assert_eq!(frames.stacks.len(), 1);
    assert_eq!(frames.stacks[0].panels, [removed.clone()]);

    document
        .apply_batch(
            &Batch {
                operations: vec![Operation::RemovePanel { id: removed }],
                discard: Default::default(),
            },
            |_| Ok(()),
        )
        .unwrap();
    let surviving = document.windows[&main].dock.as_ref().unwrap();
    let stale_maximize = window_stack_frames(surviving, full, None, Some(&left));
    let regular = window_stack_frames(surviving, full, None, None);
    assert_eq!(stale_maximize.stacks, regular.stacks);
    assert_eq!(stale_maximize.handles, regular.handles);
    assert_eq!(stale_maximize.stacks.len(), 1);
    assert_eq!(stale_maximize.stacks[0].stack, &right);
    assert_eq!(stale_maximize.stacks[0].panels, [retained]);
    assert_eq!(stale_maximize.stacks[0].rect, full);
    assert!(stale_maximize.handles.is_empty());
}

#[test]
fn the_canvas_projection_keeps_common_nodes_through_a_same_size_visibility_swap() {
    use cate_model::{Canvas, CanvasNode};

    let canvas = Canvas {
        nodes: [
            ("a", 260.0, 100.0),
            ("b", 40.0, 100.0),
            ("c", 120.0, 100.0),
            ("d", 320.0, 100.0),
            ("e", 350.0, 10.0),
            ("f", 550.0, 100.0),
            ("g", 600.0, 100.0),
            ("h", 650.0, 100.0),
        ]
        .into_iter()
        .map(|(name, x, y)| {
            (
                NodeId::new(name).unwrap(),
                CanvasNode {
                    creation: 0,
                    rect: Rect {
                        x,
                        y,
                        width: 40.0,
                        height: 40.0,
                    },
                    dock: Dock::Stack {
                        id: DockId::new(name).unwrap(),
                        panels: vec![PanelId::new(name).unwrap()],
                    },
                },
            )
        })
        .collect(),
    };
    let frame_ids = |viewport: CanvasViewport, width| {
        viewport
            .projected_node_rects(&canvas, |_| None)
            .filter_map(|(id, _, rect)| {
                node_scene_rect(None, id, viewport, rect, width, 200.0).map(|_| id.as_str())
            })
            .collect::<Vec<_>>()
    };
    let origin = Point { x: 0.0, y: 0.0 };
    let initial = CanvasViewport::new(origin, 1.0, 300.0, 200.0).unwrap();
    let expanded = CanvasViewport::new(origin, 1.0, 500.0, 200.0).unwrap();
    let panned = expanded
        .pan_by(Point {
            x: -250.0,
            y: -70.0,
        })
        .unwrap();
    assert_eq!(frame_ids(initial, 300.0), ["a", "b", "c"]);
    assert_eq!(frame_ids(expanded, 500.0), ["a", "b", "c", "d", "e"]);
    assert_eq!(frame_ids(panned, 500.0), ["a", "d", "f", "g", "h"]);
}

#[test]
fn the_main_dock_defaults_to_the_first_tab_and_projects_an_independent_client_selection() {
    use super::super::node_dock::active_panels;
    use std::collections::BTreeMap;

    let [first, second, right] = ["p1", "p2", "p3"].map(|id| PanelId::new(id).unwrap());
    let left_stack = DockId::new("s1").unwrap();
    let right_stack = DockId::new("s2").unwrap();
    let dock = Dock::Split {
        id: DockId::new("sp").unwrap(),
        axis: Axis::Horizontal,
        ratios: vec![0.5, 0.5],
        children: vec![
            Dock::Stack {
                id: left_stack.clone(),
                panels: vec![first.clone(), second.clone()],
            },
            Dock::Stack {
                id: right_stack.clone(),
                panels: vec![right.clone()],
            },
        ],
    };
    let viewport = Rect {
        x: 0.0,
        y: 0.0,
        width: 1200.0,
        height: 800.0,
    };
    let frames = window_stack_frames(&dock, viewport, None, None);
    assert_eq!(frames.stacks.len(), 2);
    assert_eq!(frames.stacks[0].stack, &left_stack);
    assert_eq!(frames.stacks[0].panels, [first.clone(), second.clone()]);
    assert_eq!(frames.stacks[1].stack, &right_stack);
    assert_eq!(frames.stacks[1].panels, [right.clone()]);

    let original = BTreeMap::new();
    let selecting = BTreeMap::from([(left_stack.clone(), second.clone())]);
    for (client, expected) in [
        (&original, [&first, &right]),
        (&selecting, [&second, &right]),
        (&original, [&first, &right]),
    ] {
        let mut visible = Vec::new();
        active_panels(client, &dock, &mut visible);
        assert_eq!(visible, expected);
    }
    let frames = window_stack_frames(&dock, viewport, None, None);
    assert_eq!(frames.stacks[0].panels, [first, second]);
    assert_eq!(frames.stacks[1].panels, [right]);
}
