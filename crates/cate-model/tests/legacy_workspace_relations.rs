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

#[test]
#[ignore = "gap: relation-graph-missing-endpoint-diagnostic"]
fn relation_validation_reports_a_gone_panel_separately_from_a_cycle() {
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
    let cycle = apply(
        &mut document,
        vec![Operation::AddRelation {
            id: RelationId::new("cycle").unwrap(),
            relation: relation("editor", "agent"),
        }],
    );
    assert_eq!(
        cycle,
        Err(DocumentError::InvalidDocument(
            "panel relations contain a cycle"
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
        missing.to_string().contains("gone") || missing.to_string().contains("missing"),
        "the native relation preflight did not identify a missing endpoint: {missing}"
    );
}

#[test]
#[ignore = "gap: relation-edit-reselecting-a-pair-does-not-update-it"]
fn choosing_the_same_relation_pair_again_changes_its_meaning_in_place() {
    let mut document = workspace();
    let first = RelationId::new("first-connection").unwrap();
    let second = RelationId::new("reselected-connection").unwrap();
    let current = Relation {
        kind: RelationKind::Context,
        ..relation("agent", "editor")
    };
    let replacement = Relation {
        kind: RelationKind::Verify,
        ..current.clone()
    };
    apply(
        &mut document,
        vec![Operation::CompareRelation {
            id: first.clone(),
            expected: None,
            replacement: Some(Box::new(current.clone())),
        }],
    )
    .unwrap();
    let again = apply(
        &mut document,
        vec![Operation::CompareRelation {
            id: second,
            expected: None,
            replacement: Some(Box::new(replacement.clone())),
        }],
    );
    let updated_automatically =
        again.is_ok() && document.relations.len() == 1 && document.relations[&first] == replacement;
    if let Err(error) = &again {
        assert_eq!(
            *error,
            DocumentError::InvalidDocument("panel relation endpoints are already connected")
        );
        assert_eq!(document.relations.len(), 1);
        assert_eq!(document.relations[&first], current);
        apply(
            &mut document,
            vec![Operation::CompareRelation {
                id: first.clone(),
                expected: Some(Box::new(current)),
                replacement: Some(Box::new(replacement.clone())),
            }],
        )
        .unwrap();
        assert_eq!(document.relations[&first], replacement);
    }
    assert!(
        updated_automatically,
        "selecting the same pair required editing its existing ID: {again:?}"
    );
}

#[test]
fn a_relation_chain_accepts_a_shortcut_and_refuses_each_return_edge() {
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
    for target in ["agent", "editor"] {
        assert_eq!(
            apply(
                &mut document,
                vec![Operation::AddRelation {
                    id: RelationId::new("cycle").unwrap(),
                    relation: relation("reviewer", target),
                }]
            ),
            Err(DocumentError::InvalidDocument(
                "panel relations contain a cycle"
            ))
        );
        assert_eq!(document, chain);
    }
    let shortcut = RelationId::new("agent-reviewer").unwrap();
    apply(
        &mut document,
        vec![Operation::AddRelation {
            id: shortcut.clone(),
            relation: relation("agent", "reviewer"),
        }],
    )
    .unwrap();
    assert_eq!(document.relations[&shortcut].to, reviewer);
    assert_eq!(document.relations.len(), 3);
}

#[test]
#[ignore = "gap: relation-edit-keeps-padding-and-whitespace-labels"]
fn a_custom_relation_label_trims_padding_and_refuses_a_blank_or_retired_target() {
    let mut document = workspace();
    let id = RelationId::new("labelled-connection").unwrap();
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
    let replace = |id, expected, label: &str| Operation::CompareRelation {
        id,
        expected: Some(Box::new(expected)),
        replacement: Some(Box::new(Relation {
            label: Some(label.into()),
            ..original.clone()
        })),
    };
    let retired = RelationId::new("retired").unwrap();
    let _ = apply(
        &mut document,
        vec![replace(retired.clone(), original.clone(), "ignored")],
    );
    assert!(!document.relations.contains_key(&retired));
    assert_eq!(document.relations[&id], original);
    apply(
        &mut document,
        vec![replace(id.clone(), original.clone(), "  summarizes for ")],
    )
    .unwrap();
    let stored = document.relations[&id].clone();
    assert_eq!(stored.kind, original.kind);
    assert_eq!(stored.from, original.from);
    assert_eq!(stored.to, original.to);
    let trimmed = stored.label.as_deref() == Some("summarizes for");
    let blank = apply(
        &mut document,
        vec![replace(id.clone(), stored.clone(), "   ")],
    );
    if blank.is_err() {
        assert_eq!(document.relations[&id], stored);
    }
    assert!(
        trimmed && blank.is_err(),
        "native relation stored {:?} and accepted a blank label={}",
        stored.label,
        blank.is_ok()
    );
}

#[test]
fn an_exact_relation_can_change_meaning_and_be_removed_without_touching_endpoints() {
    let mut document = workspace();
    let original_panels = document.panels.clone();
    let id = RelationId::new("edited-connection").unwrap();
    let original = Relation {
        kind: RelationKind::Context,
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
    let edited = Relation {
        kind: RelationKind::Use,
        label: Some("Mine".into()),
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
fn each_native_panel_pair_can_keep_each_explicit_relation_kind() {
    let panels = [
        PanelKind::Terminal,
        PanelKind::Browser,
        PanelKind::Editor,
        PanelKind::Review,
    ];
    let kinds = [
        RelationKind::Use,
        RelationKind::Context,
        RelationKind::Verify,
        RelationKind::Trigger,
    ];
    let id = RelationId::new("pair-relation").unwrap();
    for from in panels {
        for to in panels {
            let mut document = workspace_for_relation_pair(from, to);
            let mut previous = None;
            for kind in kinds {
                let requested = Relation {
                    kind,
                    ..relation("from", "to")
                };
                let operation = match previous {
                    None => Operation::AddRelation {
                        id: id.clone(),
                        relation: requested.clone(),
                    },
                    Some(expected) => Operation::CompareRelation {
                        id: id.clone(),
                        expected: Some(expected),
                        replacement: Some(Box::new(requested.clone())),
                    },
                };
                apply(&mut document, vec![operation])
                    .unwrap_or_else(|error| panic!("{from:?} -> {to:?}, {kind:?}: {error}"));
                assert_eq!(document.relations.len(), 1);
                assert_eq!(document.relations[&id], requested);
                previous = Some(Box::new(requested));
            }
        }
    }
}

#[test]
fn legacy_pair_specific_wording_round_trips_when_explicitly_declared() {
    use PanelKind::{Browser, Editor, Review, Terminal};
    use RelationKind::{Context, Trigger, Use, Verify};

    let id = RelationId::new("explicit-intent").unwrap();
    for (from, to, kind, label) in [
        (Terminal, Terminal, Trigger, "Hand off to"),
        (Review, Terminal, Context, "Send changes to"),
        (Terminal, Review, Verify, "Review in"),
        (Browser, Editor, Use, "Fix in"),
        (Browser, Terminal, Context, "Send findings to"),
        (Editor, Browser, Verify, "Verify in"),
        (Review, Editor, Context, "Reference alongside"),
        (Terminal, Editor, Use, "Work in"),
    ] {
        let mut document = workspace_for_relation_pair(from, to);
        let requested = Relation {
            kind,
            label: Some(label.into()),
            ..relation("from", "to")
        };
        apply(
            &mut document,
            vec![Operation::AddRelation {
                id: id.clone(),
                relation: requested.clone(),
            }],
        )
        .unwrap();
        let reopened: Document =
            serde_json::from_slice(&serde_json::to_vec(&document).unwrap()).unwrap();
        assert_eq!(reopened.relations[&id], requested);
        assert_eq!(reopened.panels[&requested.from].kind, from);
        assert_eq!(reopened.panels[&requested.to].kind, to);
    }
}
