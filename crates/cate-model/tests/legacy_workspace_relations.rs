use cate_model::{
    Batch, CANVAS_DEFINITION, CanvasId, DockId, Document, DocumentError, EDITOR_DEFINITION,
    Operation, Panel, PanelId, PanelKind, PanelRegistry, PlacementTarget, Point, Relation,
    RelationId, SURFACE_DEFINITION, Side, TERMINAL_DEFINITION, WindowId,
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
        assert!(result.is_err(), "{from} -> {to}: {result:?}");
        assert_eq!(document, before);
    }
}

#[test]
#[ignore = "gap: relation-graph-ineligible-endpoints"]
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

#[test]
#[ignore = "gap: relation-graph-missing-endpoint-diagnostic"]
fn relation_validation_reports_a_gone_panel_separately_from_a_duplicate() {
    let mut document = workspace();
    let id = RelationId::new("connection").unwrap();
    apply(
        &mut document,
        vec![Operation::AddRelation {
            id: id.clone(),
            relation: relation("agent", "editor"),
        }],
    )
    .unwrap();
    let before = document.clone();
    let duplicate = apply(
        &mut document,
        vec![Operation::AddRelation {
            id: RelationId::new("reverse").unwrap(),
            relation: relation("editor", "agent"),
        }],
    );
    assert_eq!(
        duplicate,
        Err(DocumentError::InvalidDocument(
            "panel relation endpoints are already connected"
        ))
    );
    assert_eq!(document, before);
    let missing = apply(
        &mut document,
        vec![Operation::AddRelation {
            id: RelationId::new("missing").unwrap(),
            relation: relation("agent", "gone"),
        }],
    )
    .unwrap_err();
    assert_eq!(document, before);
    apply(
        &mut document,
        vec![Operation::CompareRelation {
            id,
            expected: Some(Box::new(relation("agent", "editor"))),
            replacement: None,
        }],
    )
    .unwrap();
    assert!(document.relations.is_empty());
    assert!(
        matches!(missing, DocumentError::Gone(_)),
        "expected a Gone error for the missing panel: {missing:?}"
    );
}

#[test]
fn connecting_the_same_pair_again_updates_its_connection_in_place() {
    let mut document = workspace();
    let first = RelationId::new("first-connection").unwrap();
    let second = RelationId::new("reselected-connection").unwrap();
    let current = relation("agent", "editor");
    // Either direction is the same pair; the endpoint order is geometry.
    let replacement = Relation {
        from_side: Some(Side::Left),
        to_side: Some(Side::Right),
        ..relation("editor", "agent")
    };
    apply(
        &mut document,
        vec![Operation::CompareRelation {
            id: first.clone(),
            expected: None,
            replacement: Some(Box::new(current)),
        }],
    )
    .unwrap();
    apply(
        &mut document,
        vec![Operation::CompareRelation {
            id: second,
            expected: None,
            replacement: Some(Box::new(replacement.clone())),
        }],
    )
    .unwrap();
    assert_eq!(document.relations.len(), 1);
    assert_eq!(document.relations[&first], replacement);
}

#[test]
fn a_relation_loop_is_accepted_and_a_reverse_duplicate_is_refused() {
    let mut document = workspace();
    let reviewer = panel_id("reviewer");
    apply(
        &mut document,
        vec![Operation::CreatePanel {
            id: reviewer.clone(),
            panel: Panel {
                kind: PanelKind::Terminal,
                title: "Reviewer".into(),
                canvas: None,
                worktree: None,
                fields: Default::default(),
            },
            target: PlacementTarget::Tab {
                stack: DockId::new("root").unwrap(),
                index: 4,
            },
        }],
    )
    .unwrap();
    apply(
        &mut document,
        vec![
            Operation::AddRelation {
                id: RelationId::new("agent-editor").unwrap(),
                relation: relation("agent", "editor"),
            },
            Operation::AddRelation {
                id: RelationId::new("editor-reviewer").unwrap(),
                relation: relation("editor", "reviewer"),
            },
        ],
    )
    .unwrap();
    let chain = document.clone();
    assert_eq!(
        apply(
            &mut document,
            vec![Operation::AddRelation {
                id: RelationId::new("reverse").unwrap(),
                relation: relation("reviewer", "editor"),
            }]
        ),
        Err(DocumentError::InvalidDocument(
            "panel relation endpoints are already connected"
        ))
    );
    assert_eq!(document, chain);
    let closing = RelationId::new("reviewer-agent").unwrap();
    apply(
        &mut document,
        vec![Operation::AddRelation {
            id: closing.clone(),
            relation: relation("reviewer", "agent"),
        }],
    )
    .unwrap();
    assert_eq!(document.relations[&closing].from, reviewer);
    assert_eq!(document.relations.len(), 3);
}

