use cate_model::*;
use std::collections::{BTreeMap, BTreeSet};

fn p(id: &str) -> PanelId {
    PanelId::new(id).unwrap()
}
fn d(id: &str) -> DockId {
    DockId::new(id).unwrap()
}
fn c(id: &str) -> CanvasId {
    CanvasId::new(id).unwrap()
}
fn panel(kind: PanelKind) -> Panel {
    Panel {
        kind,
        title: "untitled".into(),
        canvas: None,
        worktree: None,
        fields: BTreeMap::new(),
    }
}
fn rect() -> Rect {
    Rect {
        x: -100.0,
        y: 20.0,
        width: 640.0,
        height: 480.0,
    }
}
fn window() -> PlacementTarget {
    PlacementTarget::window(WindowId::main())
}
fn after(panel: &str) -> PlacementTarget {
    PlacementTarget::after(WindowId::main(), p(panel))
}
fn first() -> PlacementTarget {
    PlacementTarget::Window {
        window: WindowId::main(),
        place: WindowPlace::First,
    }
}
/// The main window shows a canvas with one node, whose dock starts as `stack`
/// holding `panels`.
fn docked(stack: &str, panels: &[&str]) -> Document {
    let mut document = Document::default();
    let mut board = panel(PanelKind::Canvas);
    board.canvas = Some(c("board"));
    apply(
        &mut document,
        vec![Operation::CreatePanel {
            id: p("board"),
            panel: board,
            target: window(),
        }],
    );
    for (index, id) in panels.iter().enumerate() {
        let target = if index == 0 {
            PlacementTarget::CanvasNode {
                canvas: c("board"),
                node: NodeId::new("dock").unwrap(),
                stack: d(stack),
                rect: rect(),
            }
        } else {
            tab(stack, index)
        };
        apply(&mut document, vec![create(id, target)]);
    }
    document
}
fn docked_node(document: &Document) -> &Dock {
    &document.canvases[&c("board")].nodes[&NodeId::new("dock").unwrap()].dock
}
fn docked_node_mut(document: &mut Document) -> &mut Dock {
    let canvas = document.canvases.get_mut(&c("board")).unwrap();
    &mut canvas
        .nodes
        .get_mut(&NodeId::new("dock").unwrap())
        .unwrap()
        .dock
}
fn tab(stack: &str, index: usize) -> PlacementTarget {
    PlacementTarget::Tab {
        stack: d(stack),
        index,
    }
}
fn create(id: &str, target: PlacementTarget) -> Operation {
    Operation::CreatePanel {
        id: p(id),
        panel: panel(PanelKind::Editor),
        target,
    }
}
fn batch(operations: Vec<Operation>) -> Batch {
    Batch {
        operations,
        discard: Default::default(),
    }
}
fn apply(document: &mut Document, operations: Vec<Operation>) {
    document
        .apply_batch(&batch(operations), |_| Ok(()))
        .unwrap();
    document.validate().unwrap();
}
fn two_panels() -> Document {
    let mut document = Document::default();
    apply(
        &mut document,
        vec![create("a", window()), create("b", window())],
    );
    document
}

#[test]
fn document_relations_allow_loops_and_one_line_in_each_direction() {
    let relation = |from, to| Relation {
        from: p(from).into(),
        to: p(to).into(),
        from_side: None,
        to_side: None,
        waypoint: None,
    };
    let add = |name, relation| Operation::AddRelation {
        id: RelationId::new(name).unwrap(),
        relation,
    };
    let mut document = two_panels();
    apply(
        &mut document,
        vec![
            create("c", window()),
            add("one", relation("a", "b")),
            add("two", relation("b", "c")),
            // Several panels may form a loop.
            add("three", relation("c", "a")),
            // Two panels may give each other context.
            add("back", relation("b", "a")),
        ],
    );
    let before = document.clone();
    let duplicate = DocumentError::InvalidDocument("relation ends are already connected");
    for (from, to) in [("a", "b"), ("b", "a")] {
        let duplicate_batch = batch(vec![
            Operation::SetTitle {
                id: p("c"),
                title: "Do not commit".into(),
            },
            add("again", relation(from, to)),
        ]);
        assert_eq!(
            document.apply_batch(&duplicate_batch, |_| panic!(
                "duplicate candidate reached the guard"
            )),
            Err(duplicate.clone())
        );
        assert_eq!(document, before);
    }

    let mut stored = document.clone();
    stored
        .relations
        .insert(RelationId::new("again").unwrap(), relation("b", "a"));
    let persisted: Document =
        serde_json::from_slice(&serde_json::to_vec(&stored).unwrap()).unwrap();
    assert_eq!(persisted.validate(), Err(duplicate));

    let untyped = serde_json::from_value::<Relation>(serde_json::json!({
        "from": {"kind": "panel", "id": "a"}, "to": {"kind": "panel", "id": "b"}, "kind": "use", "label": null,
        "fromSide": null, "toSide": null, "waypoint": null,
    }));
    assert!(untyped.is_err(), "a relation carries no kind or label");
}

#[test]
fn document_relations_have_one_id_per_pair_and_allow_geometry_updates() {
    let mut document = two_panels();
    document.panels.get_mut(&p("b")).unwrap().kind = PanelKind::Terminal;
    let id = RelationId::new("r1").unwrap();
    let duplicate = RelationId::new("r2").unwrap();
    let original = Relation {
        from: p("a").into(),
        to: p("b").into(),
        from_side: None,
        to_side: None,
        waypoint: None,
    };
    apply(
        &mut document,
        vec![Operation::AddRelation {
            id: id.clone(),
            relation: original.clone(),
        }],
    );
    assert_eq!(document.relations[&id], original);

    let updated = Relation {
        from_side: Some(Side::Right),
        waypoint: Some(Point { x: 1.0, y: 2.0 }),
        ..original.clone()
    };
    let before = document.clone();
    let invalid_pair = DocumentError::InvalidDocument("relation ends are already connected");
    assert_eq!(
        document.apply_batch(
            &batch(vec![Operation::AddRelation {
                id: duplicate.clone(),
                relation: updated.clone(),
            }]),
            |_| Ok(())
        ),
        Err(invalid_pair.clone())
    );
    assert_eq!(document, before);
    let mut stored = document.clone();
    stored.relations.insert(duplicate.clone(), updated.clone());
    assert_eq!(stored.validate(), Err(invalid_pair));
    // Connecting the pair again updates the existing relation in place.
    let mut reselected = document.clone();
    apply(
        &mut reselected,
        vec![Operation::CompareRelation {
            id: duplicate,
            expected: None,
            replacement: Some(Box::new(updated.clone())),
        }],
    );
    assert_eq!(
        reselected.relations,
        BTreeMap::from([(id.clone(), updated.clone())])
    );

    let cleared = Relation {
        from_side: None,
        waypoint: None,
        ..updated.clone()
    };
    for (before, after) in [(original, updated.clone()), (updated, cleared)] {
        apply(
            &mut document,
            vec![Operation::CompareRelation {
                id: id.clone(),
                expected: Some(Box::new(before)),
                replacement: Some(Box::new(after.clone())),
            }],
        );
        assert_eq!(document.relations[&id], after);
    }
    apply(&mut document, vec![Operation::RemoveRelation { id }]);
    assert!(document.relations.is_empty());
}

