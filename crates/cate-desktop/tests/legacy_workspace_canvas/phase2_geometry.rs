use super::{point, rect, viewport};
use cate_desktop::{ArrangedNode, CanvasArrangement, CanvasViewport, ResizeEdge};
use cate_model::{Canvas, CanvasNode, Dock, DockId, Document, NodeId, PanelId, PanelSize, Rect};

fn canvas(nodes: &[(&str, Rect)]) -> Canvas {
    Canvas {
        nodes: nodes
            .iter()
            .map(|&(id, rect)| {
                let node = CanvasNode {
                    rect,
                    dock: Dock::Stack {
                        id: DockId::new(id).unwrap(),
                        panels: vec![PanelId::new(id).unwrap()],
                    },
                };
                (NodeId::new(id).unwrap(), node)
            })
            .collect(),
    }
}

fn arranged(id: &str, rect: Rect) -> ArrangedNode {
    ArrangedNode {
        node: NodeId::new(id).unwrap(),
        rect,
    }
}

#[test]
fn native_resize_snaps_the_legacy_right_edge_inputs_to_the_device_grid() {
    let original = rect(100.0, 100.0, 300.0, 200.0);
    let minimum = PanelSize {
        width: 200.0,
        height: 120.0,
    };
    for (delta, width) in [(18.0, 320.0), (30.0, 340.0)] {
        assert_eq!(
            viewport().resize_node_to_grid(original, point(delta, 0.0), ResizeEdge::Right, minimum),
            Some(Rect { width, ..original })
        );
    }
}

#[test]
#[ignore = "gap: canvas-viewport-corrupt-zoom-floor"]
fn corrupt_zero_zoom_uses_the_minimum_scale_for_inverse_projection() {
    let projected = CanvasViewport::new(point(0.0, 0.0), 0.0, 800.0, 600.0)
        .and_then(|viewport| viewport.screen_to_canvas(point(1.0, 1.0)));
    assert_eq!(projected, Some(point(100.0, 100.0)));
}

#[test]
fn native_auto_layout_produces_a_uniform_grid_in_node_id_order() {
    let canvas = canvas(&[
        ("z", rect(500.0, 500.0, 10.0, 10.0)),
        ("a", rect(0.0, 0.0, 10.0, 10.0)),
        ("m", rect(9.0, 9.0, 10.0, 10.0)),
    ]);
    let document = Document::default();
    let viewport = CanvasViewport::new(point(0.0, 0.0), 1.0, 1600.0, 1000.0).unwrap();
    let layout = viewport
        .arrange_nodes(&document, &canvas, CanvasArrangement::AutoLayout, None)
        .unwrap();
    assert_eq!(
        layout,
        vec![
            arranged("a", rect(6.0, 6.0, 791.0, 491.0)),
            arranged("m", rect(803.0, 6.0, 791.0, 491.0)),
            arranged("z", rect(6.0, 503.0, 791.0, 491.0)),
        ]
    );
    let empty = Canvas {
        nodes: Default::default(),
    };
    assert_eq!(
        viewport.arrange_nodes(&document, &empty, CanvasArrangement::AutoLayout, None),
        Some(vec![])
    );
}

#[test]
#[ignore = "gap: canvas-arrangement-custom-spacing"]
fn native_stack_row_preserves_sizes_and_accepts_a_ten_unit_gap() {
    let nodes = canvas(&[
        ("b", rect(400.0, 50.0, 200.0, 100.0)),
        ("a", rect(100.0, 80.0, 100.0, 300.0)),
    ]);
    let document = Document::default();
    let viewport = viewport();
    let row = viewport
        .arrange_nodes(&document, &nodes, CanvasArrangement::StackRow, None)
        .unwrap();
    let single = canvas(&[("a", rect(0.0, 0.0, 1.0, 1.0))]);
    assert_eq!(
        viewport.arrange_nodes(&document, &single, CanvasArrangement::StackColumn, None),
        Some(vec![])
    );
    assert_eq!(row[0], arranged("a", rect(100.0, 50.0, 100.0, 300.0)));
    assert_eq!(row[1], arranged("b", rect(210.0, 50.0, 200.0, 100.0)));
}

#[test]
#[ignore = "gap: canvas-arrangement-custom-spacing"]
fn native_tidy_grid_uses_reading_order_and_accepts_a_ten_unit_gap() {
    let nodes = canvas(&[
        ("c", rect(0.0, 500.0, 100.0, 100.0)),
        ("a", rect(0.0, 0.0, 200.0, 100.0)),
        ("b", rect(300.0, 0.0, 100.0, 150.0)),
    ]);
    let grid = viewport()
        .arrange_nodes(
            &Document::default(),
            &nodes,
            CanvasArrangement::TidyGrid,
            None,
        )
        .unwrap();
    assert_eq!(
        grid,
        vec![
            arranged("a", rect(0.0, 0.0, 200.0, 100.0)),
            arranged("b", rect(210.0, 0.0, 100.0, 150.0)),
            arranged("c", rect(0.0, 160.0, 100.0, 100.0)),
        ]
    );
}
