use cate_model::{
    BROWSER_DEFINITION, Batch, DockId, Document, Operation, Panel, PanelId, PanelKind,
    PanelRegistry, PlacementTarget, Relation, RelationId, RelationKind, TERMINAL_DEFINITION,
    WindowId,
};

#[test]
#[ignore = "gap: desktop-relation-context-modes"]
fn an_attached_terminal_persists_each_explicit_relation_context_mode() {
    let registry = PanelRegistry::new([&TERMINAL_DEFINITION, &BROWSER_DEFINITION]).unwrap();
    let mut document = Document::default();
    let source = PanelId::new("source").unwrap();
    let docs = PanelId::new("docs").unwrap();
    let stack = DockId::new("main").unwrap();
    let panel = |kind, title: &str| Panel {
        kind,
        title: title.into(),
        canvas: None,
        worktree: None,
        fields: Default::default(),
    };
    document
        .apply_batch(
            &Batch {
                operations: vec![
                    Operation::CreatePanel {
                        id: source.clone(),
                        panel: panel(PanelKind::Terminal, "Terminal"),
                        target: PlacementTarget::Window {
                            window: WindowId::main(),
                            stack: stack.clone(),
                        },
                    },
                    Operation::CreatePanel {
                        id: docs.clone(),
                        panel: panel(PanelKind::Browser, "Docs"),
                        target: PlacementTarget::Tab { stack, index: 1 },
                    },
                    Operation::CompareRelation {
                        id: RelationId::new("attached-docs").unwrap(),
                        expected: None,
                        replacement: Some(Box::new(Relation {
                            from: source.clone(),
                            to: docs,
                            kind: RelationKind::Use,
                            label: None,
                            from_side: None,
                            to_side: None,
                            waypoint: None,
                        })),
                    },
                ],
                discard: Default::default(),
            },
            |change| registry.validate_document(change.after),
        )
        .unwrap();
    let mut refused = Vec::new();
    for mode in ["once", "always", "off"] {
        let before = document.clone();
        let mut updated = before.panels[&source].clone();
        updated
            .fields
            .insert("relationContextMode".into(), serde_json::json!(mode));
        let reply = document.apply_batch(
            &Batch {
                operations: vec![Operation::ReplacePanel {
                    id: source.clone(),
                    panel: updated,
                }],
                discard: Default::default(),
            },
            |change| registry.validate_document(change.after),
        );
        match reply {
            Ok(_) => {
                assert_eq!(document.panels[&source].fields["relationContextMode"], mode);
                assert_eq!(document.relations, before.relations);
                assert_eq!(document.windows, before.windows);
            }
            Err(error) => {
                assert_eq!(document, before);
                refused.push((mode, error));
            }
        }
    }
    assert!(
        refused.is_empty(),
        "the panel registry refused explicit context modes: {refused:?}"
    );
}
