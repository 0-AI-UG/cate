use crate::native_ui::canvas::scene_rect;
use cate_desktop::CanvasViewport;
use cate_model::{
    Canvas, CanvasNode, Dock, DockId, NodeId, PanelId, Point, Rect, TERMINAL_DEFINITION,
    canvas::dock_frames,
};
use std::collections::BTreeMap;

const WIDTH: f64 = 1200.0;
const HEIGHT: f64 = 800.0;

#[test]
fn the_canvas_scene_keeps_both_nodes_and_projects_the_legacy_zoom_and_offset() {
    let canvas = Canvas {
        nodes: [("n1", "p1", 0.0), ("n2", "p2", 400.0)]
            .into_iter()
            .map(|(node, panel, x)| {
                (
                    NodeId::new(node).unwrap(),
                    CanvasNode {
                        creation: 0,
                        rect: Rect {
                            x,
                            y: 0.0,
                            width: 300.0,
                            height: 200.0,
                        },
                        dock: Dock::Stack {
                            id: DockId::new(node).unwrap(),
                            panels: vec![PanelId::new(panel).unwrap()],
                        },
                    },
                )
            })
            .collect(),
        ..Default::default()
    };
    let before = canvas.clone();
    let zero = Point { x: 0.0, y: 0.0 };
    let initial = CanvasViewport::new(zero, 1.0, WIDTH, HEIGHT).unwrap();
    let moved = initial
        .zoom_at(zero, 2.0)
        .unwrap()
        .pan_by(Point { x: 10.0, y: 20.0 })
        .unwrap();
    for (viewport, xs, y, width, height) in [
        (initial, [0.0, 400.0], 0.0, 300.0, 200.0),
        (moved, [10.0, 810.0], 20.0, 600.0, 400.0),
    ] {
        let actual: Vec<_> = viewport
            .projected_node_rects(&canvas, |_| None)
            .map(|(id, _, rect)| {
                (
                    id.as_str(),
                    scene_rect(viewport, rect, WIDTH, HEIGHT).unwrap(),
                )
            })
            .collect();
        let expected = ["n1", "n2"].into_iter().zip(xs).map(|(id, x)| {
            (
                id,
                Rect {
                    x,
                    y,
                    width,
                    height,
                },
            )
        });
        assert!(actual.into_iter().eq(expected));
    }
    assert_eq!(canvas, before);
}

fn terminal_canvas(count: u32) -> Canvas {
    let (columns, offset, step_x, step_y) = if count == 9 {
        (4, 60.0, 300.0, 240.0)
    } else {
        (3, 80.0, 260.0, 220.0)
    };
    let size = TERMINAL_DEFINITION.default_size;
    Canvas {
        nodes: (0..count)
            .map(|index| {
                (
                    NodeId::new(format!("stress-node-{index}")).unwrap(),
                    CanvasNode {
                        creation: 0,
                        rect: Rect {
                            x: offset + f64::from(index % columns) * step_x,
                            y: offset + f64::from(index / columns) * step_y,
                            width: size.width,
                            height: size.height,
                        },
                        dock: Dock::Stack {
                            id: DockId::new(format!("stress-stack-{index}")).unwrap(),
                            panels: vec![PanelId::new(format!("stress-terminal-{index}")).unwrap()],
                        },
                    },
                )
            })
            .collect(),
        ..Default::default()
    }
}

fn verify_frames(
    canvas: &Canvas,
    viewport: CanvasViewport,
    screen_offset: Point,
    zoom: f64,
) -> usize {
    let frames: BTreeMap<_, _> = viewport
        .projected_node_rects(canvas, |_| None)
        .map(|(id, node, rect)| {
            let scene = scene_rect(viewport, rect, WIDTH, HEIGHT).expect("visible node frame");
            let docks = dock_frames(&node.dock, scene);
            let [stack] = docks.stacks.as_slice() else {
                panic!("each fixture node must retain its own terminal stack");
            };
            (id, (scene, stack.panels[0].clone()))
        })
        .collect();
    for (id, node) in &canvas.nodes {
        let left = screen_offset.x + node.rect.x * zoom;
        let top = screen_offset.y + node.rect.y * zoom;
        let right = left + node.rect.width * zoom;
        let bottom = top + node.rect.height * zoom;
        let overlap = (WIDTH - left).min(right).min(HEIGHT - top).min(bottom);
        // The layout compares world bounds; the oracle compares screen bounds.
        // A node touching an edge can round to either side during the transform.
        if overlap.abs() > 1e-8 {
            assert_eq!(
                frames.contains_key(id),
                overlap > 0.0,
                "visibility of {id:?}"
            );
        }
        if let Some((scene, terminal)) = frames.get(id) {
            let Dock::Stack { panels, .. } = &node.dock else {
                unreachable!()
            };
            assert_eq!(terminal, &panels[0]);
            assert!((scene.x - left.max(-WIDTH)).abs() < 1e-8);
            assert!((scene.y - top.max(-HEIGHT)).abs() < 1e-8);
            assert!((scene.x + scene.width - right.min(2.0 * WIDTH)).abs() < 1e-8);
            assert!((scene.y + scene.height - bottom.min(2.0 * HEIGHT)).abs() < 1e-8);
        }
    }
    frames.len()
}

