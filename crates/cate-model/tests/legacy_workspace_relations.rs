use cate_model::{
    Batch, CANVAS_DEFINITION, CanvasId, DockId, Document, DocumentError, EDITOR_DEFINITION,
    Operation, Panel, PanelId, PanelKind, PanelRegistry, PlacementTarget, Relation, RelationId,
    RelationKind, SURFACE_DEFINITION, TERMINAL_DEFINITION, WindowId,
};
use serde_json::json;

fn panel_id(name: &str) -> PanelId {
    PanelId::new(name).unwrap()
}

fn apply(document: &mut Document, operations: Vec<Operation>) -> Result<(), DocumentError> {
    document
        .apply_batch(
            &Batch {
                operations,
                discard: Default::default(),
            },
            |_| Ok(()),
        )
        .map(|_| ())
}

fn workspace() -> Document {
    let mut document = Document::default();
    let stack = DockId::new("root").unwrap();
    apply(
        &mut document,
        [
            ("agent", PanelKind::Terminal),
            ("editor", PanelKind::Editor),
            ("surface", PanelKind::Surface),
            ("canvas", PanelKind::Canvas),
        ]
        .into_iter()
        .enumerate()
        .map(|(index, (name, kind))| Operation::CreatePanel {
            id: panel_id(name),
            panel: Panel {
                kind,
                title: name.into(),
                canvas: (kind == PanelKind::Canvas).then(|| CanvasId::new("canvas-root").unwrap()),
                worktree: None,
                fields: Default::default(),
            },
            target: if index == 0 {
                PlacementTarget::Window {
                    window: WindowId::main(),
                    stack: stack.clone(),
                }
            } else {
                PlacementTarget::Tab {
                    stack: stack.clone(),
                    index,
                }
            },
        })
        .collect(),
    )
    .unwrap();
    document
}

fn relation(from: &str, to: &str) -> Relation {
    Relation {
        from: panel_id(from),
        to: panel_id(to),
        kind: RelationKind::Use,
        label: None,
        from_side: None,
        to_side: None,
        waypoint: None,
    }
}

#[test]
fn self_and_missing_relation_endpoints_leave_the_graph_unchanged() {
    let mut document = workspace();
    let before = document.clone();
    let id = RelationId::new("connection").unwrap();

    for (from, to) in [("agent", "agent"), ("agent", "gone"), ("gone", "editor")] {
        let result = apply(
            &mut document,
            vec![Operation::AddRelation {
                id: id.clone(),
                relation: relation(from, to),
            }],
        );
        assert_eq!(
            result,
            Err(DocumentError::InvalidDocument("invalid panel relation")),
            "{from} -> {to}"
        );
        assert_eq!(document, before);
    }
}

#[test]
fn custom_relation_label_edits_preserve_kind_and_endpoints() {
    let mut document = workspace();
    let id = RelationId::new("connection").unwrap();
    let original = Relation {
        kind: RelationKind::Verify,
        ..relation("agent", "editor")
    };
    apply(
        &mut document,
        vec![Operation::AddRelation {
            id: id.clone(),
            relation: original.clone(),
        }],
    )
    .unwrap();
    let labeled = Relation {
        label: Some("summarizes for".into()),
        ..original.clone()
    };
    apply(
        &mut document,
        vec![Operation::CompareRelation {
            id: id.clone(),
            expected: Some(Box::new(original)),
            replacement: Some(Box::new(labeled.clone())),
        }],
    )
    .unwrap();
    assert_eq!(document.relations.len(), 1);
    assert_eq!(document.relations[&id], labeled);
}

#[test]
#[ignore = "gap: relation endpoints do not enforce panel participation"]
fn canvas_and_surface_cannot_be_either_endpoint_of_a_relation() {
    let mut document = workspace();
    let id = RelationId::new("connection").unwrap();
    apply(
        &mut document,
        vec![Operation::AddRelation {
            id,
            relation: relation("agent", "editor"),
        }],
    )
    .unwrap();
    let before = document;

    let accepted: Vec<_> = [
        ("agent", "surface"),
        ("surface", "agent"),
        ("agent", "canvas"),
        ("canvas", "agent"),
    ]
    .into_iter()
    .filter(|&(from, to)| {
        let mut document = before.clone();
        let result = apply(
            &mut document,
            vec![Operation::CompareRelation {
                id: RelationId::new("disallowed").unwrap(),
                expected: None,
                replacement: Some(Box::new(relation(from, to))),
            }],
        );
        if result.is_err() {
            assert_eq!(document, before);
        }
        result.is_ok()
    })
    .collect();
    assert!(accepted.is_empty(), "accepted endpoints: {accepted:?}");
}

#[test]
#[ignore = "gap: terminal panels cannot store a relation context mode"]
fn terminal_context_mode_is_accepted_by_the_workspace_panel_registry() {
    let registry = PanelRegistry::new([
        &TERMINAL_DEFINITION,
        &EDITOR_DEFINITION,
        &SURFACE_DEFINITION,
        &CANVAS_DEFINITION,
    ])
    .unwrap();
    let mut document = workspace();
    let id = panel_id("agent");
    let mut panel = document.panels[&id].clone();
    panel
        .fields
        .insert("relationContextMode".into(), json!("always"));
    document
        .apply_batch(
            &Batch {
                operations: vec![Operation::ReplacePanel {
                    id: id.clone(),
                    panel,
                }],
                discard: Default::default(),
            },
            |change| registry.validate_document(change.after),
        )
        .expect("the terminal can keep its relation context setting");
    assert_eq!(
        document.panels[&id].fields["relationContextMode"],
        json!("always"),
    );
}