#[test]
fn terminal_titles_preserve_explicit_and_older_custom_captions() {
    let mut document = Document::default();
    let id = p("terminal");
    let older = p("older");
    let mut terminal = panel(PanelKind::Terminal);
    terminal.title = TERMINAL_DEFINITION.default_title.into();
    let mut legacy = terminal.clone();
    legacy.title = "Stored custom caption".into();
    apply(
        &mut document,
        vec![
            Operation::CreatePanel {
                id: id.clone(),
                panel: terminal,
                target: window(),
            },
            Operation::CreatePanel {
                id: older.clone(),
                panel: legacy,
                target: window(),
            },
        ],
    );
    let automatic = |id: &PanelId, title: &str| Operation::SetAutomaticTerminalTitle {
        id: id.clone(),
        title: title.into(),
    };
    apply(&mut document, vec![automatic(&id, "First session title")]);
    apply(
        &mut document,
        vec![
            automatic(&id, "New session title"),
            automatic(&older, "Do not replace"),
        ],
    );
    assert_eq!(document.panels[&id].title, "New session title");
    assert_eq!(document.panels[&older].title, "Stored custom caption");
    apply(
        &mut document,
        vec![Operation::SetTitle {
            id: id.clone(),
            title: "New session title".into(),
        }],
    );
    let bytes = serde_json::to_vec(&document).unwrap();
    let mut restored: Document = serde_json::from_slice(&bytes).unwrap();
    PanelRegistry::new([&TERMINAL_DEFINITION])
        .unwrap()
        .validate_document(&restored)
        .unwrap();
    apply(&mut restored, vec![automatic(&id, "Later session title")]);
    assert_eq!(restored.panels[&id].title, "New session title");
    assert!(!restored.panels[&id].allows_automatic_terminal_title());
}

fn canvas_document() -> Document {
    let mut document = Document::default();
    let mut owner = panel(PanelKind::Canvas);
    owner.canvas = Some(c("canvas"));
    apply(
        &mut document,
        vec![
            Operation::CreatePanel {
                id: p("owner"),
                panel: owner,
                target: window(),
            },
            create(
                "a",
                PlacementTarget::CanvasNode {
                    canvas: c("canvas"),
                    node: NodeId::new("node").unwrap(),
                    stack: d("node-stack"),
                    rect: rect(),
                },
            ),
            create("b", tab("node-stack", 1)),
            create(
                "external",
                PlacementTarget::window(WindowId::new("detached").unwrap()),
            ),
            Operation::AddRelation {
                id: RelationId::new("relation").unwrap(),
                relation: Relation {
                    from: p("a").into(),
                    to: p("external").into(),
                    from_side: None,
                    to_side: None,
                    waypoint: None,
                },
            },
        ],
    );
    document
}

#[test]
fn an_empty_document_has_only_the_main_window_and_new_tabs_keep_order() {
    let mut document = Document::default();
    assert!(document.panels.is_empty());
    assert!(document.canvases.is_empty());
    assert!(document.relations.is_empty());
    assert!(document.worktrees.is_empty());
    assert_eq!(
        document.windows,
        BTreeMap::from([(WindowId::main(), Window::default())])
    );
    document.validate().unwrap();
    apply(
        &mut document,
        vec![
            create("a", window()),
            create("b", window()),
            create("c", window()),
        ],
    );
    assert_eq!(
        document.window_panels(&WindowId::main()),
        [p("a"), p("b"), p("c")]
    );
    assert_eq!(
        document.placements().unwrap()[&p("b")],
        Placement::Window {
            window: WindowId::main(),
            index: 1,
        }
    );
}

#[test]
fn canvas_creation_owns_one_canvas_and_cannot_nest_in_a_canvas_dock() {
    let mut document = Document::default();
    let canvas_panel = |canvas| Panel {
        canvas: Some(c(canvas)),
        ..panel(PanelKind::Canvas)
    };
    apply(
        &mut document,
        vec![Operation::CreatePanel {
            id: p("owner"),
            panel: canvas_panel("canvas"),
            target: window(),
        }],
    );
    assert_eq!(
        document.canvases,
        BTreeMap::from([(c("canvas"), Canvas::default())])
    );
    let original = document.clone();
    assert_eq!(
        document.apply_batch(
            &batch(vec![Operation::CreatePanel {
                id: p("other"),
                panel: canvas_panel("canvas"),
                target: window(),
            }]),
            |_| Ok(()),
        ),
        Err(DocumentError::InvalidOperation("canvas ID already exists"))
    );
    assert_eq!(document, original);

    let mut document = canvas_document();
    let original = document.clone();
    for target in [
        PlacementTarget::CanvasNode {
            canvas: c("canvas"),
            node: NodeId::new("other-node").unwrap(),
            stack: d("other-stack"),
            rect: rect(),
        },
        tab("node-stack", 1),
        PlacementTarget::Split {
            stack: d("node-stack"),
            new_stack: d("other-stack"),
            split: d("other-split"),
            axis: Axis::Horizontal,
            ratio: 0.5,
            before: true,
        },
    ] {
        assert_eq!(
            document.apply_batch(
                &batch(vec![Operation::CreatePanel {
                    id: p("other"),
                    panel: canvas_panel("other-canvas"),
                    target,
                }]),
                |_| Ok(()),
            ),
            Err(DocumentError::InvalidDocument(
                "canvas cannot be placed on a canvas"
            ))
        );
        assert_eq!(document, original);
    }
}

#[test]
fn moving_the_last_tab_prunes_its_empty_node_stack_or_window() {
    let to_split = PlacementTarget::Split {
        stack: d("main-stack"),
        new_stack: d("split-stack"),
        split: d("main-split"),
        axis: Axis::Horizontal,
        ratio: 0.5,
        before: false,
    };
    let mut document = docked("main-stack", &["a", "b"]);
    apply(&mut document, vec![create("c", to_split)]);
    apply(
        &mut document,
        vec![Operation::MovePanel {
            id: p("a"),
            target: tab("split-stack", 1),
        }],
    );
    assert_eq!(
        document.placements().unwrap()[&p("a")],
        Placement::Canvas {
            canvas: c("board"),
            node: NodeId::new("dock").unwrap(),
            stack: d("split-stack"),
            index: 1,
        }
    );
    apply(
        &mut document,
        vec![Operation::MovePanel {
            id: p("b"),
            target: tab("split-stack", 2),
        }],
    );
    assert_eq!(
        docked_node(&document),
        &Dock::Stack {
            id: d("split-stack"),
            panels: vec![p("c"), p("a"), p("b")],
        }
    );

    let mut document = canvas_document();
    let detached = WindowId::new("detached").unwrap();
    apply(
        &mut document,
        vec![
            Operation::MovePanel {
                id: p("a"),
                target: window(),
            },
            Operation::MovePanel {
                id: p("b"),
                target: PlacementTarget::window(detached.clone()),
            },
        ],
    );
    assert!(document.canvases[&c("canvas")].nodes.is_empty());
    apply(
        &mut document,
        vec![
            Operation::MovePanel {
                id: p("external"),
                target: window(),
            },
            Operation::MovePanel {
                id: p("b"),
                target: window(),
            },
        ],
    );
    assert!(!document.windows.contains_key(&detached));
    assert!(document.windows.contains_key(&WindowId::main()));
}

#[test]
fn a_move_between_canvas_nodes_preserves_the_destination_and_records_new_geometry() {
    let mut document = canvas_document();
    let canvas = c("canvas");
    let position = |node: &str, stack: &str, rect| PlacementTarget::CanvasNode {
        canvas: canvas.clone(),
        node: NodeId::new(node).unwrap(),
        stack: d(stack),
        rect,
    };
    let move_panel = |id, target| Operation::MovePanel { id: p(id), target };
    let target_rect = Rect {
        x: 5.0,
        y: 5.0,
        width: 100.0,
        height: 100.0,
    };
    apply(
        &mut document,
        vec![
            move_panel("b", position("second", "second-tabs", rect())),
            move_panel("a", tab("second-tabs", 1)),
        ],
    );
    let second = NodeId::new("second").unwrap();
    assert_eq!(
        document.canvases[&canvas].nodes[&second].dock,
        Dock::Stack {
            id: d("second-tabs"),
            panels: vec![p("b"), p("a")],
        }
    );
    apply(
        &mut document,
        vec![move_panel(
            "b",
            position("third", "third-tabs", target_rect),
        )],
    );
    let third = NodeId::new("third").unwrap();
    assert_eq!(document.canvases[&canvas].nodes[&third].rect, target_rect);
    assert_eq!(
        document.placements().unwrap()[&p("b")],
        Placement::Canvas {
            canvas,
            node: third,
            stack: d("third-tabs"),
            index: 0,
        }
    );
}

