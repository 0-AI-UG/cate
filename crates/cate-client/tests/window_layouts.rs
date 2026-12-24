//! How a client arranges the windows of a shared document.

use cate_client::{DocumentProjection, LayoutHistoryDirection, WindowDocks};
use cate_model::{
    Axis, Batch, ClientId, Dock, DockId, Document, EpochId, Operation, Panel, PanelId, PanelKind,
    PlacementTarget, WindowId,
};
use cate_protocol::{DocumentCommandError, DocumentEvent, DocumentSnapshot, OperationKey};

fn panel(id: &str) -> PanelId {
    PanelId::new(id).unwrap()
}

fn dock(id: &str) -> DockId {
    DockId::new(id).unwrap()
}

fn stack(id: &str, panels: &[&str]) -> Dock {
    Dock::Stack {
        id: dock(id),
        panels: panels.iter().map(|id| panel(id)).collect(),
    }
}

fn row(id: &str, ratios: &[f64], children: Vec<Dock>) -> Dock {
    Dock::Split {
        id: dock(id),
        axis: Axis::Horizontal,
        ratios: ratios.to_vec(),
        children,
    }
}

/// `a` and `b` side by side, in unequal panes.
fn side_by_side() -> Dock {
    row(
        "h",
        &[0.75, 0.25],
        vec![stack("s1", &["a"]), stack("s2", &["b"])],
    )
}

fn batch(operations: Vec<Operation>) -> Batch {
    Batch {
        operations,
        discard: Default::default(),
    }
}

fn add(id: &str, target: PlacementTarget) -> Operation {
    Operation::CreatePanel {
        id: panel(id),
        panel: Panel {
            kind: PanelKind::Surface,
            title: id.into(),
            canvas: None,
            worktree: None,
            fields: Default::default(),
        },
        target,
    }
}

fn shift(id: &str, target: PlacementTarget) -> Operation {
    Operation::MovePanel {
        id: panel(id),
        target,
    }
}

fn remove(id: &str) -> Operation {
    Operation::RemovePanel { id: panel(id) }
}

fn main_window() -> PlacementTarget {
    PlacementTarget::window(WindowId::main())
}

fn tab(stack: &str, index: usize) -> PlacementTarget {
    PlacementTarget::Tab {
        stack: dock(stack),
        index,
    }
}

fn split(beside: &str, new_stack: &str, before: bool) -> PlacementTarget {
    PlacementTarget::Split {
        stack: dock(beside),
        new_stack: dock(new_stack),
        split: dock(&format!("{new_stack}-split")),
        axis: Axis::Horizontal,
        ratio: 0.5,
        before,
    }
}

fn side() -> WindowId {
    WindowId::new("w1").unwrap()
}

/// Panels `a` and `b` in the main window, `w` in a detached one.
fn document() -> Document {
    let mut document = Document::default();
    let operations = vec![
        add("a", main_window()),
        add("b", main_window()),
        add("w", PlacementTarget::window(side())),
    ];
    document
        .apply_batch(&batch(operations), |_| Ok(()))
        .unwrap();
    document
}

fn snapshot(epoch: &str, document: Document) -> DocumentSnapshot {
    DocumentSnapshot {
        epoch: EpochId::new(epoch).unwrap(),
        sequence: 0,
        durable_through: 0,
        document,
        client_counters: Default::default(),
        retired_counters: 0,
        editor_reveals: Default::default(),
        warnings: vec![],
        persistence_problem: None,
    }
}

fn client(saved: Dock) -> DocumentProjection {
    let mut client =
        DocumentProjection::new(ClientId::new("me").unwrap(), snapshot("first", document()))
            .unwrap();
    client.arrange_windows(WindowDocks::from([(WindowId::main(), saved)]));
    client
}

fn main_dock(client: &DocumentProjection) -> &Dock {
    &client.window_docks()[&WindowId::main()]
}

/// The runtime accepts this client's oldest edit that it has not answered.
fn accept(client: &mut DocumentProjection) {
    let request = client.next_request().unwrap().unwrap();
    client
        .apply_event(DocumentEvent::Applied {
            epoch: request.epoch,
            sequence: request.base_sequence + 1,
            key: request.key,
            batch: request.batch,
        })
        .unwrap();
}

fn peer(client: &mut DocumentProjection, operations: Vec<Operation>) {
    let confirmed = client.confirmed();
    let peer = ClientId::new("peer").unwrap();
    let counter = confirmed.client_counters.get(&peer).copied().unwrap_or(0) + 1;
    let event = DocumentEvent::Applied {
        epoch: confirmed.epoch.clone(),
        sequence: confirmed.sequence + 1,
        key: OperationKey {
            client: peer,
            counter,
        },
        batch: batch(operations),
    };
    client.apply_event(event).unwrap();
}

