#[path = "legacy_workspace_canvas/phase2_geometry.rs"]
mod phase2_geometry;

use cate_desktop::{CanvasViewport, ConnectionCurve, MountLinger, ResizeEdge};
use cate_model::{
    Canvas, CanvasNode, Dock, DockId, Document, NodeId, PanelId, PanelSize, Point, Rect, Relation,
    RelationId, RelationKind, Side,
};

fn point(x: f64, y: f64) -> Point {
    Point { x, y }
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

fn viewport() -> CanvasViewport {
    CanvasViewport::new(point(0.0, 0.0), 1.0, 800.0, 600.0).unwrap()
}

fn projected_connection(
    from: Rect,
    to: Rect,
    from_side: Option<Side>,
    to_side: Option<Side>,
    waypoint: Option<Point>,
) -> Option<ConnectionCurve> {
    let nodes = [("a", from), ("b", to)]
        .into_iter()
        .map(|(id, rect)| {
            (
                NodeId::new(id).unwrap(),
                CanvasNode {
                    creation: 0,
                    rect,
                    dock: Dock::Stack {
                        id: DockId::new(id).unwrap(),
                        panels: vec![PanelId::new(id).unwrap()],
                    },
                },
            )
        })
        .collect();
    let canvas = Canvas { nodes };
    let mut document = Document::default();
    document.relations.insert(
        RelationId::new("relation").unwrap(),
        Relation {
            from: PanelId::new("a").unwrap(),
            to: PanelId::new("b").unwrap(),
            kind: RelationKind::Context,
            label: None,
            from_side,
            to_side,
            waypoint,
        },
    );
    viewport()
        .visible_relations(&canvas, &document)
        .next()
        .map(|relation| relation.curve)
}

#[test]
fn connections_route_between_the_facing_side_midpoints_with_clearance() {
    let source = rect(0.0, 0.0, 100.0, 80.0);
    for (target, start, end) in [
        (
            rect(300.0, 0.0, 100.0, 80.0),
            point(107.0, 40.0),
            point(293.0, 40.0),
        ),
        (
            rect(0.0, 240.0, 100.0, 80.0),
            point(50.0, 87.0),
            point(50.0, 233.0),
        ),
        (
            rect(220.0, 160.0, 100.0, 80.0),
            point(107.0, 40.0),
            point(213.0, 200.0),
        ),
    ] {
        let curve = projected_connection(source, target, None, None, None).unwrap();
        assert_eq!(curve.start, start);
        assert_eq!(curve.segments.last().unwrap()[2], end);
    }
}

#[test]
fn connection_uses_selected_ports_even_when_other_sides_are_closer() {
    let curve = projected_connection(
        rect(0.0, 0.0, 100.0, 80.0),
        rect(300.0, 0.0, 100.0, 80.0),
        Some(Side::Bottom),
        Some(Side::Top),
        None,
    )
    .unwrap();
    assert_eq!(curve.start, point(50.0, 92.0));
    assert_eq!(curve.segments.last().unwrap()[2], point(350.0, -12.0));
}

#[test]
fn connection_label_uses_the_rendered_midpoint_or_explicit_waypoint() {
    let source = rect(0.0, 0.0, 100.0, 80.0);
    let target = rect(300.0, 0.0, 100.0, 80.0);
    for (waypoint, expected) in [
        (None, point(200.0, 40.0)),
        (Some(point(180.0, 140.0)), point(180.0, 140.0)),
    ] {
        let curve = projected_connection(source, target, None, None, waypoint).unwrap();
        assert_eq!(curve.midpoint, expected);
        assert_eq!(curve.segments[0][2], expected);
    }
}

#[test]
fn grid_resize_snaps_only_selected_edges_and_preserves_opposite_anchors() {
    let original = rect(100.0, 100.0, 300.0, 200.0);
    let minimum = PanelSize {
        width: 200.0,
        height: 120.0,
    };
    for (edge, delta, expected) in [
        (ResizeEdge::Right, point(7.0, 0.0), original),
        (
            ResizeEdge::Right,
            point(13.0, 0.0),
            rect(100.0, 100.0, 320.0, 200.0),
        ),
        (ResizeEdge::Left, point(7.0, 0.0), original),
        (
            ResizeEdge::Left,
            point(-13.0, 0.0),
            rect(80.0, 100.0, 320.0, 200.0),
        ),
        (
            ResizeEdge::Bottom,
            point(0.0, 11.0),
            rect(100.0, 100.0, 300.0, 220.0),
        ),
        (ResizeEdge::Top, point(0.0, -7.0), original),
        (
            ResizeEdge::BottomRight,
            point(13.0, 11.0),
            rect(100.0, 100.0, 320.0, 220.0),
        ),
        (
            ResizeEdge::Right,
            point(13.0, 37.0),
            rect(100.0, 100.0, 320.0, 200.0),
        ),
    ] {
        assert_eq!(
            viewport().resize_node_to_grid(original, delta, edge, minimum),
            Some(expected),
            "{edge:?} {delta:?}"
        );
    }
    assert_eq!(
        viewport().resize_node_to_grid(
            rect(100.0, 100.0, 305.0, 200.0),
            point(0.0, 0.0),
            ResizeEdge::Right,
            minimum,
        ),
        Some(original),
    );
}

#[test]
fn canvas_space_round_trips_and_invalid_zoom_is_refused() {
    let viewport = CanvasViewport::new(point(-2.5, -2.5), 2.0, 800.0, 600.0).unwrap();
    assert_eq!(
        viewport.canvas_to_screen(point(10.0, 20.0)),
        Some(point(25.0, 45.0))
    );
    assert_eq!(
        viewport.screen_to_canvas(point(25.0, 45.0)),
        Some(point(10.0, 20.0))
    );
    assert!(CanvasViewport::new(point(0.0, 0.0), 0.0, 800.0, 600.0).is_none());
}

fn canvas_pan_mount_fixture() -> Canvas {
    Canvas {
        nodes: [0.0, 1200.0, 1650.0, 2150.0, 5000.0]
            .into_iter()
            .enumerate()
            .map(|(index, x)| {
                let name = format!("n{index}");
                (
                    NodeId::new(&name).unwrap(),
                    CanvasNode {
                        creation: 0,
                        rect: rect(x, 0.0, 200.0, 200.0),
                        dock: Dock::Stack {
                            id: DockId::new(&name).unwrap(),
                            panels: vec![PanelId::new(&name).unwrap()],
                        },
                    },
                )
            })
            .collect(),
    }
}

#[test]
fn panning_admits_nearby_canvas_nodes_before_they_cross_the_viewport_edge() {
    let canvas = canvas_pan_mount_fixture();
    let initial = CanvasViewport::new(point(0.0, 0.0), 1.0, 1000.0, 800.0).unwrap();
    let frames: [(f64, &[&str], &[&str]); 4] = [
        (0.0, &["n0"], &["n0", "n1"]),
        (400.0, &["n1"], &["n0", "n1", "n2"]),
        (1050.0, &["n1", "n2"], &["n1", "n2", "n3"]),
        (4500.0, &["n4"], &["n4"]),
    ];
    for (distance, expected_on_screen, expected_mounted) in frames {
        let viewport = initial.pan_by(point(-distance, 0.0)).unwrap();
        let on_screen: Vec<_> = viewport
            .projected_node_rects(&canvas, |_| None)
            .map(|(id, _, _)| id.as_str())
            .collect();
        let mounted: Vec<_> = viewport
            .mounted_node_rects(&canvas, |_| None, |_, _| false)
            .map(|(id, _, _)| id.as_str())
            .collect();
        assert_eq!(
            on_screen, expected_on_screen,
            "on-screen set at x={distance}"
        );
        assert_eq!(mounted, expected_mounted, "mount set at x={distance}");
    }
}

#[test]
fn a_pan_keeps_the_trailing_node_mounted_until_settling() {
    use std::time::{Duration, Instant};

    let canvas = canvas_pan_mount_fixture();
    let canvas_id = cate_model::CanvasId::new("c1").unwrap();
    let initial = CanvasViewport::new(point(0.0, 0.0), 1.0, 1000.0, 800.0).unwrap();
    let start = Instant::now();
    let mut linger = MountLinger::default();
    let frames: [(u64, f64, &[&str], &[&str]); 9] = [
        (0, 0.0, &["n0"], &["n0", "n1"]),
        (1, 400.0, &["n1"], &["n0", "n1", "n2"]),
        (40, 500.0, &["n1"], &["n0", "n1", "n2"]),
        // The first pan's deadline cannot settle the newer camera position.
        (121, 500.0, &["n1"], &["n0", "n1", "n2"]),
        // Settle at 120 ms after the last pan, including when off-screen.
        (159, 500.0, &["n1"], &["n0", "n1", "n2"]),
        (160, 500.0, &["n1"], &["n1", "n2"]),
        (161, 1050.0, &["n1", "n2"], &["n1", "n2", "n3"]),
        (162, 4500.0, &["n4"], &["n1", "n2", "n3", "n4"]),
        (282, 4500.0, &["n4"], &["n4"]),
    ];
    for (elapsed_ms, distance, expected_on_screen, expected_mounted) in frames {
        let viewport = initial.pan_by(point(-distance, 0.0)).unwrap();
        let trailing = linger.observe(
            Some(&canvas_id),
            viewport,
            viewport
                .mounted_node_rects(&canvas, |_| None, |_, _| false)
                .map(|(id, _, _)| id),
            start + Duration::from_millis(elapsed_ms),
        );
        let mounted: Vec<_> = viewport
            .mounted_node_rects(&canvas, |_| None, |id, _| trailing.contains(id))
            .map(|(id, _, _)| id.as_str())
            .collect();
        let on_screen: Vec<_> = viewport
            .projected_node_rects(&canvas, |_| None)
            .map(|(id, _, _)| id.as_str())
            .collect();
        assert_eq!(mounted, expected_mounted, "mount set at {elapsed_ms} ms");
        assert_eq!(
            on_screen, expected_on_screen,
            "on-screen set at {elapsed_ms} ms"
        );
    }
}

#[test]
fn native_connection_uses_the_declared_port_after_explicit_panel_placement() {
    use cate_model::{Batch, CanvasId, Operation, Panel, PanelKind, PlacementTarget, WindowId};

    let source = PanelId::new("source").unwrap();
    let target = PanelId::new("target").unwrap();
    let canvas = CanvasId::new("canvas").unwrap();
    let panel = |kind, title: &str, canvas| Panel {
        kind,
        title: title.into(),
        canvas,
        worktree: None,
        fields: Default::default(),
    };
    let create_node = |id: &PanelId, bounds| Operation::CreatePanel {
        id: id.clone(),
        panel: panel(PanelKind::Editor, id.as_str(), None),
        target: PlacementTarget::CanvasNode {
            canvas: canvas.clone(),
            node: NodeId::new(id.as_str()).unwrap(),
            stack: DockId::new(id.as_str()).unwrap(),
            rect: bounds,
        },
    };
    // Supply the rectangles and sides chosen by the legacy planner.
    // This checks the native projection of those explicit placements.
    for (side, target_x, obstacle, width) in [
        (Side::Left, 312.0, false, 800.0),
        (Side::Right, 188.0, true, 800.0),
        (Side::Right, 188.0, false, 340.0),
    ] {
        let mut operations = vec![
            Operation::CreatePanel {
                id: PanelId::new("canvas-owner").unwrap(),
                panel: panel(PanelKind::Canvas, "Canvas", Some(canvas.clone())),
                target: PlacementTarget::Window {
                    window: WindowId::main(),
                    stack: DockId::new("main").unwrap(),
                },
            },
            create_node(&source, rect(0.0, 260.0, 100.0, 80.0)),
            create_node(&target, rect(target_x, 260.0, 100.0, 80.0)),
        ];
        if obstacle {
            operations.push(create_node(
                &PanelId::new("obstacle").unwrap(),
                rect(300.0, 200.0, 200.0, 200.0),
            ));
        }
        operations.push(Operation::AddRelation {
            id: RelationId::new("connection").unwrap(),
            relation: Relation {
                from: source.clone(),
                to: target.clone(),
                kind: RelationKind::Use,
                label: None,
                from_side: Some(Side::Right),
                to_side: Some(side),
                waypoint: None,
            },
        });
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
        let viewport = CanvasViewport::new(point(0.0, 0.0), 1.0, width, 600.0).unwrap();
        let edges: Vec<_> = viewport
            .visible_relations(&document.canvases[&canvas], &document)
            .collect();
        let [projected] = edges.as_slice() else {
            panic!("the declared relation must project once");
        };
        assert_eq!(projected.relation.to_side, Some(side));
        assert_eq!(projected.curve.start, point(112.0, 300.0));
        let endpoint = projected.curve.segments[1][2];
        let approach = projected.curve.segments[1][1];
        assert_eq!(endpoint, point(300.0, 300.0));
        assert_eq!(approach.y, endpoint.y);
        match side {
            Side::Left => assert!(approach.x < endpoint.x),
            Side::Right => assert!(approach.x > endpoint.x),
            _ => unreachable!("fixture has horizontal target ports"),
        }
    }
}

#[test]
fn a_canvas_browser_remains_projected_when_panned_beyond_the_margin() {
    use cate_model::{Batch, CanvasId, Operation, Panel, PanelKind, PlacementTarget, WindowId};

    let canvas_id = CanvasId::new("canvas").unwrap();
    let mut document = Document::default();
    let panel = |kind, title: &str, canvas| Panel {
        kind,
        title: title.into(),
        canvas,
        worktree: None,
        fields: Default::default(),
    };
    let mut operations = vec![Operation::CreatePanel {
        id: PanelId::new("canvas-owner").unwrap(),
        panel: panel(PanelKind::Canvas, "Canvas", Some(canvas_id.clone())),
        target: PlacementTarget::Window {
            window: WindowId::main(),
            stack: DockId::new("main").unwrap(),
        },
    }];
    for (name, kind, x) in [
        ("selected", PanelKind::Editor, 5000.0),
        ("pinnable", PanelKind::Editor, 6000.0),
        ("browser", PanelKind::Browser, 7000.0),
        ("ordinary", PanelKind::Editor, 8000.0),
    ] {
        operations.push(Operation::CreatePanel {
            id: PanelId::new(name).unwrap(),
            panel: panel(kind, name, None),
            target: PlacementTarget::CanvasNode {
                canvas: canvas_id.clone(),
                node: NodeId::new(name).unwrap(),
                stack: DockId::new(name).unwrap(),
                rect: rect(x, 0.0, 200.0, 200.0),
            },
        });
    }
    document
        .apply_batch(
            &Batch {
                operations,
                discard: Default::default(),
            },
            |_| Ok(()),
        )
        .unwrap();
    let canvas = &document.canvases[&canvas_id];
    let panels_by_id = &document.panels;
    let mounted = |viewport: CanvasViewport, selected: Option<NodeId>| {
        viewport
            .mounted_node_rects(
                canvas,
                |_| None,
                move |id, node| {
                    let Dock::Stack { panels, .. } = &node.dock else {
                        unreachable!("fixture nodes contain one panel each");
                    };
                    selected.as_ref() == Some(id)
                        || panels_by_id[&panels[0]].kind == PanelKind::Browser
                },
            )
            .map(|(id, _, _)| id.as_str())
            .collect::<Vec<_>>()
    };
    let before = CanvasViewport::new(point(4900.0, 0.0), 1.0, 3600.0, 800.0).unwrap();
    assert_eq!(
        mounted(before, None),
        ["browser", "ordinary", "pinnable", "selected"]
    );
    let after = before.pan_by(point(4900.0, 0.0)).unwrap();
    assert!(
        after
            .projected_node_rects(canvas, |_| None)
            .next()
            .is_none()
    );
    let selected = NodeId::new("selected").unwrap();
    assert_eq!(mounted(after, Some(selected)), ["browser", "selected"]);
    assert_eq!(mounted(after, None), ["browser"]);
}