#[test]
fn a_closed_canvas_comes_back_with_its_terminal_record() {
    let mut document = canvas_document();
    apply(
        &mut document,
        vec![Operation::ReplacePanel {
            id: p("b"),
            panel: panel(PanelKind::Terminal),
        }],
    );
    let before = document.clone();
    apply(
        &mut document,
        vec![Operation::RemovePanel { id: p("owner") }],
    );
    let closure = before.stateless_closure(&document).unwrap();
    let restore = Operation::CompareStatelessClosure {
        closure: Box::new(closure),
        reopen: true,
    };
    apply(&mut document, vec![restore]);
    assert_eq!(document, before);
}

#[test]
fn undo_brings_a_panel_of_a_discarded_worktree_back_in_the_main_checkout() {
    let mut document = two_panels();
    let id = WorktreeId::new("checkout").unwrap();
    let worktree = Worktree {
        path: "/runtime-machine/checkout".into(),
        color: "blue".into(),
        label: None,
        pr_number: None,
        status: WorktreeStatus::Ready,
    };
    apply(
        &mut document,
        vec![
            Operation::SetWorktree {
                id: id.clone(),
                worktree,
            },
            Operation::SetPanelWorktree {
                id: p("a"),
                worktree: Some(id.clone()),
            },
        ],
    );
    let before = document.clone();
    apply(&mut document, vec![Operation::RemovePanel { id: p("a") }]);
    let reopen = || Operation::CompareStatelessClosure {
        closure: Box::new(before.stateless_closure(&document).unwrap()),
        reopen: true,
    };
    let mut undone = document.clone();
    apply(&mut undone, vec![reopen()]);
    assert_eq!(undone.panels, before.panels);

    let mut discarded = document.clone();
    apply(&mut discarded, vec![Operation::RemoveWorktree { id }]);
    apply(&mut discarded, vec![reopen()]);
    let mut expected = before.clone();
    expected.worktrees.clear();
    expected.panels.get_mut(&p("a")).unwrap().worktree = None;
    assert_eq!(discarded, expected);
}

#[test]
fn undo_brings_a_canvas_back_after_a_worktree_of_one_of_its_panels_was_discarded() {
    let mut document = canvas_document();
    let id = WorktreeId::new("checkout").unwrap();
    let worktree = Worktree {
        path: "/runtime-machine/checkout".into(),
        color: "blue".into(),
        label: None,
        pr_number: None,
        status: WorktreeStatus::Ready,
    };
    let bind = Operation::SetPanelWorktree {
        id: p("b"),
        worktree: Some(id.clone()),
    };
    apply(
        &mut document,
        vec![
            Operation::SetWorktree {
                id: id.clone(),
                worktree,
            },
            bind,
        ],
    );
    let before = document.clone();
    apply(
        &mut document,
        vec![Operation::RemovePanel { id: p("owner") }],
    );
    let closure = Box::new(before.stateless_closure(&document).unwrap());
    apply(&mut document, vec![Operation::RemoveWorktree { id }]);
    apply(
        &mut document,
        vec![Operation::CompareStatelessClosure {
            closure,
            reopen: true,
        }],
    );
    let mut expected = before;
    expected.worktrees.clear();
    expected.panels.get_mut(&p("b")).unwrap().worktree = None;
    assert_eq!(document, expected);
}

#[test]
fn conditional_relation_restore_skips_a_removed_endpoint() {
    let mut document = canvas_document();
    let id = RelationId::new("relation").unwrap();
    let original = document.relations[&id].clone();
    apply(
        &mut document,
        vec![Operation::RemovePanel { id: p("external") }],
    );
    apply(
        &mut document,
        vec![Operation::CompareRelation {
            id,
            expected: None,
            replacement: Some(Box::new(original)),
        }],
    );
    assert!(document.relations.is_empty());
}

#[test]
fn placement_inverse_keeps_peer_geometry_on_a_surviving_canvas_node() {
    let mut document = canvas_document();
    let before = document.clone();
    apply(
        &mut document,
        vec![Operation::MovePanel {
            id: p("a"),
            target: PlacementTarget::window(WindowId::new("detached").unwrap()),
        }],
    );
    let inverse = document.panel_placement_inverse(&before, &p("a")).unwrap();
    let canvas = c("canvas");
    let node = NodeId::new("node").unwrap();
    let peer_rect = Rect { x: 212.0, ..rect() };
    apply(
        &mut document,
        vec![Operation::SetNodeRect {
            canvas: canvas.clone(),
            node: node.clone(),
            rect: peer_rect,
        }],
    );
    apply(&mut document, vec![inverse]);
    assert_eq!(document.placements().unwrap(), before.placements().unwrap());
    assert_eq!(document.canvases[&canvas].nodes[&node].rect, peer_rect);
    assert_eq!(document.relations, before.relations);
}

#[test]
fn conditional_panel_placement_cannot_reorder_unselected_panels() {
    let mut document = two_panels();
    apply(&mut document, vec![create("c", window())]);
    let original = document.clone();
    let window = WindowId::main();
    let operation = Operation::ComparePanelPlacement {
        id: p("a"),
        roots: vec![PlacementRootChange::Window {
            expected: document.window_panels(&window).to_vec(),
            replacement: vec![p("c"), p("b"), p("a")],
            window,
        }],
    };
    assert!(matches!(
        document.apply_batch(&batch(vec![operation]), |_| Ok(())),
        Err(DocumentError::InvalidOperation(_))
    ));
    assert_eq!(document, original);
}

