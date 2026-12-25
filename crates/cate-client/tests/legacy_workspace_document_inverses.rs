use cate_client::{DocumentProjection, LayoutHistoryDirection};
use cate_model::{
    Axis, Batch, CanvasId, CanvasItem, CanvasItemId, CanvasItemPatch, CanvasNote, ClientId, DockId,
    Document, EpochId, NodeId, NoteId, NotePatch, Operation, Panel, PanelId, PanelKind,
    PlacementTarget, Point, Rect, Relation, RelationEnd, RelationId, WindowId, Worktree,
    WorktreeId, WorktreeStatus,
};
use cate_protocol::{DocumentEvent, DocumentSnapshot, OperationKey};
use serde_json::json;

fn panel_id(id: &str) -> PanelId {
    PanelId::new(id).unwrap()
}

fn dock_id(id: &str) -> DockId {
    DockId::new(id).unwrap()
}

fn panel(title: &str, kind: PanelKind) -> Panel {
    Panel {
        title: title.into(),
        kind,
        canvas: None,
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

fn title(panel: &str, value: &str) -> Operation {
    Operation::SetTitle {
        id: panel_id(panel),
        title: value.into(),
    }
}

fn rect(x: f64, y: f64) -> Rect {
    Rect {
        x,
        y,
        width: 400.0,
        height: 300.0,
    }
}

fn geometry(node: &str, x: f64, y: f64) -> Operation {
    Operation::SetNodeRect {
        canvas: CanvasId::new("canvas").unwrap(),
        node: NodeId::new(node).unwrap(),
        rect: rect(x, y),
    }
}

/// Relations carry no label; each named version bends to its own waypoint.
fn relation(name: &str) -> Relation {
    Relation {
        from: panel_id("tab").into(),
        to: panel_id("agent").into(),
        from_side: None,
        to_side: None,
        waypoint: Some(Point {
            x: name.bytes().map(f64::from).sum(),
            y: 1.0,
        }),
    }
}

fn compare_relation(before: &str, after: &str) -> Operation {
    Operation::CompareRelation {
        id: RelationId::new("link").unwrap(),
        expected: Some(Box::new(relation(before))),
        replacement: Some(Box::new(relation(after))),
    }
}

fn note(name: &str, text: &str) -> Operation {
    Operation::AddItem {
        canvas: CanvasId::new("canvas").unwrap(),
        item: CanvasItem::Note {
            id: NoteId::new(name).unwrap(),
            note: CanvasNote {
                rect: rect(20.0, 20.0),
                text: text.into(),
                color: None,
                author: Some("Mac".into()),
            },
        },
    }
}

/// A line from the note "mark" to the agent.
fn from_mark() -> Relation {
    Relation {
        from: RelationEnd::Note {
            id: NoteId::new("mark").unwrap(),
        },
        ..relation("mark")
    }
}

fn worktree(color: &str, status: WorktreeStatus) -> Worktree {
    Worktree {
        path: "/workspace/checkout".into(),
        color: color.into(),
        label: None,
        pr_number: None,
        status,
    }
}

fn fixture() -> DocumentProjection {
    let mut document = Document::default();
    let canvas = CanvasId::new("canvas").unwrap();
    let mut canvas_panel = panel("Canvas", PanelKind::Canvas);
    canvas_panel.canvas = Some(canvas.clone());
    document
        .apply_batch(
            &batch(vec![
                Operation::CreatePanel {
                    id: panel_id("tab"),
                    panel: panel("before", PanelKind::Browser),
                    target: PlacementTarget::window(WindowId::main()),
                },
                Operation::CreatePanel {
                    id: panel_id("show-canvas"),
                    panel: canvas_panel,
                    target: PlacementTarget::window(WindowId::main()),
                },
                Operation::CreatePanel {
                    id: panel_id("x"),
                    panel: panel("x", PanelKind::Review),
                    target: PlacementTarget::CanvasNode {
                        canvas: canvas.clone(),
                        node: NodeId::new("x").unwrap(),
                        stack: dock_id("x-tabs"),
                        rect: rect(0.0, 0.0),
                    },
                },
                Operation::CreatePanel {
                    id: panel_id("y"),
                    panel: panel("y", PanelKind::Surface),
                    target: PlacementTarget::CanvasNode {
                        canvas,
                        node: NodeId::new("y").unwrap(),
                        stack: dock_id("y-tabs"),
                        rect: rect(500.0, 0.0),
                    },
                },
                Operation::CreatePanel {
                    id: panel_id("agent"),
                    panel: panel("Agent", PanelKind::Terminal),
                    target: PlacementTarget::window(WindowId::main()),
                },
                Operation::AddRelation {
                    id: RelationId::new("link").unwrap(),
                    relation: relation("before"),
                },
                Operation::SetWorktree {
                    id: WorktreeId::new("checkout").unwrap(),
                    worktree: worktree("blue", WorktreeStatus::Ready),
                },
            ]),
            |_| Ok(()),
        )
        .unwrap();
    DocumentProjection::new(
        ClientId::new("local").unwrap(),
        DocumentSnapshot {
            epoch: EpochId::new("legacy-inverse").unwrap(),
            sequence: 0,
            durable_through: 0,
            document,
            client_counters: Default::default(),
            retired_counters: 0,
            editor_reveals: Default::default(),
            warnings: vec![],
            persistence_problem: None,
        },
    )
    .unwrap()
}

fn accept_local(client: &mut DocumentProjection) {
    let request = client.next_request().unwrap().unwrap();
    let sequence = request.base_sequence + 1;
    client
        .apply_event(DocumentEvent::Applied {
            epoch: request.epoch.clone(),
            sequence,
            key: request.key,
            batch: request.batch,
        })
        .unwrap();
    client
        .apply_event(DocumentEvent::Durable {
            epoch: request.epoch,
            through: sequence,
        })
        .unwrap();
}

fn apply_peer(client: &mut DocumentProjection, operations: Vec<Operation>) {
    let peer = ClientId::new("peer").unwrap();
    let counter = client
        .confirmed()
        .client_counters
        .get(&peer)
        .copied()
        .unwrap_or_default()
        + 1;
    client
        .apply_event(DocumentEvent::Applied {
            epoch: client.confirmed().epoch.clone(),
            sequence: client.confirmed().sequence + 1,
            key: OperationKey {
                client: peer,
                counter,
            },
            batch: batch(operations),
        })
        .unwrap();
}

fn split_and_detached_fixture(split_kind: PanelKind) -> DocumentProjection {
    let mut client = fixture();
    apply_peer(
        &mut client,
        vec![
            Operation::CreatePanel {
                id: panel_id("split-panel"),
                panel: panel("Split fixture", split_kind),
                target: PlacementTarget::Split {
                    stack: dock_id("x-tabs"),
                    new_stack: dock_id("split-tabs"),
                    split: dock_id("node-split"),
                    axis: Axis::Horizontal,
                    ratio: 0.3,
                    before: false,
                },
            },
            Operation::CreatePanel {
                id: panel_id("detached-panel"),
                panel: panel("Detached fixture", PanelKind::Surface),
                target: PlacementTarget::window(WindowId::new("detached").unwrap()),
            },
        ],
    );
    client
}

fn assert_undo_round_trip(client: &mut DocumentProjection, operations: Vec<Operation>) -> Document {
    let before = client.confirmed().document.clone();
    // As a close leaves the view: only once accepted, and still undoable.
    client.submit_held(batch(operations)).unwrap();
    accept_local(client);
    let after = client.confirmed().document.clone();
    assert_ne!(after, before);
    client
        .submit_layout_history(LayoutHistoryDirection::Undo)
        .unwrap();
    accept_local(client);
    assert_eq!(client.confirmed().document, before);
    client
        .submit_layout_history(LayoutHistoryDirection::Redo)
        .unwrap();
    accept_local(client);
    assert_eq!(client.confirmed().document, after);
    after
}

#[test]
fn undoing_a_stateless_removal_restores_its_split_ratio() {
    let after = assert_undo_round_trip(
        &mut split_and_detached_fixture(PanelKind::Surface),
        vec![Operation::RemovePanel {
            id: panel_id("split-panel"),
        }],
    );
    assert!(!after.panels.contains_key(&panel_id("split-panel")));
}

#[test]
fn undoing_a_close_restores_every_kind_of_panel_in_one_step() {
    let mut client = fixture();
    let on_canvas = |id: &str, kind, x| Operation::CreatePanel {
        id: panel_id(id),
        panel: panel(id, kind),
        target: PlacementTarget::CanvasNode {
            canvas: CanvasId::new("canvas").unwrap(),
            node: NodeId::new(id).unwrap(),
            stack: dock_id(&format!("{id}-tabs")),
            rect: rect(x, 0.0),
        },
    };
    apply_peer(
        &mut client,
        vec![
            on_canvas("editor", PanelKind::Editor, 1000.0),
            on_canvas("terminal", PanelKind::Terminal, 1500.0),
        ],
    );
    let after = assert_undo_round_trip(
        &mut client,
        ["tab", "show-canvas", "agent"]
            .map(|id| Operation::RemovePanel { id: panel_id(id) })
            .into(),
    );
    assert!(after.panels.is_empty() && after.canvases.is_empty());
}

#[test]
fn a_canvas_closed_before_its_worktree_was_discarded_undoes_and_redoes() {
    let mut client = fixture();
    let id = WorktreeId::new("checkout").unwrap();
    let bind = Operation::SetPanelWorktree {
        id: panel_id("x"),
        worktree: Some(id.clone()),
    };
    let set = Operation::SetWorktree {
        id: id.clone(),
        worktree: worktree("blue", WorktreeStatus::Ready),
    };
    apply_peer(&mut client, vec![set, bind]);
    let before = client.confirmed().document.clone();
    client
        .submit_held(batch(vec![Operation::RemovePanel {
            id: panel_id("show-canvas"),
        }]))
        .unwrap();
    accept_local(&mut client);
    apply_peer(&mut client, vec![Operation::RemoveWorktree { id }]);
    let closed = client.confirmed().document.clone();

    let mut expected = before;
    expected.worktrees.clear();
    expected.panels.get_mut(&panel_id("x")).unwrap().worktree = None;
    for _ in 0..2 {
        for (direction, document) in [
            (LayoutHistoryDirection::Undo, &expected),
            (LayoutHistoryDirection::Redo, &closed),
        ] {
            client.submit_layout_history(direction).unwrap();
            accept_local(&mut client);
            assert_eq!(&client.confirmed().document, document);
        }
    }
}

#[test]
fn undoing_a_recoverable_terminal_close_restores_its_split_ratio_and_relation() {
    let mut client = split_and_detached_fixture(PanelKind::Terminal);
    apply_peer(
        &mut client,
        vec![Operation::AddRelation {
            id: RelationId::new("split-context").unwrap(),
            relation: Relation {
                from: panel_id("split-panel").into(),
                ..relation("split context")
            },
        }],
    );
    let after = assert_undo_round_trip(
        &mut client,
        vec![Operation::CloseRecoverableTerminal {
            id: panel_id("split-panel"),
        }],
    );
    assert!(!after.panels.contains_key(&panel_id("split-panel")));
    assert!(
        !after
            .relations
            .contains_key(&RelationId::new("split-context").unwrap())
    );
}

#[test]
fn undo_restores_the_closed_window_split_ratio_node_extent_and_replaced_record() {
    for operation in [
        Operation::CloseWindow {
            window: WindowId::new("detached").unwrap(),
        },
        Operation::SetSplitRatios {
            split: dock_id("node-split"),
            ratios: vec![0.55, 0.45],
        },
        geometry("y", 540.0, 40.0),
        Operation::ReplacePanel {
            id: panel_id("tab"),
            panel: panel("Review fixture", PanelKind::Review),
        },
    ] {
        assert_undo_round_trip(
            &mut split_and_detached_fixture(PanelKind::Surface),
            vec![operation],
        );
    }
}

#[test]
fn undo_reverses_creation_move_and_removal_in_one_atomic_document_batch() {
    let mut with_temporary_panel = split_and_detached_fixture(PanelKind::Surface);
    let after = assert_undo_round_trip(
        &mut with_temporary_panel,
        vec![
            Operation::CreatePanel {
                id: panel_id("temporary"),
                panel: panel("Temporary", PanelKind::Surface),
                target: PlacementTarget::Tab {
                    stack: dock_id("split-tabs"),
                    index: 1,
                },
            },
            Operation::MovePanel {
                id: panel_id("temporary"),
                target: PlacementTarget::window(WindowId::main()),
            },
            Operation::RemovePanel {
                id: panel_id("split-panel"),
            },
        ],
    );
    assert!(after.panels.contains_key(&panel_id("temporary")));
    assert!(!after.panels.contains_key(&panel_id("split-panel")));
}

#[test]
fn confirmed_inverse_preserves_later_peer_changes_and_restores_independent_geometry() {
    let mut client = fixture();
    let canvas = CanvasId::new("canvas").unwrap();
    let x = NodeId::new("x").unwrap();
    let y = NodeId::new("y").unwrap();
    client
        .submit(batch(vec![
            title("tab", "local"),
            geometry("x", 10.0, 10.0),
            geometry("y", 520.0, 20.0),
            compare_relation("before", "local"),
        ]))
        .unwrap();
    accept_local(&mut client);
    apply_peer(
        &mut client,
        vec![
            title("tab", "peer"),
            geometry("y", 540.0, 40.0),
            compare_relation("local", "peer"),
        ],
    );
    client
        .submit_layout_history(LayoutHistoryDirection::Undo)
        .unwrap();
    accept_local(&mut client);
    let restored = &client.confirmed().document;
    assert_eq!(restored.panels[&panel_id("tab")].title, "peer");
    assert_eq!(
        restored.relations[&RelationId::new("link").unwrap()],
        relation("peer")
    );
    assert_eq!(restored.canvases[&canvas].nodes[&x].rect, rect(0.0, 0.0));
    assert_eq!(restored.canvases[&canvas].nodes[&y].rect, rect(540.0, 40.0));
}

#[test]
fn confirmed_undo_restores_only_fields_unchanged_by_a_peer() {
    let mut client = fixture();
    let panel = panel_id("y");
    let local = Panel {
        title: "local".into(),
        fields: [("k".into(), json!(1)), ("j".into(), json!(2))].into(),
        ..client.confirmed().document.panels[&panel].clone()
    };
    client
        .submit(batch(vec![
            Operation::ReplacePanel {
                id: panel.clone(),
                panel: local.clone(),
            },
            geometry("x", 10.0, 10.0),
            geometry("y", 520.0, 20.0),
            compare_relation("before", "local"),
        ]))
        .unwrap();
    accept_local(&mut client);
    let mut peer = local.clone();
    peer.title = "peer".into();
    peer.fields.insert("k".into(), json!(9));
    apply_peer(
        &mut client,
        vec![
            Operation::ComparePanelRecord {
                id: panel.clone(),
                expected: Box::new(local),
                replacement: Box::new(peer),
            },
            geometry("y", 540.0, 40.0),
            compare_relation("local", "peer"),
        ],
    );

    client
        .submit_layout_history(LayoutHistoryDirection::Undo)
        .expect("a mixed field and geometry edit should have a confirmed inverse");
    accept_local(&mut client);
    let restored = &client.confirmed().document;
    assert_eq!(restored.panels[&panel].title, "peer");
    assert_eq!(
        restored.panels[&panel].fields,
        [("k".into(), json!(9))].into()
    );
    assert_eq!(
        restored.relations[&RelationId::new("link").unwrap()],
        relation("peer")
    );
    let nodes = &restored.canvases[&CanvasId::new("canvas").unwrap()].nodes;
    assert_eq!(nodes[&NodeId::new("x").unwrap()].rect, rect(0.0, 0.0));
    assert_eq!(nodes[&NodeId::new("y").unwrap()].rect, rect(540.0, 40.0));
}

#[test]
fn conditional_undo_skips_both_the_removed_panel_and_its_relation() {
    let mut client = fixture();
    client
        .submit(batch(vec![
            title("tab", "local"),
            compare_relation("before", "local"),
        ]))
        .unwrap();
    accept_local(&mut client);
    apply_peer(
        &mut client,
        vec![Operation::RemovePanel {
            id: panel_id("tab"),
        }],
    );
    let after_peer_removal = client.confirmed().document.clone();
    client
        .submit_layout_history(LayoutHistoryDirection::Undo)
        .unwrap();
    accept_local(&mut client);
    let restored = &client.confirmed().document;
    assert_eq!(restored, &after_peer_removal);
    assert!(!restored.panels.contains_key(&panel_id("tab")));
    assert!(
        !restored
            .relations
            .contains_key(&RelationId::new("link").unwrap())
    );
}

#[test]
fn there_is_no_undo_for_a_locally_rejected_document_change() {
    let mut client = fixture();
    assert!(client.submit(batch(vec![title("gone", "fail")])).is_err());
    assert!(!client.layout_history().can_undo);
    assert!(!client.layout_history().can_redo);
    assert_eq!(client.pending().count(), 0);
}

#[test]
fn ordinary_creation_replacement_and_worktree_changes_each_have_an_inverse() {
    for operation in [
        Operation::CreatePanel {
            id: panel_id("new"),
            panel: panel("new", PanelKind::Surface),
            target: PlacementTarget::window(WindowId::main()),
        },
        Operation::ReplacePanel {
            id: panel_id("tab"),
            panel: panel("new", PanelKind::Review),
        },
        Operation::SetWorktree {
            id: WorktreeId::new("checkout").unwrap(),
            worktree: Worktree {
                label: Some("Fix".into()),
                ..worktree("green", WorktreeStatus::Ready)
            },
        },
    ] {
        let mut client = fixture();
        let before = client.confirmed().document.clone();
        let details = format!("{operation:?}");
        client.submit(batch(vec![operation])).unwrap();
        accept_local(&mut client);
        let changed = client.confirmed().document.clone();
        assert!(client.layout_history().can_undo, "{details}");
        client
            .submit_layout_history(LayoutHistoryDirection::Undo)
            .unwrap();
        accept_local(&mut client);
        assert_eq!(client.confirmed().document, before, "{details}");
        client
            .submit_layout_history(LayoutHistoryDirection::Redo)
            .unwrap();
        accept_local(&mut client);
        assert_eq!(client.confirmed().document, changed, "{details}");
    }
}

#[test]
fn seeded_layout_history_round_trips_mixed_confirmed_operation_types() {
    let mut checked = 0;
    let canvas = CanvasId::new("canvas").unwrap();
    let moving_node = NodeId::new("y").unwrap();
    let split_panel = panel_id("split-panel");
    let detached = WindowId::new("detached").unwrap();
    let link = RelationId::new("link").unwrap();
    let line = RelationId::new("line").unwrap();
    let mark = CanvasItemId::Note {
        id: NoteId::new("mark").unwrap(),
    };
    for seed in 100_u64..=140 {
        let mut random = seed;
        let mut client = split_and_detached_fixture(PanelKind::Surface);
        for step in 0..120 {
            random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
            let value = format!("seed-{seed}-step-{step}");
            let document = &client.confirmed().document;
            let changed = match (random >> 32) % 13 {
                0 => Operation::CreatePanel {
                    id: panel_id(&value),
                    panel: panel(&value, PanelKind::Surface),
                    target: PlacementTarget::window(WindowId::main()),
                },
                1 => Operation::MovePanel {
                    id: panel_id("y"),
                    target: if document.canvases[&canvas].nodes.contains_key(&moving_node) {
                        PlacementTarget::window(WindowId::main())
                    } else {
                        PlacementTarget::CanvasNode {
                            canvas: canvas.clone(),
                            node: moving_node.clone(),
                            stack: dock_id("y-tabs"),
                            rect: rect(500.0, 0.0),
                        }
                    },
                },
                2 if document.panels.contains_key(&split_panel) => Operation::RemovePanel {
                    id: split_panel.clone(),
                },
                2 => Operation::CreatePanel {
                    id: split_panel.clone(),
                    panel: panel(&value, PanelKind::Surface),
                    target: PlacementTarget::Split {
                        stack: dock_id("x-tabs"),
                        new_stack: dock_id("split-tabs"),
                        split: dock_id("node-split"),
                        axis: Axis::Horizontal,
                        ratio: 0.3,
                        before: false,
                    },
                },
                3 => Operation::ReplacePanel {
                    id: panel_id("x"),
                    panel: Panel {
                        fields: [("n".into(), json!(step))].into(),
                        ..panel(&value, PanelKind::Review)
                    },
                },
                4 if document.panels.contains_key(&split_panel) => Operation::SetSplitRatios {
                    split: dock_id("node-split"),
                    ratios: vec![f64::from(step + 1), 120.0],
                },
                4 | 5 => geometry("x", f64::from(step + 1), 30.0),
                6 if document.windows.contains_key(&detached) => Operation::CloseWindow {
                    window: detached.clone(),
                },
                6 => Operation::CreatePanel {
                    id: panel_id("detached-panel"),
                    panel: panel(&value, PanelKind::Surface),
                    target: PlacementTarget::window(detached.clone()),
                },
                7 if document.relations.contains_key(&link) => Operation::CompareRelation {
                    id: link.clone(),
                    expected: Some(Box::new(document.relations[&link].clone())),
                    replacement: Some(Box::new(relation(&value))),
                },
                8 if document.relations.contains_key(&link) => {
                    Operation::RemoveRelation { id: link.clone() }
                }
                7 | 8 => Operation::AddRelation {
                    id: link.clone(),
                    relation: relation(&value),
                },
                9 if document.has_item(&mark) => Operation::RemoveItem {
                    canvas: canvas.clone(),
                    item: mark.clone(),
                },
                10 if document.has_item(&mark) => Operation::UpdateItem {
                    canvas: canvas.clone(),
                    patch: CanvasItemPatch::Note {
                        id: NoteId::new("mark").unwrap(),
                        patch: NotePatch {
                            text: Some(value.clone()),
                            color: Some((step % 2 == 0).then(|| "blue".into())),
                            ..Default::default()
                        },
                    },
                },
                9 | 10 => note("mark", &value),
                11 if document.has_item(&mark) && !document.relations.contains_key(&line) => {
                    Operation::AddRelation {
                        id: line.clone(),
                        relation: from_mark(),
                    }
                }
                _ => Operation::SetWorktree {
                    id: WorktreeId::new("checkout").unwrap(),
                    worktree: Worktree {
                        label: Some(value.clone()),
                        ..worktree("blue", WorktreeStatus::Ready)
                    },
                },
            };
            // Redo leaves the new document confirmed for the next generated operation.
            assert_undo_round_trip(&mut client, vec![title("tab", &value), changed]);
            checked += 1;
        }
    }
    assert!(
        checked > 2000,
        "{checked} confirmed inverse and redo round trips"
    );
}

#[test]
fn undo_of_a_removed_canvas_brings_back_its_notes_with_their_whole_text_and_lines() {
    let mut client = fixture();
    let text = "x".repeat(cate_model::MAX_NOTE_TEXT);
    let mut operations: Vec<_> = (0..8).map(|n| note(&format!("n{n}"), &text)).collect();
    operations.push(note("mark", "first"));
    operations.push(Operation::AddRelation {
        id: RelationId::new("line").unwrap(),
        relation: from_mark(),
    });
    assert_undo_round_trip(&mut client, operations);
    // The note goes with its line, and undo brings both back.
    let mark = CanvasItemId::Note {
        id: NoteId::new("mark").unwrap(),
    };
    for operation in [
        Operation::RemoveItem {
            canvas: CanvasId::new("canvas").unwrap(),
            item: mark,
        },
        Operation::RemovePanel {
            id: panel_id("show-canvas"),
        },
    ] {
        let full = client.confirmed().document.clone();
        let after = assert_undo_round_trip(&mut client, vec![operation]);
        assert!(
            !after
                .relations
                .contains_key(&RelationId::new("line").unwrap())
        );
        client
            .submit_layout_history(LayoutHistoryDirection::Undo)
            .unwrap();
        accept_local(&mut client);
        assert_eq!(client.confirmed().document, full);
    }
}

#[test]
fn undo_of_an_item_edit_leaves_the_fields_a_peer_wrote() {
    let mut client = fixture();
    client.submit(batch(vec![note("mark", "mine")])).unwrap();
    accept_local(&mut client);
    let update = |text: Option<&str>, x: Option<f64>| Operation::UpdateItem {
        canvas: CanvasId::new("canvas").unwrap(),
        patch: CanvasItemPatch::Note {
            id: NoteId::new("mark").unwrap(),
            patch: NotePatch {
                text: text.map(Into::into),
                rect: x.map(|x| rect(x, 20.0)),
                ..Default::default()
            },
        },
    };
    let operations = vec![update(Some("mine again"), Some(90.0))];
    client.submit(batch(operations)).unwrap();
    accept_local(&mut client);
    apply_peer(&mut client, vec![update(Some("theirs"), None)]);
    client
        .submit_layout_history(LayoutHistoryDirection::Undo)
        .unwrap();
    accept_local(&mut client);
    let canvas = &client.confirmed().document.canvases[&CanvasId::new("canvas").unwrap()];
    let note = &canvas.notes[&NoteId::new("mark").unwrap()];
    assert_eq!((note.text.as_str(), note.rect.x), ("theirs", 20.0));
}

#[test]
fn confirmed_undo_restores_a_panel_worktree_binding() {
    let panel = panel_id("tab");
    let checkout = WorktreeId::new("checkout").unwrap();
    let after = assert_undo_round_trip(
        &mut fixture(),
        vec![Operation::SetPanelWorktree {
            id: panel.clone(),
            worktree: Some(checkout.clone()),
        }],
    );
    assert_eq!(after.panels[&panel].worktree, Some(checkout));
}

#[test]
fn undo_never_replaces_a_session_panel_or_rewrites_a_worktree_lifecycle() {
    for operation in [
        Operation::ReplacePanel {
            id: panel_id("tab"),
            panel: panel("new", PanelKind::Editor),
        },
        Operation::ReplacePanel {
            id: panel_id("tab"),
            panel: panel("new", PanelKind::Terminal),
        },
        Operation::SetWorktree {
            id: WorktreeId::new("checkout").unwrap(),
            worktree: worktree("blue", WorktreeStatus::Removing),
        },
        Operation::SetWorktree {
            id: WorktreeId::new("added").unwrap(),
            worktree: worktree("blue", WorktreeStatus::Creating),
        },
    ] {
        let mut client = fixture();
        let details = format!("{operation:?}");
        client.submit(batch(vec![operation])).unwrap();
        accept_local(&mut client);
        assert!(!client.layout_history().can_undo, "{details}");
    }
    // A peer cannot use the conditional operation to swap a session panel.
    let mut document = fixture().confirmed().document.clone();
    let swap = Operation::ComparePanelRecord {
        id: panel_id("tab"),
        expected: Box::new(document.panels[&panel_id("tab")].clone()),
        replacement: Box::new(panel("t", PanelKind::Terminal)),
    };
    assert!(
        document
            .apply_batch(&batch(vec![swap]), |_| Ok(()))
            .is_err()
    );
}

#[test]
fn replacement_and_worktree_undo_leave_a_peer_edit_alone() {
    let mut client = fixture();
    client
        .submit(batch(vec![
            Operation::ReplacePanel {
                id: panel_id("tab"),
                panel: panel("new", PanelKind::Review),
            },
            Operation::SetWorktree {
                id: WorktreeId::new("checkout").unwrap(),
                worktree: worktree("green", WorktreeStatus::Ready),
            },
        ]))
        .unwrap();
    accept_local(&mut client);
    apply_peer(
        &mut client,
        vec![
            title("tab", "peer"),
            Operation::SetWorktree {
                id: WorktreeId::new("checkout").unwrap(),
                worktree: worktree("red", WorktreeStatus::Ready),
            },
        ],
    );
    let peer = client.confirmed().document.clone();
    client
        .submit_layout_history(LayoutHistoryDirection::Undo)
        .unwrap();
    accept_local(&mut client);
    assert_eq!(client.confirmed().document, peer);
}

#[test]
fn stateless_panel_creation_undoes_and_redoes_but_resource_creation_does_not() {
    let mut client = fixture();
    let before = client.confirmed().document.clone();
    client
        .submit(batch(vec![Operation::CreatePanel {
            id: panel_id("new"),
            panel: panel("new", PanelKind::Surface),
            target: PlacementTarget::window(WindowId::main()),
        }]))
        .unwrap();
    accept_local(&mut client);
    let created = client.confirmed().document.clone();
    client
        .submit_layout_history(LayoutHistoryDirection::Undo)
        .unwrap();
    accept_local(&mut client);
    assert_eq!(client.confirmed().document, before);
    client
        .submit_layout_history(LayoutHistoryDirection::Redo)
        .unwrap();
    accept_local(&mut client);
    assert_eq!(client.confirmed().document, created);

    let mut client = fixture();
    client
        .submit(batch(vec![Operation::CreatePanel {
            id: panel_id("shell"),
            panel: panel("shell", PanelKind::Terminal),
            target: PlacementTarget::window(WindowId::main()),
        }]))
        .unwrap();
    accept_local(&mut client);
    assert!(!client.layout_history().can_undo);
}