#[test]
fn a_device_without_a_layout_shows_each_window_as_one_stack_in_list_order() {
    let mut client =
        DocumentProjection::new(ClientId::new("me").unwrap(), snapshot("first", document()))
            .unwrap();
    assert!(client.window_docks().is_empty(), "draws no windows yet");
    client.arrange_windows(WindowDocks::new());
    let shown: Vec<_> = client
        .window_docks()
        .iter()
        .map(|(window, dock)| (window.as_str(), dock.stacks().len(), dock.panels().count()))
        .collect();
    assert_eq!(shown, [("main", 1, 2), ("w1", 1, 1)]);
}

#[test]
fn a_saved_layout_is_used_and_a_malformed_one_or_one_of_a_gone_window_is_dropped() {
    let one = client(side_by_side());
    assert_eq!(main_dock(&one), &side_by_side());

    let twice = row(
        "h",
        &[0.5, 0.5],
        vec![stack("s", &["a"]), stack("s", &["b"])],
    );
    let two = client(twice);
    assert_eq!(main_dock(&two).stacks().len(), 1);

    let mut three = client(side_by_side());
    three.arrange_windows(WindowDocks::from([(
        WindowId::new("gone").unwrap(),
        stack("s", &["a"]),
    )]));
    assert_eq!(three.window_docks().len(), 2);
}

#[test]
fn a_panel_a_peer_adds_shows_after_the_panel_before_it_in_the_window() {
    let mut client = client(side_by_side());
    peer(
        &mut client,
        vec![
            add("c", PlacementTarget::after(WindowId::main(), panel("a"))),
            add("d", main_window()),
        ],
    );
    assert_eq!(
        main_dock(&client),
        &row(
            "h",
            &[0.75, 0.25],
            vec![stack("s1", &["a", "c"]), stack("s2", &["b", "d"])]
        )
    );
}

#[test]
fn splitting_reordering_and_resizing_a_window_never_reach_the_document() {
    let mut client = client(stack("s1", &["a", "b"]));
    let before = client.visible().clone();
    assert!(client.edit_window(&shift("a", tab("s1", 1))));
    assert_eq!(main_dock(&client), &stack("s1", &["b", "a"]));
    assert!(client.edit_window(&shift("a", split("s1", "s2", true))));
    assert!(client.edit_window(&Operation::SetSplitRatios {
        split: dock("s2-split"),
        ratios: vec![3.0, 1.0],
    }));
    assert_eq!(
        main_dock(&client),
        &row(
            "s2-split",
            &[0.75, 0.25],
            vec![stack("s2", &["a"]), stack("s1", &["b"])]
        )
    );
    // A wrong number of ratios changes nothing.
    client.edit_window(&Operation::SetSplitRatios {
        split: dock("s2-split"),
        ratios: vec![1.0, 1.0, 1.0],
    });
    let Dock::Split { ratios, .. } = main_dock(&client) else {
        panic!("expected a split")
    };
    assert_eq!(ratios, &[0.75, 0.25]);
    assert_eq!(client.visible(), &before);
    assert_eq!(client.pending().count(), 0);
    assert!(!client.layout_history().can_undo);
}

#[test]
fn a_drop_from_elsewhere_moves_the_panel_for_all_and_shows_it_where_it_was_dropped() {
    let mut client = client(side_by_side());
    let drop = shift("w", split("s1", "s3", true));
    assert!(!client.edit_window(&drop), "the document has to change");
    client.submit(batch(vec![drop])).unwrap();
    let request = client.next_request().unwrap().unwrap();
    assert_eq!(request.batch.operations, [shift("w", main_window())]);
    let Dock::Split { children, .. } = main_dock(&client) else {
        panic!("expected a split")
    };
    assert_eq!(
        children,
        &[
            stack("s3", &["w"]),
            stack("s1", &["a"]),
            stack("s2", &["b"])
        ]
    );
    assert!(!client.window_docks().contains_key(&side()));
}

#[test]
fn new_panels_of_one_edit_may_split_each_other() {
    let mut client = client(stack("s1", &["a", "b"]));
    client
        .submit(batch(vec![
            add("c", split("s1", "s2", false)),
            add("d", split("s2", "s3", false)),
        ]))
        .unwrap();
    let shown: Vec<_> = main_dock(&client)
        .stacks()
        .into_iter()
        .map(|(id, _)| id.as_str().to_owned())
        .collect();
    assert_eq!(shown, ["s1", "s2", "s3"]);
}

#[test]
fn a_refused_edit_leaves_the_window_as_it_was() {
    let mut client = client(side_by_side());
    for operation in [shift("w", tab("s1", 0)), remove("b")] {
        let edit = client.submit(batch(vec![operation])).unwrap();
        assert_ne!(main_dock(&client), &side_by_side());
        let request = client.next_request().unwrap().unwrap();
        client
            .reject(
                &request.key,
                DocumentCommandError::InvalidBatch("dirty".into()),
            )
            .unwrap();
        assert_eq!(main_dock(&client), &side_by_side());
        client.withdraw(edit).unwrap();
    }
}

