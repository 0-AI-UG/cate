use super::{
    CanvasViewport, DragPreview, Point, Rect, Request, point, px, tests::single_node_drag,
};

fn assert_move(zoom: f64, screen: (f32, f32), world: (f64, f64)) {
    let mut drag = single_node_drag();
    drag.expected = Rect {
        x: 400.0,
        y: 300.0,
        ..drag.expected
    };
    drag.viewport = CanvasViewport::new(Point { x: 0.0, y: 0.0 }, zoom, 1040.0, 700.0).unwrap();
    let expected = drag.expected;
    let cursor = drag.start + point(px(screen.0), px(screen.1));
    let preview = drag
        .target(cursor, false)
        .expect("motion exceeds the drag slop");
    let DragPreview::Single(replacement) = preview else {
        panic!("one terminal node should move");
    };
    assert_eq!(
        replacement,
        Rect {
            x: expected.x + world.0,
            y: expected.y + world.1,
            ..expected
        }
    );
    let folder = cate_desktop::DesktopWorkspace::Direct {
        scope: [1; 32],
        workspace: None,
    };
    let Request::EditCanvasGeometry { change, .. } = drag.request(folder, preview) else {
        panic!("one terminal move should publish one geometry change");
    };
    assert_eq!(change.expected, expected);
    assert_eq!(change.replacement, replacement);
    assert!(change.resize.is_none());
}

#[test]
fn terminal_node_drag_at_unit_zoom_commits_the_screen_delta() {
    assert_move(1.0, (200.0, 150.0), (200.0, 150.0));
}

#[test]
fn terminal_node_drag_at_half_zoom_doubles_the_screen_delta() {
    assert_move(0.5, (100.0, 60.0), (200.0, 120.0));
}

#[test]
fn terminal_node_drag_at_double_zoom_halves_the_negative_screen_delta() {
    assert_move(2.0, (-200.0, -100.0), (-100.0, -50.0));
}

#[test]
fn two_points_right_and_one_point_down_remain_inside_the_node_drag_dead_zone() {
    let mut drag = single_node_drag();
    let cursor = drag.start + point(px(2.0), px(1.0));
    assert!(drag.target(cursor, false).is_none());
    assert!(!drag.started);
    assert!(drag.replacement.is_none());
}

#[test]
fn a_native_group_drag_commits_both_selected_nodes_in_one_arrangement() {
    use cate_model::{
        Batch, Canvas, CanvasId, CanvasNode, CanvasRectChange, Dock, DockId, Document, NodeId,
        Operation, Panel, PanelId, PanelKind, Window, WindowId, node_minimum,
    };

    let mut drag = single_node_drag();
    let source_canvas = drag.canvas.clone();
    let other_canvas = CanvasId::new("other-canvas").unwrap();
    let mut document = Document::default();
    let owner = PanelId::new("canvas-owner").unwrap();
    let other_owner = PanelId::new("other-canvas-owner").unwrap();
    let panel = |kind, title: &str, canvas| Panel {
        kind,
        title: title.into(),
        canvas,
        worktree: None,
        fields: Default::default(),
    };
    document.panels.insert(
        owner.clone(),
        panel(PanelKind::Canvas, "Canvas", Some(source_canvas.clone())),
    );
    document.panels.insert(
        other_owner.clone(),
        panel(
            PanelKind::Canvas,
            "Other canvas",
            Some(other_canvas.clone()),
        ),
    );
    document.windows.insert(
        WindowId::main(),
        Window {
            panels: vec![owner, other_owner],
        },
    );
    let mut canvas = Canvas::default();
    let rect = |x, y| Rect {
        x,
        y,
        width: 400.0,
        height: 300.0,
    };
    let [first, second, unrelated] = ["N1", "N2", "N3"].map(|id| NodeId::new(id).unwrap());
    for (node, x, y, selected) in [
        (&first, 0.0, 0.0, true),
        (&second, 500.0, 0.0, true),
        (&unrelated, 0.0, 600.0, false),
    ] {
        let id = PanelId::new(format!("panel-{}", node.as_str())).unwrap();
        document
            .panels
            .insert(id.clone(), panel(PanelKind::Terminal, node.as_str(), None));
        let dock = Dock::Stack {
            id: DockId::new(format!("stack-{}", node.as_str())).unwrap(),
            panels: vec![id],
        };
        let expected = rect(x, y);
        if selected {
            drag.group.push(CanvasRectChange {
                node: node.clone(),
                expected,
                replacement: expected,
                minimum: node_minimum(&document.panels, &dock),
            });
        }
        canvas.nodes.insert(
            node.clone(),
            CanvasNode {
                creation: 0,
                rect: expected,
                dock,
            },
        );
    }
    document.canvases.insert(source_canvas.clone(), canvas);
    let other_node = NodeId::new("other-node").unwrap();
    let other_panel = PanelId::new("other-terminal").unwrap();
    document.panels.insert(
        other_panel.clone(),
        panel(PanelKind::Terminal, "Other terminal", None),
    );
    let mut other = Canvas::default();
    other.nodes.insert(
        other_node.clone(),
        CanvasNode {
            creation: 0,
            rect: rect(0.0, 0.0),
            dock: Dock::Stack {
                id: DockId::new("other-stack").unwrap(),
                panels: vec![other_panel],
            },
        },
    );
    document.canvases.insert(other_canvas.clone(), other);
    document.validate().unwrap();
    drag.node = first.clone();
    drag.expected = rect(0.0, 0.0);
    drag.viewport = CanvasViewport::new(Point { x: 0.0, y: 0.0 }, 1.0, 1040.0, 900.0).unwrap();
    let cursor = drag.start + point(px(20.0), px(40.0));
    let preview = drag.target(cursor, false).unwrap();
    let folder = cate_desktop::DesktopWorkspace::Direct {
        scope: [23; 32],
        workspace: None,
    };
    let Request::ArrangeCanvas {
        folder: observed,
        request,
    } = drag.request(folder.clone(), preview)
    else {
        panic!("one drag must publish one group arrangement request");
    };
    assert_eq!(observed, folder);
    assert_eq!(request.canvas, source_canvas);
    assert!(!request.entire_canvas);
    assert_eq!(
        request
            .changes
            .iter()
            .map(|change| &change.node)
            .collect::<Vec<_>>(),
        [&first, &second]
    );
    document
        .apply_batch(
            &Batch {
                operations: vec![Operation::CompareCanvasArrangement {
                    canvas: request.canvas.clone(),
                    entire_canvas: request.entire_canvas,
                    changes: request.changes,
                }],
                discard: Default::default(),
            },
            |_| Ok(()),
        )
        .unwrap();
    let canvas = &document.canvases[&request.canvas];
    assert_eq!(canvas.nodes[&first].rect, rect(20.0, 40.0));
    assert_eq!(canvas.nodes[&second].rect, rect(520.0, 40.0));
    assert_eq!(canvas.nodes[&unrelated].rect, rect(0.0, 600.0));
    assert_eq!(document.canvases[&other_canvas].nodes.len(), 1);
    assert_eq!(
        document.canvases[&other_canvas].nodes[&other_node].rect,
        rect(0.0, 0.0)
    );
}