#[test]
fn stable_identifiers_and_document_round_trip_without_persisted_placement_indexes() {
    for invalid in ["", ".", "..", "../escape", "a/b", "a b", "é"] {
        assert!(PanelId::new(invalid).is_err());
    }
    assert!(serde_json::from_str::<PanelId>(r#""../escape""#).is_err());
    let document = canvas_document();
    let json = serde_json::to_value(&document).unwrap();
    assert!(json.get("placements").is_none());
    let restored: Document = serde_json::from_value(json).unwrap();
    assert_eq!(restored, document);
    assert_eq!(
        restored.placements().unwrap()[&p("a")],
        Placement::Canvas {
            canvas: c("canvas"),
            node: NodeId::new("node").unwrap(),
            stack: d("node-stack"),
            index: 0
        }
    );
    assert_eq!(
        serde_json::to_value(&Document::default().windows).unwrap(),
        serde_json::json!({"main": {"panels": []}})
    );
    let target = PlacementTarget::Split {
        stack: d("source"),
        new_stack: d("destination"),
        split: d("split"),
        axis: Axis::Horizontal,
        ratio: 0.5,
        before: false,
    };
    let json = serde_json::to_value(&target).unwrap();
    assert!(json.get("newStack").is_some());
    assert!(json.get("new_stack").is_none());
    assert_eq!(
        serde_json::from_value::<PlacementTarget>(json).unwrap(),
        target
    );
}

#[test]
fn moving_and_reordering_preserve_records_and_normalize_empty_windows() {
    let mut document = two_panels();
    let records = document.panels.clone();
    apply(
        &mut document,
        vec![Operation::MovePanel {
            id: p("b"),
            target: first(),
        }],
    );
    assert_eq!(
        document.placements().unwrap()[&p("b")],
        Placement::Window {
            window: WindowId::main(),
            index: 0
        }
    );
    apply(
        &mut document,
        vec![Operation::MovePanel {
            id: p("b"),
            target: after("a"),
        }],
    );
    assert_eq!(document.window_panels(&WindowId::main()), [p("a"), p("b")]);
    apply(
        &mut document,
        vec![Operation::MovePanel {
            id: p("a"),
            target: PlacementTarget::window(WindowId::new("detached").unwrap()),
        }],
    );
    apply(
        &mut document,
        vec![Operation::MovePanel {
            id: p("b"),
            target: PlacementTarget::window(WindowId::new("detached").unwrap()),
        }],
    );
    assert!(document.window_panels(&WindowId::main()).is_empty());
    apply(
        &mut document,
        vec![
            Operation::MovePanel {
                id: p("a"),
                target: window(),
            },
            Operation::MovePanel {
                id: p("b"),
                target: window(),
            },
        ],
    );
    assert_eq!(document.windows.len(), 1);
    assert_eq!(document.panels, records);
}

#[test]
fn split_collapses_to_the_surviving_stack_when_a_panel_leaves() {
    let mut document = docked("original", &["a"]);
    apply(
        &mut document,
        vec![create(
            "b",
            PlacementTarget::Split {
                stack: d("original"),
                new_stack: d("new"),
                split: d("split"),
                axis: Axis::Horizontal,
                ratio: 0.4,
                before: false,
            },
        )],
    );
    apply(&mut document, vec![Operation::RemovePanel { id: p("b") }]);
    assert_eq!(
        docked_node(&document),
        &Dock::Stack {
            id: d("original"),
            panels: vec![p("a")]
        }
    );
}

#[test]
fn collapsing_a_split_merges_new_same_axis_children_and_preserves_weights() {
    let mut document = docked("main-stack", &["a", "b"]);
    let split = |stack, new_stack, split, axis| PlacementTarget::Split {
        stack: d(stack),
        new_stack: d(new_stack),
        split: d(split),
        axis,
        ratio: 0.25,
        before: false,
    };
    apply(
        &mut document,
        vec![
            create("d", split("main-stack", "s2", "h", Axis::Horizontal)),
            create("e", split("s2", "s3", "v", Axis::Vertical)),
            create("f", split("s3", "s4", "h2", Axis::Horizontal)),
        ],
    );
    let move_d = Operation::MovePanel {
        id: p("d"),
        target: tab("main-stack", 2),
    };
    let stack = |id, panels: &[&str]| Dock::Stack {
        id: d(id),
        panels: panels.iter().map(|panel| p(panel)).collect(),
    };

    let mut stored = document.clone();
    let Dock::Split { children, .. } = docked_node_mut(&mut stored) else {
        panic!("expected horizontal split");
    };
    let Dock::Split { axis, .. } = &mut children[1] else {
        panic!("expected nested split");
    };
    // Old documents can contain same-axis nesting. A move in its sibling
    // stack should preserve that stored structure.
    *axis = Axis::Horizontal;
    let original_nested = children[1].clone();
    apply(
        &mut stored,
        vec![Operation::MovePanel {
            id: p("b"),
            target: tab("main-stack", 0),
        }],
    );
    assert_eq!(
        docked_node(&stored),
        &Dock::Split {
            id: d("h"),
            axis: Axis::Horizontal,
            ratios: vec![0.25, 0.75],
            children: vec![stack("main-stack", &["b", "a"]), original_nested],
        }
    );

    let mut narrow = document.clone();
    let lowest_positive = f64::from_bits(1);
    let Dock::Split { ratios, .. } = docked_node_mut(&mut narrow) else {
        panic!("expected horizontal split");
    };
    *ratios = vec![1.0, lowest_positive];
    apply(&mut narrow, vec![move_d.clone()]);
    let Dock::Split {
        children, ratios, ..
    } = docked_node(&narrow)
    else {
        panic!("expected horizontal split");
    };
    assert_eq!(ratios, &[1.0, lowest_positive]);
    assert!(matches!(&children[1], Dock::Split { id, .. } if *id == d("h2")));

    let before_move = document.clone();
    apply(&mut document, vec![move_d]);
    assert_eq!(
        docked_node(&document),
        &Dock::Split {
            id: d("h"),
            axis: Axis::Horizontal,
            ratios: vec![0.25, 0.1875, 0.5625],
            children: vec![
                stack("main-stack", &["a", "b", "d"]),
                stack("s3", &["e"]),
                stack("s4", &["f"])
            ],
        }
    );
    let inverse = document
        .panel_placement_inverse(&before_move, &p("d"))
        .unwrap();
    apply(&mut document, vec![inverse]);
    assert_eq!(document, before_move);
}

#[test]
fn moving_beside_a_split_follows_its_collapse_during_the_move() {
    let split = |anchor, new_stack, split, axis| PlacementTarget::Split {
        stack: d(anchor),
        new_stack: d(new_stack),
        split: d(split),
        axis,
        ratio: 0.5,
        before: false,
    };
    let mut document = docked("main-stack", &["a", "b"]);
    apply(
        &mut document,
        vec![
            create("c", tab("main-stack", 2)),
            create(
                "d",
                split("main-stack", "s2", "horizontal", Axis::Horizontal),
            ),
        ],
    );
    let mut nested = document.clone();
    apply(
        &mut document,
        vec![Operation::MovePanel {
            id: p("d"),
            target: split("horizontal", "s3", "vertical", Axis::Vertical),
        }],
    );
    let stack = |id, panels: &[&str]| Dock::Stack {
        id: d(id),
        panels: panels.iter().map(|panel| p(panel)).collect(),
    };
    assert_eq!(
        docked_node(&document),
        &Dock::Split {
            id: d("vertical"),
            axis: Axis::Vertical,
            ratios: vec![0.5, 0.5],
            children: vec![stack("main-stack", &["a", "b", "c"]), stack("s3", &["d"])],
        }
    );

    apply(
        &mut nested,
        vec![
            create("e", split("s2", "s3", "nested", Axis::Vertical)),
            create("f", split("s3", "s4", "inner", Axis::Horizontal)),
            Operation::MovePanel {
                id: p("d"),
                target: split("nested", "s5", "outer", Axis::Vertical),
            },
        ],
    );
    assert_eq!(
        docked_node(&nested),
        &Dock::Split {
            id: d("outer"),
            axis: Axis::Vertical,
            ratios: vec![0.5, 0.5],
            children: vec![
                Dock::Split {
                    id: d("horizontal"),
                    axis: Axis::Horizontal,
                    ratios: vec![0.5, 0.25, 0.25],
                    children: vec![
                        stack("main-stack", &["a", "b", "c"]),
                        stack("s3", &["e"]),
                        stack("s4", &["f"]),
                    ],
                },
                stack("s5", &["d"]),
            ],
        }
    );
    let before = nested.clone();
    assert!(
        nested
            .apply_batch(
                &batch(vec![Operation::MovePanel {
                    id: p("d"),
                    target: split("nested", "s6", "rejected", Axis::Vertical),
                }]),
                |_| Ok(())
            )
            .is_err()
    );
    assert_eq!(nested, before);
}

#[test]
fn repeated_title_and_node_geometry_changes_use_the_last_value() {
    let mut document = canvas_document();
    let canvas = c("canvas");
    let node = NodeId::new("node").unwrap();
    let second = NodeId::new("second").unwrap();
    apply(
        &mut document,
        vec![create(
            "other",
            PlacementTarget::CanvasNode {
                canvas: canvas.clone(),
                node: second.clone(),
                stack: d("second-stack"),
                rect: rect(),
            },
        )],
    );
    let resized = Rect {
        x: 15.0,
        y: 67.0,
        width: 320.0,
        height: 200.0,
    };
    let set_rect =
        |canvas: CanvasId, node: NodeId, rect| Operation::SetNodeRect { canvas, node, rect };
    apply(
        &mut document,
        vec![
            Operation::SetTitle {
                id: p("a"),
                title: "first".into(),
            },
            set_rect(canvas.clone(), node.clone(), rect()),
            Operation::SetTitle {
                id: p("a"),
                title: "last".into(),
            },
            set_rect(canvas.clone(), node.clone(), resized),
            set_rect(
                canvas.clone(),
                second.clone(),
                Rect {
                    x: 500.0,
                    ..resized
                },
            ),
        ],
    );
    assert_eq!(document.panels[&p("a")].title, "last");
    assert_eq!(document.canvases[&canvas].nodes[&node].rect, resized);
    assert_eq!(
        document.canvases[&canvas].nodes[&second].rect,
        Rect {
            x: 500.0,
            ..resized
        }
    );
    let before = document.clone();
    for invalid in [
        set_rect(canvas.clone(), NodeId::new("missing").unwrap(), rect()),
        set_rect(c("missing"), node.clone(), rect()),
        set_rect(
            canvas.clone(),
            node.clone(),
            Rect {
                width: -1.0,
                ..rect()
            },
        ),
    ] {
        assert!(
            document
                .apply_batch(
                    &batch(vec![
                        set_rect(canvas.clone(), node.clone(), rect()),
                        invalid
                    ]),
                    |_| Ok(()),
                )
                .is_err()
        );
        assert_eq!(document, before);
    }
}

#[test]
fn unknown_operation_kinds_and_unknown_or_malformed_panel_records_are_rejected() {
    let valid = serde_json::to_value(create("a", window())).unwrap();
    let mut unknown = valid.clone();
    unknown["kind"] = serde_json::json!("dropTable");
    assert!(serde_json::from_value::<Operation>(unknown).is_err());

    let mut retired_kind = valid.clone();
    retired_kind["panel"]["kind"] = serde_json::json!("agent");
    assert!(serde_json::from_value::<Operation>(retired_kind).is_err());
    let mut missing_fields = valid.clone();
    missing_fields["panel"]
        .as_object_mut()
        .unwrap()
        .remove("fields");
    assert!(serde_json::from_value::<Operation>(missing_fields).is_err());
    let mut unknown_field = valid.clone();
    unknown_field["panel"]["extra"] = serde_json::json!(1);
    assert!(serde_json::from_value::<Operation>(unknown_field).is_err());
    let mut invalid_canvas = valid;
    invalid_canvas["panel"]["canvas"] = serde_json::json!("");
    assert!(serde_json::from_value::<Operation>(invalid_canvas).is_err());

    let mut document = canvas_document();
    let before = document.clone();
    let invalid = create(
        "new",
        PlacementTarget::CanvasNode {
            canvas: c("canvas"),
            node: NodeId::new("new-node").unwrap(),
            stack: d("new-stack"),
            rect: Rect {
                width: 0.0,
                ..rect()
            },
        },
    );
    assert!(
        document
            .apply_batch(&batch(vec![invalid]), |_| Ok(()))
            .is_err()
    );
    assert_eq!(document, before);
}

#[test]
fn creating_a_panel_cannot_reuse_panel_or_dock_ids() {
    let mut document = docked("main-stack", &["a", "b"]);
    let original = document.clone();
    let conflicting_stack = PlacementTarget::Split {
        stack: d("main-stack"),
        new_stack: d("main-stack"),
        split: d("new-split"),
        axis: Axis::Horizontal,
        ratio: 0.5,
        before: true,
    };
    for operation in [
        create("a", tab("main-stack", 2)),
        create("new", conflicting_stack),
    ] {
        assert!(
            document
                .apply_batch(&batch(vec![operation]), |_| Ok(()))
                .is_err()
        );
        assert_eq!(document, original);
    }
}

#[test]
fn a_failed_batch_or_resource_guard_leaves_the_original_document_unchanged() {
    let mut document = two_panels();
    let original = document.clone();
    let detached = WindowId::new("detached").unwrap();
    let moved = |id| Operation::MovePanel {
        id: p(id),
        target: PlacementTarget::window(detached.clone()),
    };
    let mut good = original.clone();
    apply(&mut good, vec![create("new", window()), moved("new")]);
    assert_eq!(
        good.placements().unwrap()[&p("new")],
        Placement::Window {
            window: detached,
            index: 0,
        }
    );
    let mut guard_called = false;
    let result = document.apply_batch(
        &batch(vec![
            Operation::SetTitle {
                id: p("a"),
                title: "changed".into(),
            },
            Operation::MovePanel {
                id: p("b"),
                target: tab("missing", 0),
            },
        ]),
        |_| {
            guard_called = true;
            Ok(())
        },
    );
    assert!(result.is_err());
    assert!(!guard_called);
    assert_eq!(document, original);
    assert_eq!(
        document.apply_batch(
            &batch(vec![Operation::SetTitle {
                id: p("a"),
                title: "changed".into()
            }]),
            |_| Err(DocumentError::GuardRejected)
        ),
        Err(DocumentError::GuardRejected)
    );
    assert_eq!(document, original);
}

#[test]
fn canvas_removal_guards_the_complete_removal_set_and_prunes_relations() {
    let mut document = canvas_document();
    let original = document.clone();
    let removed = BTreeSet::from([p("owner"), p("a"), p("b")]);
    let mut change = batch(vec![Operation::RemovePanel { id: p("owner") }]);
    change.discard.insert(p("a"), cate_model::Discard::Anything);
    assert_eq!(
        document.apply_batch(&change, |change| {
            assert_eq!(change.removed, &removed);
            assert_eq!(change.before, &original);
            assert!(!change.after.panels.contains_key(&p("owner")));
            if ![p("a"), p("b")]
                .iter()
                .all(|id| change.discard.contains_key(id))
            {
                return Err(DocumentError::GuardRejected);
            }
            Ok(())
        }),
        Err(DocumentError::GuardRejected)
    );
    assert_eq!(document, original);
    change.discard.insert(p("b"), cate_model::Discard::Anything);
    assert_eq!(document.apply_batch(&change, |_| Ok(())).unwrap(), removed);
    assert_eq!(document.panels.len(), 1);
    assert!(document.panels.contains_key(&p("external")));
    assert!(document.canvases.is_empty());
    assert!(document.relations.is_empty());
    assert!(document.window_panels(&WindowId::main()).is_empty());
    document.validate().unwrap();
}

#[test]
fn nesting_canvas_panels_or_committing_invalid_geometry_is_rejected_atomically() {
    let mut document = canvas_document();
    let original = document.clone();
    let mut nested = panel(PanelKind::Canvas);
    nested.canvas = Some(c("nested"));
    assert!(
        document
            .apply_batch(
                &batch(vec![Operation::CreatePanel {
                    id: p("nested"),
                    panel: nested,
                    target: tab("node-stack", 1)
                }]),
                |_| Ok(())
            )
            .is_err()
    );
    assert_eq!(document, original);
    for width in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        assert!(
            document
                .apply_batch(
                    &batch(vec![Operation::SetNodeRect {
                        canvas: c("canvas"),
                        node: NodeId::new("node").unwrap(),
                        rect: Rect { width, ..rect() }
                    }]),
                    |_| Ok(())
                )
                .is_err()
        );
        assert_eq!(document, original);
    }
}

#[test]
fn removing_the_last_canvas_node_panel_removes_its_empty_mini_dock() {
    let mut document = canvas_document();
    apply(
        &mut document,
        vec![
            Operation::RemovePanel { id: p("a") },
            Operation::RemovePanel { id: p("b") },
        ],
    );
    assert!(document.canvases[&c("canvas")].nodes.is_empty());
    assert!(document.panels.contains_key(&p("owner")));
}

#[test]
fn worktree_references_must_be_valid_at_the_atomic_commit_boundary() {
    let mut document = two_panels();
    let id = WorktreeId::new("checkout").unwrap();
    let worktree = Worktree {
        path: "/runtime-machine/checkout".into(),
        color: "blue".into(),
        label: None,
        pr_number: Some(12),
        status: WorktreeStatus::Ready,
    };
    apply(
        &mut document,
        vec![
            Operation::SetWorktree {
                id: id.clone(),
                worktree,
            },
            Operation::SetPanelWorktree {
                id: p("a"),
                worktree: Some(id.clone()),
            },
        ],
    );
    let original = document.clone();
    assert!(
        document
            .apply_batch(
                &batch(vec![Operation::RemoveWorktree { id: id.clone() }]),
                |_| Ok(())
            )
            .is_err()
    );
    assert_eq!(document, original);
    apply(
        &mut document,
        vec![
            Operation::RemoveWorktree { id },
            Operation::SetPanelWorktree {
                id: p("a"),
                worktree: None,
            },
        ],
    );
    assert!(document.worktrees.is_empty());
}

#[test]
fn corrupted_placement_or_ownership_is_detected_before_mutation() {
    let mut document = two_panels();
    document.windows.insert(
        WindowId::new("duplicate").unwrap(),
        Window {
            panels: vec![p("a")],
        },
    );
    assert!(document.validate().is_err());
    assert!(document.placements().is_err());
    assert!(
        document
            .apply_batch(
                &batch(vec![Operation::SetTitle {
                    id: p("a"),
                    title: "title".into()
                }]),
                |_| panic!("guard must not see corrupt state")
            )
            .is_err()
    );
    let mut document = Document::default();
    document.canvases.insert(c("orphan"), Canvas::default());
    assert!(document.validate().is_err());
    let mut document = Document::default();
    document.windows.remove(&WindowId::main());
    assert!(document.validate().is_err());
}

#[test]
fn remove_then_recreate_cannot_bypass_a_dirty_session_guard() {
    let mut document = two_panels();
    let original = document.clone();
    assert!(
        document
            .apply_batch(
                &batch(vec![
                    Operation::RemovePanel { id: p("a") },
                    create("a", window())
                ]),
                |_| panic!("ID reuse must fail before guard")
            )
            .is_err()
    );
    assert_eq!(document, original);
}

#[test]
fn same_axis_splits_form_a_multi_child_dock_and_renormalize_after_removal() {
    let mut document = docked("a-stack", &["a"]);
    let split = |id: &str, stack: &str, new: &str, split_id: &str| {
        create(
            id,
            PlacementTarget::Split {
                stack: d(stack),
                new_stack: d(new),
                split: d(split_id),
                axis: Axis::Horizontal,
                ratio: 0.5,
                before: false,
            },
        )
    };
    apply(
        &mut document,
        vec![
            split("b", "a-stack", "b-stack", "root"),
            split("c", "b-stack", "c-stack", "unused-wrapper"),
        ],
    );
    match docked_node(&document) {
        Dock::Split {
            id,
            children,
            ratios,
            ..
        } => {
            assert_eq!(id, &d("root"));
            assert_eq!(children.len(), 3);
            // Same-direction splits make every sibling equal, like legacy.
            assert_eq!(ratios, &[1.0 / 3.0; 3]);
            assert!(
                children
                    .iter()
                    .all(|child| matches!(child, Dock::Stack { .. }))
            );
        }
        other => panic!("expected three-way split: {other:?}"),
    }
    apply(&mut document, vec![Operation::RemovePanel { id: p("a") }]);
    assert!(
        matches!(docked_node(&document), Dock::Split { children, ratios, .. } if children.len() == 2 && ratios == &[0.5, 0.5])
    );
    apply(&mut document, vec![Operation::RemovePanel { id: p("b") }]);
    assert_eq!(
        docked_node(&document),
        &Dock::Stack {
            id: d("c-stack"),
            panels: vec![p("c")]
        }
    );
}

#[test]
fn single_tab_reorder_is_a_no_op_and_invalid_split_ratios_roll_back() {
    let mut document = docked("stack", &["a"]);
    let original = document.clone();
    apply(
        &mut document,
        vec![Operation::MovePanel {
            id: p("a"),
            target: tab("stack", 0),
        }],
    );
    assert_eq!(document, original);
    for ratio in [0.0, 1.0, f64::NAN, f64::INFINITY] {
        assert!(
            document
                .apply_batch(
                    &batch(vec![create(
                        "b",
                        PlacementTarget::Split {
                            stack: d("stack"),
                            new_stack: d("new"),
                            split: d("split"),
                            axis: Axis::Vertical,
                            ratio,
                            before: true
                        }
                    )]),
                    |_| Ok(())
                )
                .is_err()
        );
        assert_eq!(document, original);
    }
}

#[test]
fn splitting_beside_a_panels_own_singleton_stack_is_a_no_op() {
    let mut document = canvas_document();
    apply(&mut document, vec![Operation::RemovePanel { id: p("b") }]);
    let original = document.clone();
    let move_beside_self = |ratio| Operation::MovePanel {
        id: p("a"),
        target: PlacementTarget::Split {
            stack: d("node-stack"),
            new_stack: d("unused-stack"),
            split: d("unused-split"),
            axis: Axis::Vertical,
            ratio,
            before: true,
        },
    };
    apply(&mut document, vec![move_beside_self(0.5)]);
    assert_eq!(document, original);
    assert_eq!(
        document.apply_batch(&batch(vec![move_beside_self(f64::NAN)]), |_| Ok(())),
        Err(DocumentError::InvalidOperation(
            "split ratio must be between zero and one"
        ))
    );
    assert_eq!(document, original);
}

#[test]
fn oversized_batches_and_deep_docks_fail_before_guards_or_mutation() {
    let mut document = two_panels();
    let original = document.clone();
    let operation = Operation::SetTitle {
        id: p("a"),
        title: "changed".into(),
    };
    assert!(
        document
            .apply_batch(&batch(vec![operation; 257]), |_| panic!(
                "guard must not see an oversized batch"
            ))
            .is_err()
    );
    assert_eq!(document, original);
    let mut document = docked("s0", &["p0"]);
    let mut dock = Dock::Stack {
        id: d("s0"),
        panels: vec![p("p0")],
    };
    for index in 1..=64 {
        let panel_id = p(&format!("p{index}"));
        document
            .panels
            .insert(panel_id.clone(), panel(PanelKind::Editor));
        dock = Dock::Split {
            id: d(&format!("split{index}")),
            axis: Axis::Horizontal,
            ratios: vec![0.5, 0.5],
            children: vec![
                dock,
                Dock::Stack {
                    id: d(&format!("s{index}")),
                    panels: vec![panel_id],
                },
            ],
        };
    }
    assert!(!dock.is_valid());
    *docked_node_mut(&mut document) = dock;
    assert!(document.validate().is_err());
}

#[test]
fn replacement_keeps_identity_placement_and_edges_and_exposes_whole_resource_retirement() {
    let mut document = canvas_document();
    document.panels.get_mut(&p("external")).unwrap().kind = PanelKind::Terminal;
    let placements = document.placements().unwrap();
    let relations = document.relations.clone();
    let mut replacement = panel(PanelKind::Browser);
    replacement.title = "replacement".into();
    let mut changes = batch(vec![
        Operation::ReplacePanel {
            id: p("a"),
            panel: replacement.clone(),
        },
        Operation::RemovePanel { id: p("b") },
    ]);
    let before = document.clone();
    let inspect = |change: Change<'_>| {
        assert_eq!(change.removed, &BTreeSet::from([p("b")]));
        assert_eq!(change.replaced, &BTreeSet::from([p("a")]));
        if [p("a"), p("b")]
            .iter()
            .all(|id| change.discard.contains_key(id))
        {
            Ok(())
        } else {
            Err(DocumentError::GuardRejected)
        }
    };
    assert_eq!(
        document.apply_batch(&changes, inspect),
        Err(DocumentError::GuardRejected)
    );
    assert_eq!(document, before);
    changes.discard = [p("a"), p("b")]
        .map(|id| (id, cate_model::Discard::Anything))
        .into();
    document.apply_batch(&changes, inspect).unwrap();
    assert_eq!(document.panels[&p("a")], replacement);
    assert_eq!(document.placements().unwrap()[&p("a")], placements[&p("a")]);
    // The fixture's edge names a, not the separately removed b.
    assert_eq!(document.relations, relations);
}
#[test]
fn replacement_creates_and_drops_only_empty_canvases_and_rejects_nested_or_aliased_ones() {
    let mut document = two_panels();
    document.panels.get_mut(&p("a")).unwrap().kind = PanelKind::Surface;
    let position = document.placements().unwrap()[&p("a")].clone();
    let mut canvas = panel(PanelKind::Canvas);
    canvas.canvas = Some(c("created"));
    apply(
        &mut document,
        vec![Operation::ReplacePanel {
            id: p("a"),
            panel: canvas.clone(),
        }],
    );
    assert!(document.canvases[&c("created")].nodes.is_empty());
    assert_eq!(document.placements().unwrap()[&p("a")], position);
    apply(
        &mut document,
        vec![Operation::ReplacePanel {
            id: p("a"),
            panel: panel(PanelKind::Surface),
        }],
    );
    assert!(document.canvases.is_empty());
    let mut nested = canvas_document();
    nested.panels.get_mut(&p("a")).unwrap().kind = PanelKind::Surface;
    let before = nested.clone();
    for (id, replacement) in [("owner", panel(PanelKind::Surface)), ("a", canvas.clone())] {
        assert!(
            nested
                .apply_batch(
                    &batch(vec![Operation::ReplacePanel {
                        id: p(id),
                        panel: replacement
                    }]),
                    |_| Ok(())
                )
                .is_err()
        );
        assert_eq!(nested, before);
    }
    canvas.canvas = Some(c("canvas"));
    assert!(
        nested
            .apply_batch(
                &batch(vec![Operation::ReplacePanel {
                    id: p("external"),
                    panel: canvas
                }]),
                |_| Ok(())
            )
            .is_err()
    );
    assert_eq!(nested, before);
}
#[test]
fn replacement_intent_cannot_be_faked_with_discard_or_creation_in_the_same_batch() {
    let mut document = two_panels();
    let before = document.clone();
    let mut changes = batch(vec![Operation::SetTitle {
        id: p("a"),
        title: "different".into(),
    }]);
    changes
        .discard
        .insert(p("a"), cate_model::Discard::Anything);
    assert!(document.apply_batch(&changes, |_| Ok(())).is_err());
    assert_eq!(document, before);
    assert!(
        document
            .apply_batch(
                &batch(vec![
                    create("new", window()),
                    Operation::ReplacePanel {
                        id: p("new"),
                        panel: panel(PanelKind::Surface)
                    }
                ]),
                |_| Ok(())
            )
            .is_err()
    );
    assert_eq!(document, before);
    let changes = batch(vec![
        Operation::ReplacePanel {
            id: p("a"),
            panel: panel(PanelKind::Surface),
        },
        Operation::RemovePanel { id: p("a") },
    ]);
    document
        .apply_batch(&changes, |change| {
            assert!(change.replaced.is_empty());
            assert_eq!(change.removed, &BTreeSet::from([p("a")]));
            Ok(())
        })
        .unwrap();
}

