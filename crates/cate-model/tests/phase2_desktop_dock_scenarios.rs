use cate_model::{
    Axis, Batch, CanvasId, Dock, DockId, Document, NodeId, Operation, Panel, PanelId, PanelKind,
    Placement, PlacementTarget, Point, Rect, Side, WindowId,
    canvas::{
        DropSource, DropStack, can_split_stack, dock_frames, drop_placement, resolve_dock_drop,
    },
};

#[path = "phase2_desktop_dock_scenarios/phase2_desktop_drag_detach.rs"]
mod phase2_desktop_drag_detach;

fn dock(id: &str) -> DockId {
    DockId::new(id).unwrap()
}

fn panel(id: &str) -> PanelId {
    PanelId::new(id).unwrap()
}

fn node(id: &str) -> NodeId {
    NodeId::new(id).unwrap()
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

fn apply(document: &mut Document, operation: Operation) {
    document
        .apply_batch(
            &Batch {
                operations: vec![operation],
                discard: Default::default(),
            },
            |_| Ok(()),
        )
        .unwrap();
}

fn create(document: &mut Document, id: &str, kind: PanelKind, target: PlacementTarget) {
    apply(
        document,
        Operation::CreatePanel {
            id: panel(id),
            panel: Panel {
                kind,
                title: id.into(),
                canvas: (kind == PanelKind::Canvas).then(|| CanvasId::new(id).unwrap()),
                worktree: None,
                fields: Default::default(),
            },
            target,
        },
    );
}

fn canvas() -> CanvasId {
    CanvasId::new("canvas").unwrap()
}

fn place_on_canvas(id: &str, x: f64, width: f64, height: f64) -> PlacementTarget {
    PlacementTarget::CanvasNode {
        canvas: canvas(),
        node: node(id),
        stack: dock(id),
        rect: rect(x, 100.0, width, height),
    }
}

fn main_window() -> PlacementTarget {
    PlacementTarget::window(WindowId::main())
}

fn stack(id: &str, panels: &[&str]) -> Dock {
    Dock::Stack {
        id: dock(id),
        panels: panels.iter().map(|id| panel(id)).collect(),
    }
}

/// A window's panels, as this client arranges them.
fn window_of(panels: &[&str]) -> Document {
    let mut document = Document::default();
    for id in panels {
        create(&mut document, id, PanelKind::Surface, main_window());
    }
    document
}

fn split_right(at: &str, new: &str, split: &str) -> PlacementTarget {
    PlacementTarget::Split {
        stack: dock(at),
        new_stack: dock(new),
        split: dock(split),
        axis: Axis::Horizontal,
        ratio: 0.5,
        before: false,
    }
}

fn assert_equal_thirds(layout: &Dock, viewport: Rect, expected: &[&str]) {
    let frames = dock_frames(layout, viewport).stacks;
    assert_eq!(frames.len(), 3);
    for (frame, id) in frames.iter().zip(expected) {
        assert_eq!(frame.panels, [panel(id)]);
        assert!(frame.rect.width >= 319.0 && frame.rect.height > 100.0);
        assert!(frame.rect.x >= viewport.x);
        assert!(frame.rect.x + frame.rect.width <= viewport.x + viewport.width + 0.001);
        assert!((frame.rect.width - frames[0].rect.width).abs() <= 1.0);
    }
    assert!(
        frames
            .windows(2)
            .all(|pair| pair[0].rect.x + pair[0].rect.width <= pair[1].rect.x)
    );
}

fn resolved_drop(
    document: &Document,
    window: Option<&Dock>,
    source: DropSource<'_>,
    release: Point,
) -> Option<PlacementTarget> {
    let canvas = canvas();
    let mut frames = Vec::new();
    if let Some(layout) = window {
        frames.extend(
            dock_frames(layout, rect(0.0, 0.0, 1040.0, 700.0))
                .stacks
                .into_iter()
                .map(|frame| (None, frame)),
        );
    } else {
        for (id, model) in &document.canvases[&canvas].nodes {
            frames.extend(
                dock_frames(&model.dock, model.rect)
                    .stacks
                    .into_iter()
                    .map(|frame| (Some(id), frame)),
            );
        }
    }
    let stacks = frames
        .iter()
        .map(|(node, frame)| DropStack {
            node: *node,
            stack: frame.stack,
            panels: frame.panels,
            rect: frame.rect,
        })
        .collect::<Vec<_>>();
    let (index, target) = resolve_dock_drop(&stacks, release, source)?;
    drop_placement(
        source.panel,
        stacks[index].panels,
        &target,
        dock("drop-stack"),
        dock("drop-split"),
    )
}

#[test]
fn split_right_rebalances_the_original_window_into_visible_thirds() {
    let document = window_of(&["a", "b", "c"]);
    let viewport = rect(0.0, 0.0, 1040.0, 700.0);
    let layout = stack("left", &["a"])
        .placed(&panel("b"), &split_right("left", "right", "row"))
        .unwrap();
    let before = dock_frames(&layout, viewport);
    assert_eq!(before.stacks.len(), 2);
    assert!(before.stacks[1].rect.width < 645.0);
    assert!(can_split_stack(
        &document.panels,
        &layout,
        &dock("right"),
        Axis::Horizontal,
        viewport.width,
        viewport.height
    ));
    let layout = layout
        .placed(&panel("c"), &split_right("right", "third", "subsplit"))
        .unwrap();
    assert_equal_thirds(&layout, viewport, &["a", "b", "c"]);
}

#[test]
fn a_left_edge_tab_drop_inserts_the_third_pane_without_growing_the_window() {
    let document = window_of(&["a", "b", "c"]);
    let viewport = rect(0.0, 0.0, 1040.0, 700.0);
    let layout = stack("left", &["a", "c"])
        .placed(&panel("b"), &split_right("left", "right", "row"))
        .unwrap();
    let target = dock_frames(&layout, viewport).stacks[1].rect;
    let placement = resolved_drop(
        &document,
        Some(&layout),
        DropSource {
            panel: &panel("c"),
            stack: &dock("left"),
            node: None,
            whole_node: false,
            canvas_panel: false,
        },
        Point {
            x: target.x + 12.0,
            y: target.y + target.height / 2.0,
        },
    )
    .unwrap();
    let layout = layout.placed(&panel("c"), &placement).unwrap();
    assert_equal_thirds(&layout, viewport, &["a", "c", "b"]);
}

fn terminals_on_canvas() -> Document {
    let mut document = Document::default();
    create(&mut document, "canvas", PanelKind::Canvas, main_window());
    create(
        &mut document,
        "a",
        PanelKind::Terminal,
        place_on_canvas("source", 300.0, 640.0, 400.0),
    );
    create(
        &mut document,
        "b",
        PanelKind::Terminal,
        place_on_canvas("target", 1000.0, 640.0, 400.0),
    );
    document
}

fn terminal_drop(document: &Document, release: Point) -> Option<PlacementTarget> {
    resolved_drop(
        document,
        None,
        DropSource {
            panel: &panel("a"),
            stack: &dock("source"),
            node: Some(&node("source")),
            whole_node: true,
            canvas_panel: false,
        },
        release,
    )
}

#[test]
fn a_canvas_tab_is_rejected_by_a_terminal_mini_dock_without_changing_either_host() {
    let mut document = terminals_on_canvas();
    create(
        &mut document,
        "second-canvas",
        PanelKind::Canvas,
        main_window(),
    );
    let other_canvas = panel("second-canvas");
    let release = Point {
        x: 1320.0,
        y: 110.0,
    };
    assert!(matches!(
        terminal_drop(&document, release),
        Some(PlacementTarget::Tab { stack, .. }) if stack == dock("target")
    ));
    assert_eq!(
        resolved_drop(
            &document,
            None,
            DropSource {
                panel: &other_canvas,
                stack: &dock("canvas-tab"),
                node: None,
                whole_node: false,
                canvas_panel: true,
            },
            release,
        ),
        None
    );
    let original = document.clone();
    let illegal_move = Batch {
        operations: vec![Operation::MovePanel {
            id: other_canvas,
            target: PlacementTarget::Tab {
                stack: dock("target"),
                index: 1,
            },
        }],
        discard: Default::default(),
    };
    assert!(document.apply_batch(&illegal_move, |_| Ok(())).is_err());
    assert_eq!(document, original);
}

#[test]
fn a_whole_terminal_node_dropped_onto_the_tab_bar_joins_the_target_stack() {
    let mut document = terminals_on_canvas();
    let target = terminal_drop(
        &document,
        Point {
            x: 1320.0,
            y: 110.0,
        },
    )
    .unwrap();
    apply(
        &mut document,
        Operation::MovePanel {
            id: panel("a"),
            target,
        },
    );
    let nodes = &document.canvases[&canvas()].nodes;
    assert!(!nodes.contains_key(&node("source")));
    assert_eq!(
        nodes[&node("target")].dock,
        Dock::Stack {
            id: dock("target"),
            panels: vec![panel("b"), panel("a")]
        }
    );
}

fn assert_terminal_edge_split(release: Point, expected: Axis) {
    let mut document = terminals_on_canvas();
    let target = terminal_drop(&document, release).unwrap();
    apply(
        &mut document,
        Operation::MovePanel {
            id: panel("a"),
            target,
        },
    );
    let nodes = &document.canvases[&canvas()].nodes;
    assert!(!nodes.contains_key(&node("source")));
    let target = &nodes[&node("target")];
    let Dock::Split { axis, children, .. } = &target.dock else {
        panic!("drop must split the target node");
    };
    assert_eq!(*axis, expected);
    assert_eq!(children.len(), 2);
    let frames = dock_frames(&target.dock, target.rect).stacks;
    assert_eq!(frames[0].panels, [panel("a")]);
    assert_eq!(frames[1].panels, [panel("b")]);
}

#[test]
fn a_terminal_node_dropped_at_the_left_edge_creates_horizontal_leaves() {
    assert_terminal_edge_split(
        Point {
            x: 1012.0,
            y: 300.0,
        },
        Axis::Horizontal,
    );
}

#[test]
fn a_terminal_node_dropped_below_the_top_tab_band_creates_vertical_leaves() {
    use cate_model::canvas::resolve_drop_edge;
    let doc = terminals_on_canvas();
    let release = Point {
        x: 1320.0,
        y: 144.0,
    };
    let target = doc.canvases[&canvas()].nodes[&node("target")].rect;
    assert_eq!(
        resolve_drop_edge(release, target),
        Some(cate_model::canvas::DropEdge::Side(Side::Top))
    );
    assert_terminal_edge_split(release, Axis::Vertical);
}

#[test]
fn a_drop_in_the_middle_of_a_terminal_body_preserves_both_dock_placements() {
    let mut document = terminals_on_canvas();
    let original = document.placements().unwrap();
    let release = Point {
        x: 1320.0,
        y: 300.0,
    };
    assert!(terminal_drop(&document, release).is_none());
    apply(
        &mut document,
        Operation::SetNodeRect {
            canvas: canvas(),
            node: node("source"),
            rect: rect(1000.0, 100.0, 640.0, 400.0),
        },
    );
    assert_eq!(document.placements().unwrap(), original);
    let nodes = &document.canvases[&canvas()].nodes;
    assert_ne!(nodes[&node("source")].rect.x, 300.0);
    assert_eq!(nodes.len(), 2);
}

#[test]
fn the_same_panel_moves_from_the_window_dock_to_canvas_and_back() {
    let mut document = Document::default();
    create(&mut document, "canvas", PanelKind::Canvas, main_window());
    create(&mut document, "surface", PanelKind::Surface, main_window());
    let id = panel("surface");
    let record = document.panels[&id].clone();
    apply(
        &mut document,
        Operation::MovePanel {
            id: id.clone(),
            target: place_on_canvas("new-node", 640.0, 500.0, 400.0),
        },
    );
    assert!(
        matches!(&document.placements().unwrap()[&id], Placement::Canvas { canvas: c, node: n, .. }
        if *c == canvas() && *n == node("new-node"))
    );
    let layout = stack("canvas-tab", &["canvas"]);
    let target = resolved_drop(
        &document,
        Some(&layout),
        DropSource {
            panel: &id,
            stack: &dock("new-node"),
            node: Some(&node("new-node")),
            whole_node: true,
            canvas_panel: false,
        },
        Point { x: 50.0, y: 12.0 },
    )
    .unwrap();
    assert_eq!(
        layout.placed(&id, &target).unwrap(),
        stack("canvas-tab", &["canvas", "surface"])
    );
    apply(
        &mut document,
        Operation::MovePanel {
            id: id.clone(),
            target: main_window(),
        },
    );
    assert_eq!(
        document.placements().unwrap()[&id],
        Placement::Window {
            window: WindowId::main(),
            index: 1
        }
    );
    assert!(document.canvases[&canvas()].nodes.is_empty());
    assert_eq!(document.panels[&id], record);
}
