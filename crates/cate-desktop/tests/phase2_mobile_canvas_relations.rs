use cate_desktop::CanvasViewport;
use cate_model::{
    Canvas, CanvasId, CanvasNode, Dock, DockId, Document, NodeId, PanelId, Point, Rect, Relation,
    RelationId, RelationKind, Side,
};

fn node(panel: &str, x: f64, y: f64) -> CanvasNode {
    CanvasNode {
        rect: Rect {
            x,
            y,
            width: 400.0,
            height: 300.0,
        },
        dock: Dock::Stack {
            id: DockId::new(format!("stack-{panel}")).unwrap(),
            panels: vec![PanelId::new(panel).unwrap()],
        },
    }
}

fn document() -> (Document, CanvasId, RelationId) {
    let mut document = Document::default();
    let canvas = CanvasId::new("c").unwrap();
    let relation = RelationId::new("r").unwrap();
    document.canvases.insert(
        canvas.clone(),
        Canvas {
            nodes: [
                (NodeId::new("n1").unwrap(), node("a", 0.0, 0.0)),
                (NodeId::new("n2").unwrap(), node("b", 700.0, 500.0)),
            ]
            .into_iter()
            .collect(),
        },
    );
    document.relations.insert(
        relation.clone(),
        Relation {
            from: PanelId::new("a").unwrap(),
            to: PanelId::new("b").unwrap(),
            kind: RelationKind::Use,
            label: Some(" feeds ".into()),
            from_side: Some(Side::Right),
            to_side: None,
            waypoint: None,
        },
    );
    (document, canvas, relation)
}

fn viewport() -> CanvasViewport {
    CanvasViewport::new(Point { x: 0.0, y: 0.0 }, 1.0, 1200.0, 800.0).unwrap()
}

#[test]
fn the_desktop_projection_draws_the_confirmed_labeled_relation_for_colocated_nodes() {
    let (document, canvas, id) = document();
    let mut drawn = viewport().visible_relations(&document.canvases[&canvas], &document);
    let relation = drawn.next().expect("co-located relation should be visible");
    assert_eq!(relation.id, &id);
    assert_eq!(relation.relation, &document.relations[&id]);
    assert_eq!(relation.relation.label.as_deref(), Some(" feeds "));
    assert_eq!(relation.curve.start, Point { x: 412.0, y: 150.0 });
    assert_eq!(relation.curve.midpoint, Point { x: 552.5, y: 400.0 });
    assert_eq!(relation.curve.segments[0][2], relation.curve.midpoint);
    assert_eq!(relation.curve.segments[1][2], Point { x: 693.0, y: 650.0 });
    assert!(drawn.next().is_none());
}

#[test]
fn a_relation_between_separate_canvases_is_retained_without_a_drawn_curve() {
    let (mut document, canvas, id) = document();
    let node_id = NodeId::new("n2").unwrap();
    let node = document
        .canvases
        .get_mut(&canvas)
        .unwrap()
        .nodes
        .remove(&node_id)
        .unwrap();
    document.canvases.insert(
        CanvasId::new("other-canvas").unwrap(),
        Canvas {
            nodes: [(node_id, node)].into_iter().collect(),
        },
    );

    assert_eq!(document.relations.len(), 1);
    let relation = &document.relations[&id];
    assert_eq!(relation.label.as_deref(), Some(" feeds "));
    assert_eq!(relation.from, PanelId::new("a").unwrap());
    assert_eq!(relation.to, PanelId::new("b").unwrap());
    for canvas in document.canvases.values() {
        assert!(
            viewport()
                .visible_relations(canvas, &document)
                .next()
                .is_none()
        );
    }
}