#[test]
fn undo_puts_a_closed_or_detached_pane_back_at_its_place_and_size() {
    let away = PlacementTarget::window(WindowId::new("w2").unwrap());
    for operation in [remove("b"), shift("a", away)] {
        let mut client = client(side_by_side());
        client.submit(batch(vec![operation])).unwrap();
        accept(&mut client);
        assert_eq!(main_dock(&client).stacks().len(), 1);
        client
            .submit_layout_history(LayoutHistoryDirection::Undo)
            .unwrap();
        assert_eq!(main_dock(&client), &side_by_side());
        accept(&mut client);
        assert_eq!(main_dock(&client), &side_by_side());
    }
}

#[test]
fn a_panel_that_returns_after_the_layout_changed_goes_beside_its_old_neighbour() {
    let mut client = client(side_by_side());
    peer(&mut client, vec![remove("b")]);
    peer(&mut client, vec![add("c", main_window())]);
    peer(&mut client, vec![add("b", main_window())]);
    let Dock::Split { axis, children, .. } = main_dock(&client) else {
        panic!("expected a split")
    };
    assert_eq!(*axis, Axis::Horizontal);
    assert_eq!(children, &[stack("s1", &["a", "c"]), stack("s2", &["b"])]);
}

#[test]
fn a_panel_returns_to_its_stack_after_the_tab_it_followed() {
    let mut client = client(row(
        "h",
        &[0.5, 0.5],
        vec![stack("s1", &["a"]), stack("s2", &["b"])],
    ));
    peer(
        &mut client,
        vec![add("c", main_window()), add("d", main_window())],
    );
    peer(&mut client, vec![remove("c")]);
    peer(&mut client, vec![add("x", main_window())]);
    peer(&mut client, vec![add("c", main_window())]);
    let Dock::Split { children, .. } = main_dock(&client) else {
        panic!("expected a split")
    };
    assert_eq!(children[1], stack("s2", &["b", "c", "d", "x"]));
}

#[test]
fn edits_a_restarted_runtime_lost_come_back_where_they_were() {
    let mut client = client(stack("s1", &["a", "b"]));
    client
        .submit(batch(vec![add("c", split("s1", "s2", false))]))
        .unwrap();
    client.next_request().unwrap().unwrap();
    let arranged = main_dock(&client).clone();
    client
        .install_snapshot(snapshot("restarted", document()))
        .unwrap();
    assert_eq!(main_dock(&client), &arranged);
}

/// Two clients whose edits go through one order, each arranging on its own.
#[test]
fn any_series_of_edits_keeps_every_layout_well_formed_and_in_step_with_the_document() {
    for seed in 1_u64..=30 {
        let mut random = seed;
        let mut next = |below: usize| {
            random = random
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (random >> 33) as usize % below
        };
        let mut client = client(side_by_side());
        for step in 0..150 {
            let panels: Vec<_> = client.visible().panels.keys().cloned().collect();
            let stacks: Vec<_> = client
                .window_docks()
                .values()
                .flat_map(Dock::stacks)
                .map(|(id, _)| id.as_str().to_owned())
                .collect();
            let target = match next(4) {
                0 if !stacks.is_empty() => tab(&stacks[next(stacks.len())], next(4)),
                1 | 2 if !stacks.is_empty() => split(
                    &stacks[next(stacks.len())],
                    &format!("new-{step}"),
                    next(2) == 0,
                ),
                _ => PlacementTarget::window(WindowId::new(format!("w{}", next(3))).unwrap()),
            };
            let operation = match next(5) {
                0 if !panels.is_empty() => Operation::RemovePanel {
                    id: panels[next(panels.len())].clone(),
                },
                1 | 2 if !panels.is_empty() => Operation::MovePanel {
                    id: panels[next(panels.len())].clone(),
                    target,
                },
                _ => add(&format!("p{step}"), target),
            };
            if next(3) == 0 {
                if let Operation::RemovePanel { .. } = operation {
                    peer(&mut client, vec![operation]);
                }
            } else if !client.edit_window(&operation)
                && client.submit(batch(vec![operation])).is_ok()
            {
                accept(&mut client);
                if next(4) == 0 {
                    let _ = client.submit_layout_history(LayoutHistoryDirection::Undo);
                    if client.pending().any(|edit| edit.key.is_none()) {
                        accept(&mut client);
                    }
                }
            }
            for (window, record) in &client.visible().windows {
                let shown = client.window_docks().get(window);
                assert!(
                    shown.is_none_or(Dock::is_valid),
                    "seed {seed}, step {step}: {shown:?}"
                );
                let mut held: Vec<_> = shown.into_iter().flat_map(Dock::panels).collect();
                let mut listed: Vec<_> = record.panels.iter().collect();
                held.sort();
                listed.sort();
                assert_eq!(held, listed, "seed {seed}, step {step}");
            }
        }
    }
}