#[test]
fn an_exact_relation_can_change_geometry_and_be_removed_without_touching_endpoints() {
    let mut document = workspace();
    let original_panels = document.panels.clone();
    let id = RelationId::new("edited-connection").unwrap();
    let original = relation("agent", "editor");
    apply(
        &mut document,
        vec![Operation::AddRelation {
            id: id.clone(),
            relation: original.clone(),
        }],
    )
    .unwrap();
    let edited = Relation {
        waypoint: Some(Point { x: 40.0, y: -12.0 }),
        ..original.clone()
    };
    apply(
        &mut document,
        vec![Operation::CompareRelation {
            id: id.clone(),
            expected: Some(Box::new(original.clone())),
            replacement: Some(Box::new(edited.clone())),
        }],
    )
    .unwrap();
    assert_eq!(document.relations[&id], edited);
    apply(
        &mut document,
        vec![Operation::CompareRelation {
            id: id.clone(),
            expected: Some(Box::new(original)),
            replacement: None,
        }],
    )
    .unwrap();
    assert_eq!(document.relations[&id], edited);
    apply(
        &mut document,
        vec![Operation::CompareRelation {
            id,
            expected: Some(Box::new(edited)),
            replacement: None,
        }],
    )
    .unwrap();
    assert!(document.relations.is_empty());
    assert_eq!(document.panels, original_panels);
}

fn workspace_for_relation_pair(from: PanelKind, to: PanelKind) -> Document {
    let stack = DockId::new("pair").unwrap();
    let panel = |kind, title: &str| Panel {
        kind,
        title: title.into(),
        canvas: None,
        worktree: None,
        fields: Default::default(),
    };
    let mut document = Document::default();
    apply(
        &mut document,
        vec![
            Operation::CreatePanel {
                id: panel_id("from"),
                panel: panel(from, "from"),
                target: PlacementTarget::Window {
                    window: WindowId::main(),
                    stack: stack.clone(),
                },
            },
            Operation::CreatePanel {
                id: panel_id("to"),
                panel: panel(to, "to"),
                target: PlacementTarget::Tab { stack, index: 1 },
            },
        ],
    )
    .unwrap();
    document
}

#[test]
fn each_native_panel_pair_can_be_connected_and_reopened() {
    let panels = [
        PanelKind::Terminal,
        PanelKind::Browser,
        PanelKind::Editor,
        PanelKind::Review,
    ];
    let id = RelationId::new("pair-relation").unwrap();
    for from in panels {
        for to in panels {
            let mut document = workspace_for_relation_pair(from, to);
            let requested = relation("from", "to");
            apply(
                &mut document,
                vec![Operation::AddRelation {
                    id: id.clone(),
                    relation: requested.clone(),
                }],
            )
            .unwrap_or_else(|error| panic!("{from:?} -> {to:?}: {error}"));
            let reopened: Document =
                serde_json::from_slice(&serde_json::to_vec(&document).unwrap()).unwrap();
            assert_eq!(reopened.relations.len(), 1);
            assert_eq!(reopened.relations[&id], requested);
        }
    }
}
