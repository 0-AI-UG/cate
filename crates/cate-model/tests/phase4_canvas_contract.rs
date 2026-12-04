use cate_model::{
    Batch, CanvasId, DockId, Document, NodeId, Operation, Panel, PanelId, PanelKind, PanelSize,
    PlacementTarget, Rect, WindowId,
    canvas::{PlacementContext, PlacementPlan, plan_placement},
};

#[test]
#[ignore = "gap: canvas-store-creation-order"]
fn automatic_placement_uses_the_most_recent_document_node_with_reverse_sorted_identifiers() {
    let canvas = CanvasId::new("canvas").unwrap();
    let panel = |kind, canvas| Panel {
        kind,
        title: String::new(),
        canvas,
        worktree: None,
        fields: Default::default(),
    };
    let size = PanelSize {
        width: 640.0,
        height: 400.0,
    };
    let mut operations = vec![Operation::CreatePanel {
        id: PanelId::new("canvas-panel").unwrap(),
        panel: panel(PanelKind::Canvas, Some(canvas.clone())),
        target: PlacementTarget::Window {
            window: WindowId::main(),
            stack: DockId::new("main").unwrap(),
        },
    }];
    for (name, x, y) in [("z-first", 0.0, 0.0), ("a-newest", 5000.0, 5000.0)] {
        operations.push(Operation::CreatePanel {
            id: PanelId::new(name).unwrap(),
            panel: panel(PanelKind::Surface, None),
            target: PlacementTarget::CanvasNode {
                canvas: canvas.clone(),
                node: NodeId::new(name).unwrap(),
                stack: DockId::new(name).unwrap(),
                rect: Rect {
                    x,
                    y,
                    width: size.width,
                    height: size.height,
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

    // The desktop supplies its document nodes to the shared placement planner.
    let rects: Vec<_> = document.canvases[&canvas]
        .nodes
        .values()
        .map(|node| node.rect)
        .collect();
    let plan = plan_placement(&rects, size, PlacementContext::default(), false);
    let PlacementPlan::Place(placement) = plan else {
        panic!("expected one automatic placement, got {plan:?}");
    };
    assert!(rects.iter().all(|node| {
        placement.x + placement.width <= node.x
            || node.x + node.width <= placement.x
            || placement.y + placement.height <= node.y
            || node.y + node.height <= placement.y
    }));
    assert!(
        (placement.x - 5000.0).hypot(placement.y - 5000.0) < 1000.0,
        "expected a placement near the most recently created node, got {placement:?}"
    );
}