fn split_document() -> Document {
    let mut document = docked("left", &["a"]);
    apply(
        &mut document,
        vec![create(
            "b",
            PlacementTarget::Split {
                stack: d("left"),
                new_stack: d("right"),
                split: d("root"),
                axis: Axis::Horizontal,
                ratio: 0.5,
                before: false,
            },
        )],
    );
    document
}
fn weights(document: &Document, id: &str) -> Vec<f64> {
    document.split_layout(&d(id)).unwrap().ratios
}
fn assert_weights(actual: &[f64], expected: &[f64]) {
    assert_eq!(actual.len(), expected.len());
    for (a, b) in actual.iter().zip(expected) {
        assert!((a - b).abs() < 1e-12, "{actual:?} != {expected:?}");
    }
}
#[test]
fn split_resizing_normalizes_large_and_small_weights_without_changing_structure() {
    let mut document = split_document();
    let placements = document.placements().unwrap();
    for (values, expected) in [
        (vec![3.0, 1.0], vec![0.75, 0.25]),
        (vec![f64::MAX, f64::MAX], vec![0.5, 0.5]),
        (
            vec![f64::MIN_POSITIVE, f64::MIN_POSITIVE * 2.0],
            vec![1.0 / 3.0, 2.0 / 3.0],
        ),
    ] {
        apply(
            &mut document,
            vec![Operation::SetSplitRatios {
                split: d("root"),
                ratios: values,
            }],
        );
        assert_weights(&weights(&document, "root"), &expected);
        assert_eq!(document.placements().unwrap(), placements);
    }
    let mut canvas = canvas_document();
    apply(
        &mut canvas,
        vec![
            create(
                "third",
                PlacementTarget::Split {
                    stack: d("node-stack"),
                    new_stack: d("other"),
                    split: d("mini"),
                    axis: Axis::Vertical,
                    ratio: 0.5,
                    before: false,
                },
            ),
            Operation::SetSplitRatios {
                split: d("mini"),
                ratios: vec![1.0, 4.0],
            },
        ],
    );
    assert_weights(&weights(&canvas, "mini"), &[0.2, 0.8]);
}
#[test]
fn invalid_split_resizes_roll_back_before_resource_guards() {
    let mut document = split_document();
    let original = document.clone();
    for (split, ratios) in [
        ("missing", vec![1.0, 1.0]),
        ("left", vec![1.0, 1.0]),
        ("root", vec![1.0]),
        ("root", vec![1.0, 1.0, 1.0]),
        ("root", vec![0.0, 1.0]),
        ("root", vec![-1.0, 1.0]),
        ("root", vec![f64::NAN, 1.0]),
        ("root", vec![f64::INFINITY, 1.0]),
        ("root", vec![f64::from_bits(1), f64::MAX]),
    ] {
        let mut checked = false;
        assert!(
            document
                .apply_batch(
                    &batch(vec![Operation::SetSplitRatios {
                        split: d(split),
                        ratios
                    }]),
                    |_| {
                        checked = true;
                        Ok(())
                    }
                )
                .is_err()
        );
        assert!(!checked);
        assert_eq!(document, original);
    }
}
#[test]
fn splitting_whole_groups_equalizes_same_axis_siblings_and_reuses_matching_axis_ids() {
    let mut document = split_document();
    apply(
        &mut document,
        vec![
            Operation::SetSplitRatios {
                split: d("root"),
                ratios: vec![3.0, 1.0],
            },
            create(
                "c",
                PlacementTarget::Split {
                    stack: d("root"),
                    new_stack: d("third"),
                    split: d("unused"),
                    axis: Axis::Horizontal,
                    ratio: 0.8,
                    before: false,
                },
            ),
        ],
    );
    // Same-direction splits make every sibling equal, like legacy.
    assert_weights(&weights(&document, "root"), &[1.0 / 3.0; 3]);
    apply(
        &mut document,
        vec![create(
            "tiny",
            PlacementTarget::Split {
                stack: d("root"),
                new_stack: d("tiny"),
                split: d("unused"),
                axis: Axis::Horizontal,
                ratio: 1e-20,
                before: true,
            },
        )],
    );
    assert_weights(&weights(&document, "root"), &[0.25; 4]);
    apply(
        &mut document,
        vec![create(
            "d",
            PlacementTarget::Split {
                stack: d("root"),
                new_stack: d("bottom"),
                split: d("outer"),
                axis: Axis::Vertical,
                ratio: 0.7,
                before: false,
            },
        )],
    );
    assert_weights(&weights(&document, "outer"), &[0.7, 0.3]);
    let inner = weights(&document, "root");
    apply(
        &mut document,
        vec![create(
            "e",
            PlacementTarget::Split {
                stack: d("root"),
                new_stack: d("above"),
                split: d("unused"),
                axis: Axis::Vertical,
                ratio: 0.25,
                before: true,
            },
        )],
    );
    assert_weights(&weights(&document, "outer"), &[1.0 / 3.0; 3]);
    assert_eq!(weights(&document, "root"), inner);
}
#[test]
fn close_window_guards_all_contents_including_canvas_children_and_prunes_edges() {
    let mut document = canvas_document();
    apply(
        &mut document,
        vec![Operation::MovePanel {
            id: p("owner"),
            target: PlacementTarget::window(WindowId::new("closing").unwrap()),
        }],
    );
    let original = document.clone();
    let mut close = batch(vec![Operation::CloseWindow {
        window: WindowId::new("closing").unwrap(),
    }]);
    let check = |change: Change<'_>| {
        assert_eq!(
            change.removed,
            &BTreeSet::from([p("owner"), p("a"), p("b")])
        );
        assert!(change.replaced.is_empty());
        if [p("a"), p("b")]
            .iter()
            .all(|id| change.discard.contains_key(id))
        {
            Ok(())
        } else {
            Err(DocumentError::GuardRejected)
        }
    };
    assert_eq!(
        document.apply_batch(&close, check),
        Err(DocumentError::GuardRejected)
    );
    assert_eq!(document, original);
    close.discard = [p("a"), p("b")]
        .map(|id| (id, cate_model::Discard::Anything))
        .into();
    document.apply_batch(&close, check).unwrap();
    assert!(
        !document
            .windows
            .contains_key(&WindowId::new("closing").unwrap())
    );
    assert!(document.canvases.is_empty());
    assert!(document.relations.is_empty());
    assert_eq!(
        document.panels.keys().collect::<Vec<_>>(),
        vec![&p("external")]
    );
    let after = document.clone();
    for window in [WindowId::main(), WindowId::new("closing").unwrap()] {
        assert!(
            document
                .apply_batch(&batch(vec![Operation::CloseWindow { window }]), |_| Ok(()))
                .is_err()
        );
        assert_eq!(document, after);
    }
}

