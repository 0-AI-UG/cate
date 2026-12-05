use cate_desktop::CanvasViewport;
use cate_model::{
    Canvas, CanvasId, CanvasNode, Dock, DockId, Document, NodeId, Panel, PanelId, PanelKind, Point,
    Rect, Relation, RelationId, RelationKind, Side, WindowId,
};

fn node(panel: &str, x: f64, y: f64) -> CanvasNode {
    CanvasNode {
        creation: 0,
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

fn add_canvas(document: &mut Document, id: &CanvasId, canvas: Canvas) {
    let panel = PanelId::new(id.as_str()).unwrap();
    document.panels.insert(
        panel.clone(),
        Panel {
            kind: PanelKind::Canvas,
            title: id.as_str().into(),
            canvas: Some(id.clone()),
            worktree: None,
            fields: Default::default(),
        },
    );
    document.canvases.insert(id.clone(), canvas);
    let window = document.windows.get_mut(&WindowId::main()).unwrap();
    let Dock::Stack { panels, .. } = window.dock.get_or_insert_with(|| Dock::Stack {
        id: DockId::new("main-stack").unwrap(),
        panels: vec![],
    }) else {
        unreachable!("the fixture keeps its Canvas owners in the main stack");
    };
    panels.push(panel);
}

fn document() -> (Document, CanvasId, RelationId) {
    let mut document = Document::default();
    let canvas = CanvasId::new("c").unwrap();
    let relation = RelationId::new("r").unwrap();
    for id in ["a", "b"] {
        document.panels.insert(
            PanelId::new(id).unwrap(),
            Panel {
                kind: PanelKind::Terminal,
                title: id.into(),
                canvas: None,
                worktree: None,
                fields: Default::default(),
            },
        );
    }
    add_canvas(
        &mut document,
        &canvas,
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
    document.validate().unwrap();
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
    assert_eq!(
        relation.curve.segments,
        [
            [
                Point { x: 452.0, y: 150.0 },
                Point {
                    x: 502.25,
                    y: 275.0
                },
                relation.curve.midpoint,
            ],
            [
                Point {
                    x: 602.75,
                    y: 525.0
                },
                Point { x: 653.0, y: 650.0 },
                Point { x: 693.0, y: 650.0 },
            ],
        ]
    );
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
    add_canvas(
        &mut document,
        &CanvasId::new("other-canvas").unwrap(),
        Canvas {
            nodes: [(node_id, node)].into_iter().collect(),
        },
    );

    document.validate().unwrap();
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
