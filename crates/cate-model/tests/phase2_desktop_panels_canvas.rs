use cate_model::{
    Batch, CanvasId, DockId, Document, DocumentError, NodeId, Operation, Panel, PanelId, PanelKind,
    Placement, PlacementTarget, Rect, WindowId,
};
use std::collections::BTreeSet;

struct TwoCanvases {
    document: Document,
    from_owner: PanelId,
    to_owner: PanelId,
    from: CanvasId,
    to: CanvasId,
    children: [PanelId; 2],
}

fn panel(kind: PanelKind, canvas: Option<CanvasId>) -> Panel {
    Panel {
        kind,
        title: String::new(),
        canvas,
        worktree: None,
        fields: Default::default(),
    }
}

fn batch(operations: Vec<Operation>) -> Batch {
    Batch {
        operations,
        discard: Default::default(),
    }
}

fn node(canvas: &CanvasId, child: &PanelId) -> PlacementTarget {
    PlacementTarget::CanvasNode {
        canvas: canvas.clone(),
        node: NodeId::new(format!("node-{}", child.as_str())).unwrap(),
        stack: DockId::new(format!("stack-{}", child.as_str())).unwrap(),
        rect: Rect {
            x: 40.0,
            y: 40.0,
            width: 400.0,
            height: 300.0,
        },
    }
}

fn two_canvases() -> TwoCanvases {
    let mut document = Document::default();
    let from = CanvasId::new("one").unwrap();
    let to = CanvasId::new("two").unwrap();
    let from_owner = PanelId::new("canvas-one").unwrap();
    let to_owner = PanelId::new("canvas-two").unwrap();
    let children = [
        PanelId::new("child-a").unwrap(),
        PanelId::new("child-b").unwrap(),
    ];
    let stack = DockId::new("main-stack").unwrap();
    let mut operations = vec![
        Operation::CreatePanel {
            id: from_owner.clone(),
            panel: panel(PanelKind::Canvas, Some(from.clone())),
            target: PlacementTarget::Window {
                window: WindowId::main(),
                stack: stack.clone(),
            },
        },
        Operation::CreatePanel {
            id: to_owner.clone(),
            panel: panel(PanelKind::Canvas, Some(to.clone())),
            target: PlacementTarget::Tab { stack, index: 1 },
        },
    ];
    operations.extend(children.iter().map(|child| Operation::CreatePanel {
        id: child.clone(),
        panel: panel(PanelKind::Editor, None),
        target: node(&from, child),
    }));
    document
        .apply_batch(&batch(operations), |_| Ok(()))
        .unwrap();
    TwoCanvases {
        document,
        from_owner,
        to_owner,
        from,
        to,
        children,
    }
}

#[test]
fn declining_canvas_removal_keeps_its_panels_and_both_canvases() {
    let mut fixture = two_canvases();
    let before = fixture.document.clone();
    let removed = BTreeSet::from([
        fixture.from_owner.clone(),
        fixture.children[0].clone(),
        fixture.children[1].clone(),
    ]);
    assert_eq!(
        fixture.document.apply_batch(
            &batch(vec![Operation::RemovePanel {
                id: fixture.from_owner
            }]),
            |change| {
                assert_eq!(change.removed, &removed);
                Err(DocumentError::GuardRejected)
            },
        ),
        Err(DocumentError::GuardRejected)
    );
    assert_eq!(fixture.document, before);
}

#[test]
fn moving_children_before_canvas_removal_keeps_them_in_the_other_canvas() {
    let mut fixture = two_canvases();
    let mut operations: Vec<_> = fixture
        .children
        .iter()
        .map(|child| Operation::MovePanel {
            id: child.clone(),
            target: node(&fixture.to, child),
        })
        .collect();
    operations.push(Operation::RemovePanel {
        id: fixture.from_owner.clone(),
    });
    let removed = BTreeSet::from([fixture.from_owner]);
    fixture
        .document
        .apply_batch(&batch(operations), |change| {
            assert_eq!(change.removed, &removed);
            Ok(())
        })
        .unwrap();
    assert!(!fixture.document.canvases.contains_key(&fixture.from));
    assert!(fixture.document.panels.contains_key(&fixture.to_owner));
    let placements = fixture.document.placements().unwrap();
    for child in fixture.children {
        assert!(
            matches!(&placements[&child], Placement::Canvas { canvas, .. } if canvas == &fixture.to)
        );
    }
}

#[test]
fn confirmed_canvas_removal_deletes_its_children_and_leaves_the_other_canvas() {
    let mut fixture = two_canvases();
    let removed = BTreeSet::from([
        fixture.from_owner.clone(),
        fixture.children[0].clone(),
        fixture.children[1].clone(),
    ]);
    fixture
        .document
        .apply_batch(
            &batch(vec![Operation::RemovePanel {
                id: fixture.from_owner,
            }]),
            |change| {
                assert_eq!(change.removed, &removed);
                Ok(())
            },
        )
        .unwrap();
    assert_eq!(
        fixture.document.panels.keys().cloned().collect::<Vec<_>>(),
        [fixture.to_owner]
    );
    assert_eq!(
        fixture
            .document
            .canvases
            .keys()
            .cloned()
            .collect::<Vec<_>>(),
        [fixture.to]
    );
}