#[test]
fn same_axis_splits_ignore_the_requested_ratio_and_share_space_equally() {
    let mut document = split_document();
    apply(
        &mut document,
        vec![create(
            "c",
            PlacementTarget::Split {
                stack: d("left"),
                new_stack: d("third"),
                split: d("unused"),
                axis: Axis::Horizontal,
                ratio: 1e-20,
                before: false,
            },
        )],
    );
    assert_weights(&weights(&document, "root"), &[1.0 / 3.0; 3]);
    apply(
        &mut document,
        vec![create(
            "d",
            PlacementTarget::Split {
                stack: d("right"),
                new_stack: d("fourth"),
                split: d("unused"),
                axis: Axis::Horizontal,
                ratio: 1e-20,
                before: true,
            },
        )],
    );
    assert_weights(&weights(&document, "root"), &[0.25; 4]);
}

#[test]
fn explicit_inner_group_keeps_its_identity_inside_a_same_axis_ancestor() {
    let mut document = split_document();
    apply(
        &mut document,
        vec![create(
            "c",
            PlacementTarget::Split {
                stack: d("root"),
                new_stack: d("bottom"),
                split: d("outer"),
                axis: Axis::Vertical,
                ratio: 0.3,
                before: false,
            },
        )],
    );
    // A valid restored tree may contain adjacent groups on the same axis.
    let Dock::Split { axis, .. } = docked_node_mut(&mut document) else {
        panic!("expected outer split")
    };
    *axis = Axis::Horizontal;
    document.validate().unwrap();
    apply(
        &mut document,
        vec![create(
            "d",
            PlacementTarget::Split {
                stack: d("root"),
                new_stack: d("fourth"),
                split: d("unused"),
                axis: Axis::Horizontal,
                ratio: 0.8,
                before: false,
            },
        )],
    );
    assert_weights(&weights(&document, "outer"), &[0.3, 0.7]);
    assert_weights(&weights(&document, "root"), &[1.0 / 3.0; 3]);
}

