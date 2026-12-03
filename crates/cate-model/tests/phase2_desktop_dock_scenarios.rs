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

fn just_main(id: &str) -> PlacementTarget {
    PlacementTarget::Window {
        window: WindowId::main(),
        stack: dock(id),
    }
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

fn main_dock(document: &Document) -> &Dock {
    document.windows[&WindowId::main()].dock.as_ref().unwrap()
}

fn assert_equal_thirds(document: &Document, viewport: Rect, expected: &[&str]) {
    let frames = dock_frames(main_dock(document), viewport).stacks;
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
    canvased: bool,
    source: DropSource<'_>,
    release: Point,
) -> Option<PlacementTarget> {
    let canvas = canvas();
    let mut frames = Vec::new();
    if canvased {
        for (id, model) in &document.canvases[&canvas].nodes {
            frames.extend(
                dock_frames(&model.dock, model.rect)
                    .stacks
                    .into_iter()
                    .map(|frame| (Some(id), frame)),
            );
        }
    } else {
        frames.extend(
            dock_frames(main_dock(document), rect(0.0, 0.0, 1040.0, 700.0))
                .stacks
                .into_iter()
                .map(|frame| (None, frame)),
        );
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
    let mut document = Document::default();
    let viewport = rect(0.0, 0.0, 1040.0, 700.0);
    create(&mut document, "a", PanelKind::Surface, just_main("left"));
    create(
        &mut document,
        "b",
        PanelKind::Surface,
        split_right("left", "right", "row"),
    );
    let before = dock_frames(main_dock(&document), viewport);
    assert_eq!(before.stacks.len(), 2);
    assert!(before.stacks[1].rect.width < 645.0);
    assert!(can_split_stack(
        &document.panels,
        main_dock(&document),
        &dock("right"),
        Axis::Horizontal,
        viewport.width,
        viewport.height
    ));
    create(
        &mut document,
        "c",
        PanelKind::Surface,
        split_right("right", "third", "subsplit"),
    );
    assert_equal_thirds(&document, viewport, &["a", "b", "c"]);
}

#[test]
fn a_left_edge_tab_drop_inserts_the_third_pane_without_growing_the_window() {
    let mut document = Document::default();
    let viewport = rect(0.0, 0.0, 1040.0, 700.0);
    create(&mut document, "a", PanelKind::Surface, just_main("left"));
    create(
        &mut document,
        "b",
        PanelKind::Surface,
        split_right("left", "right", "row"),
    );
    create(
        &mut document,
        "c",
        PanelKind::Surface,
        PlacementTarget::Tab {
            stack: dock("left"),
            index: 1,
        },
    );
    let target = dock_frames(main_dock(&document), viewport).stacks[1].rect;
    let placement = resolved_drop(
        &document,
        false,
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
    apply(
        &mut document,
        Operation::MovePanel {
            id: panel("c"),
            target: placement,
        },
    );
    assert_equal_thirds(&document, viewport, &["a", "c", "b"]);
}

fn terminals_on_canvas() -> Document {
    let mut document = Document::default();
    create(
        &mut document,
        "canvas",
        PanelKind::Canvas,
        just_main("canvas-tab"),
    );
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
        true,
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
        PlacementTarget::Tab {
            stack: dock("canvas-tab"),
            index: 1,
        },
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
            true,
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
    create(
        &mut document,
        "canvas",
        PanelKind::Canvas,
        just_main("canvas-tab"),
    );
    create(
        &mut document,
        "surface",
        PanelKind::Surface,
        PlacementTarget::Tab {
            stack: dock("canvas-tab"),
            index: 1,
        },
    );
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
    let target = resolved_drop(
        &document,
        false,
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
    apply(
        &mut document,
        Operation::MovePanel {
            id: id.clone(),
            target,
        },
    );
    assert_eq!(
        document.placements().unwrap()[&id],
        Placement::Window {
            window: WindowId::main(),
            stack: dock("canvas-tab"),
            index: 1
        }
    );
    assert!(document.canvases[&canvas()].nodes.is_empty());
    assert_eq!(document.panels[&id], record);
}
