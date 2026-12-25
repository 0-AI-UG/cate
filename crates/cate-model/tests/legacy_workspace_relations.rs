use cate_model::{
    Batch, CANVAS_DEFINITION, CanvasId, Document, DocumentError, EDITOR_DEFINITION, Operation,
    Panel, PanelId, PanelKind, PanelRegistry, PlacementTarget, Point, Relation, RelationEnd,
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
    apply(
        &mut document,
        [
            ("agent", PanelKind::Terminal),
            ("editor", PanelKind::Editor),
            ("surface", PanelKind::Surface),
            ("canvas", PanelKind::Canvas),
        ]
        .into_iter()
        .map(|(name, kind)| Operation::CreatePanel {
            id: panel_id(name),
            panel: Panel {
                kind,
                title: name.into(),
                canvas: (kind == PanelKind::Canvas).then(|| CanvasId::new("canvas-root").unwrap()),
                worktree: None,
                fields: Default::default(),
            },
            target: PlacementTarget::window(WindowId::main()),
        })
        .collect(),
    )
    .unwrap();
    document
}

fn relation(from: &str, to: &str) -> Relation {
    Relation {
        from: panel_id(from).into(),
        to: panel_id(to).into(),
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
fn only_what_gives_and_what_receives_context_may_be_connected() {
    let document = workspace();
    let way = |a: &str, b: &str| {
        let (a, b) = (panel_id(a).into(), panel_id(b).into());
        let (from, to) = document.relation_way(&a, &b)?;
        let name = |end: &RelationEnd| end.panel().unwrap().as_str().to_owned();
        Some([name(from), name(to)])
    };
    let line = |from: &str, to: &str| Some([from.to_owned(), to.to_owned()]);
    // An agent receives what the other panel has, whichever came first.
    assert_eq!(way("editor", "agent"), line("editor", "agent"));
    assert_eq!(way("agent", "editor"), line("editor", "agent"));
    // A Surface can still become either.
    assert_eq!(way("agent", "surface"), line("agent", "surface"));
    assert_eq!(way("surface", "agent"), line("surface", "agent"));
    for nothing in ["canvas", "agent", "gone"] {
        assert_eq!(way("agent", nothing), None, "{nothing}");
    }

    let mut drawn = document.clone();
    for (from, to, refused) in [
        ("editor", "agent", None),
        (
            "agent",
            "editor",
            Some("context flows into terminals and areas only"),
        ),
        ("canvas", "agent", Some("this panel has no context to give")),
        (
            "agent",
            "canvas",
            Some("context flows into terminals and areas only"),
        ),
    ] {
        let id = RelationId::new("connection").unwrap();
        drawn.relations = [(id, relation(from, to))].into();
        assert_eq!(document.refuses(&drawn), refused, "{from} -> {to}");
        assert_eq!(drawn.refuses(&drawn), None, "what is stored stays editable");
    }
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
            id: RelationId::new("again").unwrap(),
            relation: relation("agent", "editor"),
        }],
    );
    assert_eq!(
        duplicate,
        Err(DocumentError::InvalidDocument(
            "relation ends are already connected"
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
    let current = relation("editor", "agent");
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

/// A Surface connected both ways to the agent and from the editor.
fn connected_surface() -> Document {
    let mut document = workspace();
    let mut into = relation("agent", "surface");
    into.from_side = Some(Side::Left);
    into.waypoint = Some(Point { x: 4.0, y: 2.0 });
    let lines = [("into", into), ("editor", relation("editor", "surface"))];
    let lines = lines.map(|(id, relation)| Operation::AddRelation {
        id: RelationId::new(id).unwrap(),
        relation,
    });
    apply(&mut document, lines.into()).unwrap();
    document
}

fn become_kind(document: &mut Document, kind: PanelKind) {
    let panel = Panel {
        kind,
        ..document.panels[&panel_id("surface")].clone()
    };
    let id = panel_id("surface");
    apply(document, vec![Operation::ReplacePanel { id, panel }]).unwrap();
}

#[test]
fn a_surface_that_becomes_a_terminal_keeps_its_lines() {
    let mut document = connected_surface();
    let before = document.relations.clone();
    become_kind(&mut document, PanelKind::Terminal);
    assert_eq!(document.relations, before);
}

#[test]
fn a_surface_that_receives_nothing_any_more_has_its_lines_turned_or_removed() {
    let mut document = connected_surface();
    become_kind(&mut document, PanelKind::Editor);
    // An editor gives the agent context; it takes none from another editor.
    let turned = Relation {
        to_side: Some(Side::Left),
        waypoint: Some(Point { x: 4.0, y: 2.0 }),
        ..relation("surface", "agent")
    };
    let into = RelationId::new("into").unwrap();
    assert_eq!(document.relations, [(into, turned)].into());
}