#[test]
fn a_batch_that_discards_nothing_keeps_its_wire_form() {
    let saved = r#"{"operations":[],"discard":[]}"#;
    let mut batch: Batch = serde_json::from_str(saved).unwrap();
    assert!(batch.discard.is_empty());
    assert_eq!(serde_json::to_string(&batch).unwrap(), saved);
    let panel = PanelId::new("editor").unwrap();
    batch.discard.insert(panel, Discard::Work("stamp".into()));
    let wire = serde_json::to_value(&batch).unwrap();
    assert_eq!(
        wire["discard"],
        serde_json::json!([["editor", {"work": "stamp"}]])
    );
    assert_eq!(serde_json::from_value::<Batch>(wire).unwrap(), batch);
    let twice = r#"{"operations":[],"discard":[["editor","anything"],["editor","anything"]]}"#;
    assert!(serde_json::from_str::<Batch>(twice).is_err());
}

#[test]
fn a_window_is_a_list_and_a_panel_joins_it_last_first_or_after_another() {
    let mut document = two_panels();
    let main = WindowId::main();
    let order = |document: &Document| -> Vec<String> {
        document
            .window_panels(&main)
            .iter()
            .map(|id| id.as_str().to_owned())
            .collect()
    };
    apply(
        &mut document,
        vec![
            create("last", window()),
            create("first", first()),
            create("mid", after("a")),
            create("stray", after("gone")),
        ],
    );
    assert_eq!(
        order(&document),
        ["first", "a", "mid", "b", "last", "stray"]
    );
    // Already there: naming only the window, or itself, moves nothing.
    let before = document.clone();
    for target in [window(), after("a")] {
        apply(
            &mut document,
            vec![Operation::MovePanel { id: p("a"), target }],
        );
        assert_eq!(document, before);
    }
    apply(
        &mut document,
        vec![Operation::MovePanel {
            id: p("a"),
            target: after("last"),
        }],
    );
    assert_eq!(
        order(&document),
        ["first", "mid", "b", "last", "a", "stray"]
    );
}

