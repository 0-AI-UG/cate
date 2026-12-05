//! A relation grip dropped on empty canvas: the picked panel and its
//! relation are one batch.

use super::*;
use cate_model::{DockId, Panel, PanelId, RelationKind, WindowId};

fn panel(kind: PanelKind, canvas: Option<&CanvasId>) -> Panel {
    Panel {
        kind,
        title: String::new(),
        canvas: canvas.cloned(),
        worktree: None,
        fields: Default::default(),
    }
}

fn rect(x: f64) -> Rect {
    Rect {
        x,
        y: 0.0,
        width: 540.0,
        height: 500.0,
    }
}

fn node(canvas: &CanvasId, id: &str, kind: PanelKind, x: f64) -> Operation {
    Operation::CreatePanel {
        id: PanelId::new(id).unwrap(),
        panel: panel(kind, None),
        target: PlacementTarget::CanvasNode {
            canvas: canvas.clone(),
            node: NodeId::new(format!("{id}-node")).unwrap(),
            stack: DockId::new(format!("{id}-stack")).unwrap(),
            rect: rect(x),
        },
    }
}

fn document(canvas: &CanvasId) -> Document {
    let mut document = Document::default();
    document
        .apply_batch(
            &Batch {
                operations: vec![
                    Operation::CreatePanel {
                        id: PanelId::new("board").unwrap(),
                        panel: panel(PanelKind::Canvas, Some(canvas)),
                        target: PlacementTarget::Window {
                            window: WindowId::main(),
                            stack: DockId::new("main").unwrap(),
                        },
                    },
                    node(canvas, "source", PanelKind::Terminal, 0.0),
                    node(canvas, "placeholder", PanelKind::Surface, 2000.0),
                ],
                discard: Default::default(),
            },
            |_| Ok(()),
        )
        .unwrap();
    document
}

fn relation(from: &str, to: &str) -> (RelationId, Relation) {
    (
        RelationId::new("relation").unwrap(),
        Relation {
            from: PanelId::new(from).unwrap(),
            to: PanelId::new(to).unwrap(),
            kind: RelationKind::Context,
            label: None,
            from_side: Some(Side::Right),
            to_side: Some(Side::Left),
            waypoint: None,
        },
    )
}

#[test]
fn the_picked_panel_and_its_relation_apply_as_one_batch() {
    let canvas = CanvasId::new("canvas").unwrap();
    let mut document = document(&canvas);
    let batch = related_panel_batch(
        &document,
        node(&canvas, "picked", PanelKind::Browser, 600.0),
        relation("source", "picked"),
    )
    .unwrap();
    assert_eq!(batch.operations.len(), 2);
    document.apply_batch(&batch, |_| Ok(())).unwrap();
    let picked = PanelId::new("picked").unwrap();
    assert_eq!(document.panels[&picked].kind, PanelKind::Browser);
    let stored = &document.relations[&RelationId::new("relation").unwrap()];
    assert_eq!(
        (&stored.to, stored.from_side, stored.to_side),
        (&picked, Some(Side::Right), Some(Side::Left))
    );
}

#[test]
fn placeholders_and_mismatched_targets_are_refused() {
    let canvas = CanvasId::new("canvas").unwrap();
    let document = document(&canvas);
    // A placeholder surface still cannot be related.
    assert!(
        related_panel_batch(
            &document,
            node(&canvas, "picked", PanelKind::Surface, 600.0),
            relation("source", "picked"),
        )
        .is_err()
    );
    // The relation must end at the created panel.
    assert!(
        related_panel_batch(
            &document,
            node(&canvas, "picked", PanelKind::Editor, 600.0),
            relation("source", "placeholder"),
        )
        .is_err()
    );
    // The source must be on the canvas the panel is created on.
    let elsewhere = CanvasId::new("elsewhere").unwrap();
    assert!(
        related_panel_batch(
            &document,
            node(&elsewhere, "picked", PanelKind::Editor, 600.0),
            relation("source", "picked"),
        )
        .is_err()
    );
}