#[test]
fn a_node_drop_repositions_its_existing_node_with_canvas_zoom_and_offset() {
    let mut drag = single_node_drag();
    drag.expected = Rect {
        x: 0.0,
        y: 0.0,
        width: 200.0,
        height: 100.0,
    };
    // At 2× zoom, an offset of (20, 10) screen points makes the visible
    // canvas origin (-10, -5). A local pointer at (200, 200) is (90, 95).
    drag.viewport = CanvasViewport::new(Point { x: -10.0, y: -5.0 }, 2.0, 800.0, 600.0).unwrap();
    assert_eq!(
        drag.viewport.screen_to_canvas(Point { x: 200.0, y: 200.0 }),
        Some(Point { x: 90.0, y: 95.0 })
    );
    let grab = drag
        .viewport
        .canvas_to_screen(Point { x: 10.0, y: 10.0 })
        .unwrap();
    drag.start = point(px(grab.x as f32), px(grab.y as f32));
    let original = drag.expected;
    let canvas = drag.canvas.clone();
    let node = drag.node.clone();
    let preview = drag.target(point(px(200.0), px(200.0)), false).unwrap();
    let DragPreview::Single(shown) = preview else {
        panic!("a node reposition must preview one rectangle");
    };
    assert_eq!(
        shown,
        Rect {
            x: 80.0,
            y: 85.0,
            ..original
        }
    );
    let folder = cate_desktop::DesktopWorkspace::Direct {
        scope: [12; 32],
        workspace: None,
    };
    let Request::EditCanvasGeometry { change, .. } = drag.request(folder, preview) else {
        panic!("the preview must commit one existing-node geometry edit");
    };
    assert_eq!(change.canvas, canvas);
    assert_eq!(change.node, node);
    assert_eq!(change.expected, original);
    assert_eq!(change.replacement, shown);
    assert!(change.resize.is_none());
}

#[test]
fn the_node_drag_previews_the_same_grid_cell_it_commits() {
    let origin = Rect {
        x: 0.0,
        y: 0.0,
        width: 200.0,
        height: 100.0,
    };
    let cursor = point(px(137.0), px(93.0));
    let folder = cate_desktop::DesktopWorkspace::Direct {
        scope: [12; 32],
        workspace: None,
    };
    for (snap, x, y) in [(false, 127.0, 83.0), (true, 120.0, 80.0)] {
        let mut drag = single_node_drag();
        drag.expected = origin;
        drag.start = point(px(10.0), px(10.0));
        drag.viewport = CanvasViewport::new(Point { x: 0.0, y: 0.0 }, 1.0, 800.0, 600.0).unwrap();
        let preview = drag.target(cursor, snap).expect("the pointer moved");
        let DragPreview::Single(shown) = preview else {
            panic!("a node reposition must preview one rectangle");
        };
        assert_eq!(shown, Rect { x, y, ..origin });
        let Request::EditCanvasGeometry { change, .. } = drag.request(folder.clone(), preview)
        else {
            panic!("the same target must produce one node reposition");
        };
        assert_eq!(change.expected, origin);
        assert_eq!(change.replacement, shown);
    }
}