#[test]
fn a_window_target_reads_without_a_place_and_never_carries_a_stack() {
    let read = serde_json::from_value::<PlacementTarget>;
    assert_eq!(
        read(serde_json::json!({"kind": "window", "window": "main"})).unwrap(),
        window()
    );
    assert_eq!(
        read(serde_json::json!({"kind": "window", "window": "main", "place": {"after": "a"}}))
            .unwrap(),
        after("a")
    );
    assert!(read(serde_json::json!({"kind": "window", "window": "main", "stack": "s"})).is_err());
}

#[test]
fn a_stack_or_split_of_a_window_is_no_target_of_an_operation() {
    let mut document = two_panels();
    let before = document.clone();
    assert_eq!(
        document.apply_batch(&batch(vec![create("c", tab("main-stack", 0))]), |_| Ok(())),
        Err(DocumentError::Gone("target stack does not exist"))
    );
    assert_eq!(document, before);
}

#[test]
fn undoing_a_move_between_windows_ignores_what_a_peer_did_to_their_lists() {
    let mut document = two_panels();
    apply(
        &mut document,
        vec![create("c", window()), create("d", window())],
    );
    let before = document.clone();
    let detached = WindowId::new("detached").unwrap();
    apply(
        &mut document,
        vec![Operation::MovePanel {
            id: p("c"),
            target: PlacementTarget::window(detached.clone()),
        }],
    );
    let undo = document.panel_placement_inverse(&before, &p("c")).unwrap();
    let mut alone = document.clone();
    apply(&mut alone, vec![undo.clone()]);
    assert_eq!(alone, before);

    // A peer closed the panel it followed and opened others.
    apply(
        &mut document,
        vec![
            Operation::RemovePanel { id: p("b") },
            create("new", first()),
            create("other", PlacementTarget::window(detached.clone())),
        ],
    );
    let mut undone = document.clone();
    apply(&mut undone, vec![undo.clone()]);
    assert_eq!(
        undone.window_panels(&WindowId::main()),
        [p("new"), p("a"), p("c"), p("d")]
    );
    assert_eq!(undone.window_panels(&detached), [p("other")]);

    // A peer moved the panel on: there is nothing left to undo.
    apply(
        &mut document,
        vec![Operation::MovePanel {
            id: p("c"),
            target: PlacementTarget::window(WindowId::new("elsewhere").unwrap()),
        }],
    );
    let moved = document.clone();
    apply(&mut document, vec![undo]);
    assert_eq!(document, moved);
}