#[test]
fn legacy_pan_sweeps_project_every_visible_terminal_without_changing_the_document() {
    for (panels, samples, zoom) in [(6, 150, 1.0), (9, 120, 0.55)] {
        let canvas = terminal_canvas(panels);
        let before = canvas.clone();
        let mut offset = Point { x: 0.0, y: 0.0 };
        let start = CanvasViewport::new(offset, zoom, WIDTH, HEIGHT).unwrap();
        let mut viewport = start;
        assert_eq!(
            verify_frames(&canvas, viewport, offset, zoom),
            panels as usize
        );
        let mut changed_visibility = false;
        for sample in 0..samples {
            let delta = Point {
                x: f64::from(10 - sample % 20),
                y: f64::from(-6 - sample % 5),
            };
            offset.x += delta.x;
            offset.y += delta.y;
            viewport = viewport.pan_by(delta).unwrap();
            changed_visibility |= verify_frames(&canvas, viewport, offset, zoom) < panels as usize;
        }
        assert!(changed_visibility);
        assert_eq!(canvas, before);
        assert_eq!(
            verify_frames(&canvas, start, Point { x: 0.0, y: 0.0 }, zoom),
            panels as usize
        );
    }
}

#[test]
fn ninety_legacy_zoom_samples_project_each_terminal_at_the_requested_scale() {
    let canvas = terminal_canvas(6);
    let before = canvas.clone();
    let center = Point {
        x: WIDTH / 2.0,
        y: HEIGHT / 2.0,
    };
    let mut viewport = CanvasViewport::new(Point { x: 0.0, y: 0.0 }, 1.0, WIDTH, HEIGHT).unwrap();
    for sample in 0..90 {
        let zoom = 1.0 + 0.4 * (f64::from(sample) / 7.0).sin();
        viewport = viewport.zoom_at(center, zoom).unwrap();
        let offset = Point {
            x: center.x * (1.0 - zoom),
            y: center.y * (1.0 - zoom),
        };
        assert!(verify_frames(&canvas, viewport, offset, zoom) > 0);
    }
    assert_eq!(canvas, before);
}

#[test]
fn the_legacy_viewport_sweep_keeps_visible_nodes_in_native_stack_order() {
    use crate::native_ui::canvas::node_menu::NodeOrder;

    let mut canvas = terminal_canvas(9);
    let front = NodeId::new("stress-node-0").unwrap();
    let back = NodeId::new("stress-node-8").unwrap();
    canvas.nodes.get_mut(&back).unwrap().rect.x = WIDTH - 120.0;
    let unchanged = canvas.clone();
    let mut order = NodeOrder::default();
    order.raise(&front);
    order.lower(&back, canvas.nodes.keys());
    let reference = |visible: &BTreeMap<&NodeId, Rect>| {
        std::iter::once(&back)
            .chain(
                canvas
                    .nodes
                    .keys()
                    .filter(|id| *id != &front && *id != &back),
            )
            .chain(std::iter::once(&front))
            .filter(|id| visible.contains_key(id))
            .cloned()
            .collect::<Vec<_>>()
    };
    let mut distinct = std::collections::BTreeSet::new();
    for frame in 0..90 {
        let i = f64::from(frame);
        let offset = Point {
            x: 200.0 * (i / 7.0).sin(),
            y: 120.0 * (i / 9.0).cos(),
        };
        let viewport = CanvasViewport::new(Point { x: 0.0, y: 0.0 }, 1.0, WIDTH, HEIGHT)
            .unwrap()
            .pan_by(offset)
            .unwrap();
        let mut projected: Vec<_> = viewport
            .projected_node_rects(&canvas, |_| None)
            .map(|(id, _, rect)| (id, rect))
            .collect();
        let visible = projected.iter().copied().collect();
        order.sort(&mut projected);
        let ids = projected
            .into_iter()
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        assert_eq!(ids, reference(&visible));
        distinct.insert(ids);
    }
    assert!(
        distinct.len() > 1,
        "the native cull must see different visible sets"
    );
    assert_eq!(canvas, unchanged);
}
