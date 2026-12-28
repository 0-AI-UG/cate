use cate_client::{DocumentProjection, EditIssue, EditState, ProjectionError};
use cate_model::{
    Batch, BrowserPanelState, BrowserTabOperation, ClientId, DockId, Document, EpochId, Operation,
    Panel, PanelId, PanelKind, PlacementTarget, WindowId,
};
use cate_protocol::{
    DocumentAck, DocumentCommandError, DocumentEvent, DocumentMutation, DocumentSnapshot,
    OperationKey, PersistenceProblem,
};
use std::collections::BTreeMap;

fn snapshot(epoch: &str) -> DocumentSnapshot {
    DocumentSnapshot {
        epoch: EpochId::new(epoch).unwrap(),
        sequence: 0,
        durable_through: 0,
        document: Document::default(),
        client_counters: BTreeMap::new(),
        retired_counters: 0,
        editor_reveals: Default::default(),
        warnings: vec![],
        persistence_problem: None,
    }
}
fn projection() -> DocumentProjection {
    DocumentProjection::new(ClientId::new("me").unwrap(), snapshot("first")).unwrap()
}

#[test]
fn editor_reveals_follow_transient_snapshots_and_ignore_stale_file_targets() {
    use cate_model::FilePath;
    use cate_protocol::{DocumentChanges, EditorRevealPosition, EditorRevealRequest};

    let panel = PanelId::new("a").unwrap();
    let path = FilePath::Utf8("notes.txt".into());
    let mut snapshot = snapshot("first");
    let mut create = create("a");
    let Operation::CreatePanel { panel: record, .. } = &mut create.operations[0] else {
        unreachable!();
    };
    record
        .fields
        .insert("filePath".into(), serde_json::to_value(&path).unwrap());
    snapshot.document.apply_batch(&create, |_| Ok(())).unwrap();
    let initial = EditorRevealPosition {
        line: 7,
        column: Some(3),
        seq: 1,
    };
    snapshot.editor_reveals.insert(panel.clone(), initial);
    let epoch = snapshot.epoch.clone();
    let client = ClientId::new("me").unwrap();
    let mut projection = DocumentProjection::new(client.clone(), snapshot).unwrap();
    assert_eq!(projection.editor_reveals().get(&panel), Some(&initial));

    let event = |path, line, seq| DocumentEvent::EditorReveal {
        epoch: epoch.clone(),
        reveal: EditorRevealRequest {
            panel: panel.clone(),
            path,
            line,
            column: None,
            seq,
        },
    };
    projection
        .apply_event(event(FilePath::Utf8("unrelated.txt".into()), 9, 3))
        .unwrap();
    projection.apply_event(event(path.clone(), 9, 1)).unwrap();
    assert_eq!(projection.editor_reveals().get(&panel), Some(&initial));
    projection.apply_event(event(path, 8, 2)).unwrap();
    assert_eq!(projection.editor_reveals()[&panel].line, 8);

    let checkpoint = projection.checkpoint("workspace").unwrap();
    assert!(!String::from_utf8_lossy(&checkpoint).contains("editorReveals"));
    let mut restored = DocumentProjection::restore(client, "workspace", &checkpoint).unwrap();
    assert!(restored.editor_reveals().is_empty());
    restored
        .install_changes(DocumentChanges {
            epoch: epoch.clone(),
            after: 0,
            sequence: 0,
            durable_through: 0,
            changes: Vec::new(),
            warnings: Vec::new(),
            persistence_problem: None,
            editor_reveals: [(panel.clone(), initial)].into(),
        })
        .unwrap();
    assert_eq!(restored.editor_reveals().get(&panel), Some(&initial));
    restored
        .apply_event(DocumentEvent::Applied {
            epoch,
            sequence: 1,
            key: OperationKey {
                client: ClientId::new("peer").unwrap(),
                counter: 1,
            },
            batch: batch(Operation::RemovePanel { id: panel }),
        })
        .unwrap();
    assert!(restored.editor_reveals().is_empty());
}
fn batch(operation: Operation) -> Batch {
    Batch {
        operations: vec![operation],
        discard: Default::default(),
    }
}
fn create(id: &str) -> Batch {
    batch(Operation::CreatePanel {
        id: PanelId::new(id).unwrap(),
        panel: Panel {
            kind: PanelKind::Editor,
            title: "initial".into(),
            canvas: None,
            worktree: None,
            fields: BTreeMap::new(),
        },
        target: PlacementTarget::window(WindowId::main()),
    })
}
fn title(value: &str) -> Batch {
    batch(Operation::SetTitle {
        id: PanelId::new("a").unwrap(),
        title: value.into(),
    })
}
fn applied(request: &DocumentMutation, sequence: u64) -> DocumentEvent {
    DocumentEvent::Applied {
        epoch: request.epoch.clone(),
        sequence,
        key: request.key.clone(),
        batch: request.batch.clone(),
    }
}
fn ack(request: &DocumentMutation, sequence: u64, durable_through: u64) -> DocumentAck {
    DocumentAck {
        epoch: request.epoch.clone(),
        sequence,
        durable_through,
        replayed: false,
    }
}
fn seeded() -> DocumentProjection {
    let mut base = snapshot("first");
    base.document.apply_batch(&create("a"), |_| Ok(())).unwrap();
    base.sequence = 1;
    base.durable_through = 1;
    base.client_counters
        .insert(ClientId::new("remote").unwrap(), 1);
    DocumentProjection::new(ClientId::new("me").unwrap(), base).unwrap()
}

#[test]
fn exact_browser_open_reports_its_allocated_tab_after_a_peer_opens_the_same_address() {
    let mut initial = snapshot("first");
    let panel = PanelId::new("browser").unwrap();
    initial
        .document
        .apply_batch(
            &batch(Operation::CreatePanel {
                id: panel.clone(),
                panel: Panel {
                    kind: PanelKind::Browser,
                    title: "Browser".into(),
                    canvas: None,
                    worktree: None,
                    fields: BTreeMap::new(),
                },
                target: PlacementTarget::window(WindowId::main()),
            }),
            |_| Ok(()),
        )
        .unwrap();
    let mut client = DocumentProjection::new(ClientId::new("me").unwrap(), initial).unwrap();
    let open = batch(Operation::EditBrowser {
        id: panel.clone(),
        operation: BrowserTabOperation::Open {
            opener: None,
            url: None,
        },
    });
    let edit = client.submit(open.clone()).unwrap();
    let peer = |sequence, counter| DocumentEvent::Applied {
        epoch: EpochId::new("first").unwrap(),
        sequence,
        key: OperationKey {
            client: ClientId::new("peer").unwrap(),
            counter,
        },
        batch: open.clone(),
    };
    client.apply_event(peer(1, 1)).unwrap();
    let request = client.next_request().unwrap().unwrap();
    client
        .acknowledge(&request.key, ack(&request, 2, 2))
        .unwrap();
    assert_eq!(client.opened_browser_tab(edit), None);
    client.apply_event(applied(&request, 2)).unwrap();
    assert_eq!(client.pending().count(), 0);
    assert_eq!(client.opened_browser_tab(edit), Some((&panel, 3)));
    client.apply_event(peer(3, 2)).unwrap();
    let current =
        BrowserPanelState::from_panel(&client.confirmed().document.panels[&panel]).unwrap();
    assert_eq!(current.active_tab, 4);
    assert_eq!(client.opened_browser_tab(edit), Some((&panel, 3)));
    let mut restarted = client.confirmed().clone();
    restarted.epoch = EpochId::new("next").unwrap();
    client.install_snapshot(restarted).unwrap();
    assert_eq!(client.opened_browser_tab(edit), None);
}

#[test]
fn locally_invalid_operations_never_enter_the_pending_journal() {
    let mut client = projection();
    let original = client.confirmed().clone();
    assert!(matches!(
        client.submit(title("missing panel")),
        Err(ProjectionError::InvalidEdit(_))
    ));
    assert_eq!(client.confirmed(), &original);
    assert_eq!(client.visible(), &original.document);
    assert_eq!(client.pending().count(), 0);
    assert!(client.next_request().unwrap().is_none());
}

#[test]
fn a_full_snapshot_keeps_conflicting_pending_edits_for_explicit_resolution() {
    let mut client = projection();
    client.submit(create("a")).unwrap();
    assert!(
        client
            .visible()
            .panels
            .contains_key(&PanelId::new("a").unwrap())
    );
    let server = seeded().confirmed().clone();
    client.install_snapshot(server.clone()).unwrap();
    assert_eq!(client.confirmed(), &server);
    assert_eq!(client.visible(), &server.document);
    assert_eq!(client.pending().count(), 1);
    assert!(matches!(
        client.pending().next().unwrap().issue,
        Some(EditIssue::RebaseConflict(_))
    ));
    assert!(client.next_request().unwrap().is_none());
}

#[test]
fn optimistic_edits_send_in_order_and_survive_until_durable_confirmation() {
    let mut client = projection();
    client.submit(create("a")).unwrap();
    assert!(client.confirmed().document.panels.is_empty());
    assert_eq!(client.visible().panels.len(), 1);
    let first = client.next_request().unwrap().unwrap();
    assert_eq!(first.key.counter, 1);
    assert_eq!(first.base_sequence, 0);
    client.submit(title("draft")).unwrap();
    assert!(client.next_request().unwrap().is_none());
    client.acknowledge(&first.key, ack(&first, 1, 0)).unwrap();
    assert!(
        client.next_request().unwrap().is_none(),
        "ack alone cannot skip the ordered change"
    );
    client.apply_event(applied(&first, 1)).unwrap();
    assert_eq!(
        client.visible().panels[&PanelId::new("a").unwrap()].title,
        "draft"
    );
    let second = client.next_request().unwrap().unwrap();
    assert_eq!((second.key.counter, second.base_sequence), (2, 1));
    client.apply_event(applied(&second, 2)).unwrap();
    client.acknowledge(&second.key, ack(&second, 2, 0)).unwrap();
    assert_eq!(client.pending().count(), 2);
    client
        .apply_event(DocumentEvent::Durable {
            epoch: second.epoch.clone(),
            through: 2,
        })
        .unwrap();
    assert_eq!(client.pending().count(), 0);
    assert_eq!(client.confirmed().durable_through, 2);
    client.acknowledge(&first.key, ack(&first, 1, 2)).unwrap();
}

#[test]
fn durable_ack_before_its_stream_change_keeps_the_optimistic_edit_visible() {
    let mut client = projection();
    let id = client.submit(create("a")).unwrap();
    assert!(!client.exact_edit_accepted(id));
    let request = client.next_request().unwrap().unwrap();
    client
        .acknowledge(&request.key, ack(&request, 1, 1))
        .unwrap();
    assert_eq!(client.pending().count(), 1);
    assert_eq!(client.visible().panels.len(), 1);
    client.apply_event(applied(&request, 1)).unwrap();
    assert_eq!(client.pending().count(), 0);
    assert!(client.exact_edit_accepted(id));
    assert_eq!(client.confirmed().sequence, 1);
    client.apply_event(applied(&request, 1)).unwrap();
    assert_eq!(
        client.confirmed().sequence,
        1,
        "duplicate stream events must not reapply a create"
    );
    let mut next_epoch = client.confirmed().clone();
    next_epoch.epoch = snapshot("restarted").epoch;
    client.install_snapshot(next_epoch).unwrap();
    assert!(!client.exact_edit_accepted(id));
}

#[test]
fn layout_history_survives_snapshot_gaps_with_only_peer_edits() {
    for (epoch, author, preserves_history) in [
        ("first", "remote", true),
        ("first", "me", false),
        ("second", "remote", false),
    ] {
        let mut client = seeded();
        client.submit(title("mine")).unwrap();
        let mutation = client.next_request().unwrap().unwrap();
        client.apply_event(applied(&mutation, 2)).unwrap();
        assert!(client.layout_history().can_undo);

        let mut replacement = client.confirmed().clone();
        replacement.epoch = EpochId::new(epoch).unwrap();
        replacement.sequence = 3;
        replacement.durable_through = 3;
        *replacement
            .client_counters
            .get_mut(&ClientId::new(author).unwrap())
            .unwrap() += 1;
        replacement
            .document
            .apply_batch(&title("newer"), |_| Ok(()))
            .unwrap();
        client.install_snapshot(replacement.clone()).unwrap();
        assert_eq!(client.layout_history().can_undo, preserves_history);

        if preserves_history {
            client
                .submit_layout_history(cate_client::LayoutHistoryDirection::Undo)
                .unwrap();
            let inverse = client.next_request().unwrap().unwrap();
            client.apply_event(applied(&inverse, 4)).unwrap();
            assert_eq!(client.confirmed().document, replacement.document);
            assert!(!client.layout_history().can_undo);
            assert!(!client.layout_history().can_redo);
        }
    }
}

#[test]
fn remote_changes_rebase_pending_edits_without_overwriting_confirmed_state() {
    let mut client = seeded();
    client.submit(title("mine")).unwrap();
    let event = DocumentEvent::Applied {
        epoch: EpochId::new("first").unwrap(),
        sequence: 2,
        key: cate_protocol::OperationKey {
            client: ClientId::new("remote").unwrap(),
            counter: 2,
        },
        batch: title("theirs"),
    };
    client.apply_event(event).unwrap();
    assert_eq!(
        client.confirmed().document.panels[&PanelId::new("a").unwrap()].title,
        "theirs"
    );
    assert_eq!(
        client.visible().panels[&PanelId::new("a").unwrap()].title,
        "mine"
    );
    let request = client.next_request().unwrap().unwrap();
    assert_eq!((request.base_sequence, request.key.counter), (2, 1));
}

#[test]
fn replacement_runtime_retires_an_expired_terminal_inverse_after_history_reset() {
    let mut client = projection();
    let mut terminal = create("terminal");
    if let Operation::CreatePanel { panel, .. } = &mut terminal.operations[0] {
        panel.kind = PanelKind::Terminal;
    }
    for edit in [
        terminal,
        batch(Operation::CloseRecoverableTerminal {
            id: PanelId::new("terminal").unwrap(),
        }),
    ] {
        client.submit(edit).unwrap();
        let request = client.next_request().unwrap().unwrap();
        client
            .apply_event(applied(&request, request.key.counter))
            .unwrap();
    }
    let expired = client
        .submit_layout_history(cate_client::LayoutHistoryDirection::Undo)
        .unwrap();
    let sent = client.next_request().unwrap().unwrap();
    let mut replacement = client.confirmed().clone();
    replacement.epoch = EpochId::new("replacement").unwrap();
    replacement.durable_through = replacement.sequence;
    client.install_snapshot(replacement).unwrap();
    assert!(!client.layout_history().can_undo);

    let replay = client.next_request().unwrap().unwrap();
    assert_ne!(replay.epoch, sent.epoch);
    assert_eq!(replay.key, sent.key);
    assert_eq!(replay.batch, sent.batch);
    client
        .reject(&replay.key, DocumentCommandError::TerminalCloseExpired)
        .unwrap();
    assert!(client.pending().all(|entry| entry.id != expired));
    assert_eq!(client.visible(), &client.confirmed().document);
    client.submit(create("new")).unwrap();
    assert_eq!(client.next_request().unwrap().unwrap().key, sent.key);
}

#[test]
fn remote_removal_exposes_a_rebase_conflict_instead_of_losing_local_intent() {
    let mut client = seeded();
    let id = client.submit(title("mine")).unwrap();
    client
        .apply_event(DocumentEvent::Applied {
            epoch: EpochId::new("first").unwrap(),
            sequence: 2,
            key: cate_protocol::OperationKey {
                client: ClientId::new("remote").unwrap(),
                counter: 2,
            },
            batch: batch(Operation::RemovePanel {
                id: PanelId::new("a").unwrap(),
            }),
        })
        .unwrap();
    assert!(client.visible().panels.is_empty());
    assert!(matches!(
        client.pending().next().unwrap().issue,
        Some(EditIssue::RebaseConflict(_))
    ));
    assert!(client.next_request().unwrap().is_none());
    client.withdraw(id).unwrap();
    assert_eq!(client.pending().count(), 0);
}

#[test]
fn rejected_operations_roll_back_visibly_and_uncertain_requests_cannot_be_withdrawn() {
    let mut client = projection();
    let id = client.submit(create("a")).unwrap();
    let request = client.next_request().unwrap().unwrap();
    assert_eq!(client.withdraw(id), Err(ProjectionError::UnsafeWithdrawal));
    client
        .reject(
            &request.key,
            DocumentCommandError::InvalidBatch("guard rejected".into()),
        )
        .unwrap();
    assert!(client.visible().panels.is_empty());
    assert!(matches!(
        client.pending().next().unwrap().issue,
        Some(EditIssue::Rejected(_))
    ));
    client.withdraw(id).unwrap();
    client.submit(create("b")).unwrap();
    assert_eq!(
        client.next_request().unwrap().unwrap().key.counter,
        1,
        "a rejected operation did not consume the server counter"
    );
}

#[test]
fn refused_edits_leave_the_visible_document_and_sequence_gaps_require_a_snapshot() {
    let a = PanelId::new("a").unwrap();
    let mut client = projection();
    let local = client.submit(create("a")).unwrap();
    let request = client.next_request().unwrap().unwrap();
    assert!(client.visible().panels.contains_key(&a));
    client
        .reject(
            &request.key,
            DocumentCommandError::InvalidBatch("guard rejected".into()),
        )
        .unwrap();
    assert!(!client.visible().panels.contains_key(&a));
    assert!(matches!(
        client.pending().next().unwrap().issue,
        Some(EditIssue::Rejected(_))
    ));
    assert!(client.next_request().unwrap().is_none());
    client.withdraw(local).unwrap();
    assert_eq!(client.pending().count(), 0);

    let independent = DocumentMutation {
        epoch: request.epoch.clone(),
        base_sequence: 0,
        key: OperationKey {
            client: ClientId::new("peer").unwrap(),
            counter: 1,
        },
        batch: create("a"),
    };
    assert_eq!(
        client.apply_event(applied(&independent, 2)),
        Err(ProjectionError::ResyncRequired)
    );
    assert!(!client.visible().panels.contains_key(&a));

    // The full snapshot repairs the missing prefix, and a retransmission of
    // the already accepted event has no second visible or sequenced effect.
    let mut recovered = snapshot("first");
    recovered
        .document
        .apply_batch(&independent.batch, |_| Ok(()))
        .unwrap();
    recovered.sequence = 1;
    recovered.durable_through = 1;
    recovered
        .client_counters
        .insert(independent.key.client.clone(), 1);
    client.install_snapshot(recovered.clone()).unwrap();
    client.apply_event(applied(&independent, 1)).unwrap();
    assert_eq!(client.confirmed(), &recovered);
    assert_eq!(client.visible(), &recovered.document);
    assert_eq!(client.pending().count(), 0);
}

#[test]
fn runtime_rollback_replays_previously_confirmed_edits_with_their_original_keys() {
    let mut client = projection();
    let first_id = client.submit(create("a")).unwrap();
    let first = client.next_request().unwrap().unwrap();
    client.apply_event(applied(&first, 1)).unwrap();
    client.acknowledge(&first.key, ack(&first, 1, 0)).unwrap();
    client.submit(title("confirmed but not durable")).unwrap();
    let second = client.next_request().unwrap().unwrap();
    client.apply_event(applied(&second, 2)).unwrap();
    client.acknowledge(&second.key, ack(&second, 2, 0)).unwrap();
    let expected = client.visible().clone();
    client.install_snapshot(snapshot("restarted")).unwrap();
    assert_eq!(client.visible(), &expected);
    assert!(client.confirmed().document.panels.is_empty());
    assert!(client.pending().all(|edit| edit.recovering));
    assert_eq!(
        client.withdraw(first_id),
        Err(ProjectionError::UnsafeWithdrawal)
    );
    let replay_first = client.next_request().unwrap().unwrap();
    assert_eq!(replay_first.key, first.key);
    assert_eq!(replay_first.epoch, EpochId::new("restarted").unwrap());
    client.apply_event(applied(&replay_first, 1)).unwrap();
    let replay_second = client.next_request().unwrap().unwrap();
    assert_eq!(replay_second.key, second.key);
    client
        .acknowledge(&replay_second.key, ack(&replay_second, 2, 2))
        .unwrap();
    assert_eq!(client.visible(), &expected);
    client.apply_event(applied(&replay_second, 2)).unwrap();
    assert_eq!(client.confirmed().document, expected);
    assert_eq!(client.pending().count(), 0);
    assert_eq!(
        client.apply_event(DocumentEvent::Durable {
            epoch: first.epoch,
            through: 1
        }),
        Err(ProjectionError::StaleEpoch)
    );
}

#[test]
fn persisted_snapshot_proves_a_lost_ack_and_does_not_resend_the_operation() {
    let mut client = projection();
    let id = client.submit(create("a")).unwrap();
    let request = client.next_request().unwrap().unwrap();
    let mut restored = snapshot("restarted");
    restored
        .document
        .apply_batch(&request.batch, |_| Ok(()))
        .unwrap();
    restored.sequence = 1;
    restored.durable_through = 1;
    restored.client_counters.insert(request.key.client, 1);
    client.install_snapshot(restored).unwrap();
    assert_eq!(client.pending().count(), 0);
    assert!(!client.exact_edit_accepted(id));
    assert!(client.next_request().unwrap().is_none());
    client.submit(title("new edit")).unwrap();
    assert_eq!(client.next_request().unwrap().unwrap().key.counter, 2);
}

#[test]
fn gaps_and_invalid_snapshots_require_resync_without_mutating_the_projection() {
    let mut client = seeded();
    let original = client.confirmed().clone();
    let mut invalid = original.clone();
    invalid.durable_through = 2;
    assert_eq!(
        client.install_snapshot(invalid),
        Err(ProjectionError::InvalidSnapshot)
    );
    assert_eq!(client.confirmed(), &original);
    assert_eq!(
        client.apply_event(DocumentEvent::Durable {
            epoch: original.epoch.clone(),
            through: 3
        }),
        Err(ProjectionError::ResyncRequired)
    );
    assert_eq!(client.confirmed(), &original);
    assert_eq!(
        client.submit(title("blocked")),
        Err(ProjectionError::ResyncRequired)
    );
    client.install_snapshot(original).unwrap();
    assert!(!client.needs_snapshot());
    client.submit(title("working again")).unwrap();
}

#[test]
fn persistence_failure_keeps_accepted_edits_and_blocks_new_sends() {
    let mut client = projection();
    client.submit(create("a")).unwrap();
    let request = client.next_request().unwrap().unwrap();
    client.apply_event(applied(&request, 1)).unwrap();
    client
        .apply_event(DocumentEvent::PersistenceBlocked {
            epoch: request.epoch.clone(),
            problem: PersistenceProblem::ExternalEdit,
        })
        .unwrap();
    assert_eq!(client.pending().count(), 1);
    assert_eq!(client.confirmed().durable_through, 0);
    assert_eq!(
        client.next_request(),
        Err(ProjectionError::PersistenceBlocked)
    );
    assert_eq!(
        client.submit(title("blocked")),
        Err(ProjectionError::PersistenceBlocked)
    );
    // A later durability report means the runtime wrote again successfully.
    client
        .apply_event(DocumentEvent::Durable {
            epoch: request.epoch.clone(),
            through: 1,
        })
        .unwrap();
    assert_eq!(client.confirmed().persistence_problem, None);
    client.submit(title("resumed")).unwrap();
}

#[test]
fn pending_count_and_individual_batch_bytes_are_bounded() {
    let mut client = seeded();
    let mut first = None;
    for index in 0..256 {
        let id = client.submit(title(&format!("edit-{index}"))).unwrap();
        first.get_or_insert(id);
    }
    assert_eq!(
        client.submit(title("one too many")),
        Err(ProjectionError::LimitExceeded)
    );
    client.withdraw(first.unwrap()).unwrap();
    client.submit(title("space reclaimed")).unwrap();
    let mut client = projection();
    let mut oversized = create("a");
    if let Operation::CreatePanel { panel, .. } = &mut oversized.operations[0] {
        panel
            .fields
            .insert("large".into(), serde_json::json!("x".repeat(1024 * 1024)));
    }
    assert_eq!(
        client.submit(oversized),
        Err(ProjectionError::LimitExceeded)
    );
    assert!(client.visible().panels.is_empty());
}

#[test]
fn conflicting_ack_and_stream_revision_require_a_snapshot() {
    let mut client = projection();
    client.submit(create("a")).unwrap();
    let request = client.next_request().unwrap().unwrap();
    client
        .acknowledge(&request.key, ack(&request, 2, 0))
        .unwrap();
    assert_eq!(
        client.apply_event(applied(&request, 1)),
        Err(ProjectionError::ResyncRequired)
    );
    assert!(client.confirmed().document.panels.is_empty());
    assert!(matches!(
        client.pending().next().unwrap().state,
        EditState::Accepted { sequence: 2, .. }
    ));
}

#[test]
fn a_late_receipt_refines_snapshot_membership_instead_of_conflicting_with_its_upper_bound() {
    let mut client = projection();
    client.submit(create("a")).unwrap();
    let request = client.next_request().unwrap().unwrap();
    let mut base = snapshot("first");
    base.document
        .apply_batch(&request.batch, |_| Ok(()))
        .unwrap();
    base.document
        .apply_batch(&title("remote change after my operation"), |_| Ok(()))
        .unwrap();
    base.sequence = 2;
    base.client_counters.insert(request.key.client.clone(), 1);
    base.client_counters
        .insert(ClientId::new("remote").unwrap(), 1);
    client.install_snapshot(base).unwrap();
    assert!(matches!(
        client.pending().next().unwrap().state,
        EditState::Accepted {
            sequence: 2,
            exact: false,
            ..
        }
    ));
    client
        .acknowledge(&request.key, ack(&request, 1, 1))
        .unwrap();
    assert_eq!(
        client.pending().count(),
        0,
        "the exact receipt proves my edit durable before the snapshot's final revision"
    );
    assert_eq!(client.confirmed().durable_through, 1);
}

#[test]
fn stale_base_rejection_requests_a_snapshot_then_retries_the_same_operation_key() {
    let mut client = seeded();
    client.submit(title("mine")).unwrap();
    let first = client.next_request().unwrap().unwrap();
    client
        .reject(&first.key, DocumentCommandError::StaleBase { current: 2 })
        .unwrap();
    assert!(client.needs_snapshot());
    let mut refreshed = client.confirmed().clone();
    refreshed
        .document
        .apply_batch(&title("theirs"), |_| Ok(()))
        .unwrap();
    refreshed.sequence = 2;
    refreshed.durable_through = 2;
    refreshed
        .client_counters
        .insert(ClientId::new("remote").unwrap(), 2);
    client.install_snapshot(refreshed).unwrap();
    let retry = client.next_request().unwrap().unwrap();
    assert_eq!(retry.key, first.key);
    assert_eq!(retry.batch, first.batch);
    assert_eq!(retry.base_sequence, 2);
    assert_eq!(
        client.visible().panels[&PanelId::new("a").unwrap()].title,
        "mine"
    );
}

#[test]
fn optimistic_replacement_replays_after_restart_without_duplicating_canvas_or_identity() {
    let mut original = snapshot("first");
    original
        .document
        .apply_batch(&create("a"), |_| Ok(()))
        .unwrap();
    original
        .document
        .panels
        .get_mut(&PanelId::new("a").unwrap())
        .unwrap()
        .kind = PanelKind::Surface;
    original.sequence = 1;
    original.durable_through = 1;
    original
        .client_counters
        .insert(ClientId::new("remote").unwrap(), 1);
    let position = original.document.placements().unwrap();
    let mut client =
        DocumentProjection::new(ClientId::new("me").unwrap(), original.clone()).unwrap();
    let change = batch(Operation::ReplacePanel {
        id: PanelId::new("a").unwrap(),
        panel: Panel {
            kind: PanelKind::Canvas,
            title: "Canvas".into(),
            canvas: Some(cate_model::CanvasId::new("canvas").unwrap()),
            worktree: None,
            fields: BTreeMap::new(),
        },
    });
    client.submit(change).unwrap();
    let first = client.next_request().unwrap().unwrap();
    client.acknowledge(&first.key, ack(&first, 2, 1)).unwrap();
    let mut restarted = original;
    restarted.epoch = EpochId::new("restart").unwrap();
    client.install_snapshot(restarted).unwrap();
    let replay = client.next_request().unwrap().unwrap();
    assert_eq!(first.key, replay.key);
    assert_eq!(first.batch, replay.batch);
    assert_eq!(client.visible().placements().unwrap(), position);
    assert_eq!(client.visible().canvases.len(), 1);
    client.apply_event(applied(&replay, 2)).unwrap();
    client.acknowledge(&replay.key, ack(&replay, 2, 2)).unwrap();
    assert_eq!(client.pending().count(), 0);
    assert_eq!(client.confirmed().document.panels.len(), 1);
    assert_eq!(client.confirmed().document.canvases.len(), 1);
}

#[test]
fn resized_dock_replays_on_restart_and_window_close_converges_without_recreating_panels() {
    let mut base = snapshot("first");
    let canvas = cate_model::CanvasId::new("canvas").unwrap();
    let node = cate_model::NodeId::new("node").unwrap();
    let mut host = create("host");
    if let Operation::CreatePanel { panel, target, .. } = &mut host.operations[0] {
        panel.kind = PanelKind::Canvas;
        panel.canvas = Some(canvas.clone());
        *target = PlacementTarget::window(WindowId::new("detached").unwrap());
    }
    base.document.apply_batch(&host, |_| Ok(())).unwrap();
    let mut first = create("a");
    if let Operation::CreatePanel { panel, target, .. } = &mut first.operations[0] {
        panel.kind = PanelKind::Surface;
        *target = PlacementTarget::CanvasNode {
            canvas: canvas.clone(),
            node: node.clone(),
            stack: DockId::new("stack").unwrap(),
            rect: cate_model::Rect {
                x: 0.0,
                y: 0.0,
                width: 1200.0,
                height: 600.0,
            },
        };
    }
    base.document.apply_batch(&first, |_| Ok(())).unwrap();
    let mut second = create("b");
    if let Operation::CreatePanel { panel, target, .. } = &mut second.operations[0] {
        panel.kind = PanelKind::Surface;
        *target = PlacementTarget::Split {
            stack: DockId::new("stack").unwrap(),
            new_stack: DockId::new("second").unwrap(),
            split: DockId::new("split").unwrap(),
            axis: cate_model::Axis::Horizontal,
            ratio: 0.5,
            before: false,
        };
    }
    base.document.apply_batch(&second, |_| Ok(())).unwrap();
    base.sequence = 2;
    base.durable_through = 2;
    base.client_counters
        .insert(ClientId::new("remote").unwrap(), 2);
    let mut client = DocumentProjection::new(ClientId::new("me").unwrap(), base.clone()).unwrap();
    client
        .submit(batch(Operation::SetSplitRatios {
            split: DockId::new("split").unwrap(),
            ratios: vec![3.0, 1.0],
        }))
        .unwrap();
    let first = client.next_request().unwrap().unwrap();
    client.acknowledge(&first.key, ack(&first, 3, 2)).unwrap();
    base.epoch = EpochId::new("restart").unwrap();
    client.install_snapshot(base).unwrap();
    let replay = client.next_request().unwrap().unwrap();
    assert_eq!(replay.key, first.key);
    client.apply_event(applied(&replay, 3)).unwrap();
    client.acknowledge(&replay.key, ack(&replay, 3, 3)).unwrap();
    assert!(
        matches!(&client.visible().canvases[&canvas].nodes[&node].dock, cate_model::Dock::Split { ratios, .. } if ratios == &[0.75, 0.25])
    );
    client
        .submit(batch(Operation::CloseWindow {
            window: WindowId::new("detached").unwrap(),
        }))
        .unwrap();
    assert!(client.visible().panels.is_empty());
    let close = client.next_request().unwrap().unwrap();
    client.apply_event(applied(&close, 4)).unwrap();
    client.acknowledge(&close.key, ack(&close, 4, 4)).unwrap();
    assert_eq!(client.pending().count(), 0);
    assert_eq!(client.confirmed().document.windows.len(), 1);
    assert!(client.confirmed().document.panels.is_empty());
}

#[test]
fn checkpoint_restores_uncertain_keys_and_offline_intent_before_snapshot_replay() {
    let mut original = projection();
    let first_id = original.submit(create("a")).unwrap();
    let sent = original.next_request().unwrap().unwrap();
    let second_id = original.submit(title("offline draft")).unwrap();
    let saved = original.checkpoint("workspace-one").unwrap();
    let mut recovered =
        DocumentProjection::restore(ClientId::new("me").unwrap(), "workspace-one", &saved).unwrap();
    assert!(recovered.needs_snapshot());
    assert_eq!(recovered.visible(), original.visible());
    assert_eq!(
        recovered.pending().map(|edit| edit.id).collect::<Vec<_>>(),
        vec![first_id, second_id]
    );
    assert_eq!(
        recovered.next_request(),
        Err(ProjectionError::ResyncRequired)
    );
    assert_eq!(
        recovered.submit(title("too early")),
        Err(ProjectionError::ResyncRequired)
    );
    assert_eq!(
        recovered.withdraw(first_id),
        Err(ProjectionError::UnsafeWithdrawal)
    );
    recovered.install_snapshot(snapshot("first")).unwrap();
    assert_eq!(recovered.next_request().unwrap().unwrap(), sent);
    recovered.apply_event(applied(&sent, 1)).unwrap();
    recovered.acknowledge(&sent.key, ack(&sent, 1, 1)).unwrap();
    let second = recovered.next_request().unwrap().unwrap();
    assert_eq!(second.key.counter, 2);
    assert_eq!(second.batch, title("offline draft"));
    assert_eq!(recovered.pending().next().unwrap().id, second_id);
}

#[test]
fn checkpoint_retains_accepted_nondurable_edits_across_runtime_and_client_restarts() {
    let mut original = projection();
    let id = original.submit(create("a")).unwrap();
    let request = original.next_request().unwrap().unwrap();
    original
        .acknowledge(&request.key, ack(&request, 1, 0))
        .unwrap();
    original.apply_event(applied(&request, 1)).unwrap();
    let saved = original.checkpoint("workspace").unwrap();
    let mut recovered =
        DocumentProjection::restore(ClientId::new("me").unwrap(), "workspace", &saved).unwrap();
    recovered.install_snapshot(snapshot("restarted")).unwrap();
    let status = recovered.pending().next().unwrap();
    assert!(status.recovering);
    assert_eq!(
        recovered.withdraw(id),
        Err(ProjectionError::UnsafeWithdrawal)
    );
    let replay = recovered.next_request().unwrap().unwrap();
    assert_eq!(replay.key, request.key);
    assert_eq!(replay.batch, request.batch);
    assert_ne!(replay.epoch, request.epoch);
    // Even a definitive replay rejection cannot make a once-accepted edit safe
    // to silently discard, including after another client process restart.
    recovered
        .reject(
            &replay.key,
            DocumentCommandError::InvalidBatch("changed resource".into()),
        )
        .unwrap();
    let saved = recovered.checkpoint("workspace").unwrap();
    let mut again =
        DocumentProjection::restore(ClientId::new("me").unwrap(), "workspace", &saved).unwrap();
    assert_eq!(again.withdraw(id), Err(ProjectionError::UnsafeWithdrawal));
    assert_eq!(again.pending().count(), 1);
}

#[test]
fn checkpoint_ack_before_event_is_resolved_by_fresh_durable_snapshot() {
    let mut original = projection();
    let old_id = original.submit(create("a")).unwrap();
    let request = original.next_request().unwrap().unwrap();
    original
        .acknowledge(&request.key, ack(&request, 1, 1))
        .unwrap();
    let mut recovered = DocumentProjection::restore(
        ClientId::new("me").unwrap(),
        "workspace",
        &original.checkpoint("workspace").unwrap(),
    )
    .unwrap();
    assert_eq!(recovered.pending().count(), 1);
    let mut durable = snapshot("first");
    durable
        .document
        .apply_batch(&request.batch, |_| Ok(()))
        .unwrap();
    durable.sequence = 1;
    durable.durable_through = 1;
    durable.client_counters.insert(request.key.client, 1);
    recovered.install_snapshot(durable).unwrap();
    assert_eq!(recovered.pending().count(), 0);
    assert_eq!(recovered.next_request().unwrap(), None);
    let new_id = recovered.submit(title("new edit")).unwrap();
    assert_ne!(new_id, old_id);
    assert_eq!(recovered.next_request().unwrap().unwrap().key.counter, 2);
}

#[test]
fn checkpoint_rejection_and_rebase_conflicts_remain_recoverable() {
    let mut original = projection();
    let id = original.submit(create("a")).unwrap();
    let request = original.next_request().unwrap().unwrap();
    original.submit(title("dependent")).unwrap();
    original
        .reject(
            &request.key,
            DocumentCommandError::InvalidBatch("session refuses".into()),
        )
        .unwrap();
    let mut recovered = DocumentProjection::restore(
        ClientId::new("me").unwrap(),
        "workspace",
        &original.checkpoint("workspace").unwrap(),
    )
    .unwrap();
    assert_eq!(
        recovered.pending().collect::<Vec<_>>(),
        original.pending().collect::<Vec<_>>()
    );
    recovered.install_snapshot(snapshot("first")).unwrap();
    assert!(recovered.next_request().unwrap().is_none());
    recovered.withdraw(id).unwrap();
    assert!(matches!(
        recovered.pending().next().unwrap().issue,
        Some(EditIssue::RebaseConflict(_))
    ));
}

#[test]
fn checkpoints_reject_wrong_identity_corruption_unknown_schema_and_invalid_journal() {
    let mut original = projection();
    original.submit(create("a")).unwrap();
    original.next_request().unwrap().unwrap();
    let saved = original.checkpoint("workspace").unwrap();
    assert!(
        DocumentProjection::restore(ClientId::new("other").unwrap(), "workspace", &saved).is_err()
    );
    assert!(DocumentProjection::restore(ClientId::new("me").unwrap(), "other", &saved).is_err());
    assert!(original.checkpoint("").is_err());
    let value: serde_json::Value = serde_json::from_slice(&saved).unwrap();
    let mut cases = Vec::new();
    for other in [1, 3] {
        let mut bad = value.clone();
        bad["version"] = other.into();
        cases.push(bad);
    }
    let mut bad = value.clone();
    bad["extra"] = true.into();
    cases.push(bad);
    let mut bad = value.clone();
    bad["next_edit"] = 1.into();
    cases.push(bad);
    let mut bad = value.clone();
    bad["journal"][0]["status"]["id"] = 0.into();
    cases.push(bad);
    let mut bad = value.clone();
    bad["journal"][0]["status"]["key"]["client"] = "other".into();
    cases.push(bad);
    let mut bad = value.clone();
    bad["journal"][0]["status"]["key"]["counter"] = 0.into();
    cases.push(bad);
    let mut bad = value.clone();
    bad["journal"][0]["status"]["key"] = serde_json::Value::Null;
    cases.push(bad);
    let mut bad = value.clone();
    bad["journal"][0]["status"]["recovering"] = true.into();
    cases.push(bad);
    let mut bad = value.clone();
    bad["journal"][0]["accepted_once"] = true.into();
    bad["journal"][0]["status"]["key"] = serde_json::Value::Null;
    cases.push(bad);
    let mut bad = value.clone();
    bad["journal"][0]["definitively_rejected"] = true.into();
    cases.push(bad);
    let mut bad = value.clone();
    bad["confirmed"]["sequence"] = 1.into();
    cases.push(bad);
    let mut bad = value.clone();
    bad["journal"] = serde_json::json!([value["journal"][0], value["journal"][0]]);
    cases.push(bad);
    let mut bad = value.clone();
    bad["journal"] = serde_json::Value::Array(vec![value["journal"][0].clone(); 257]);
    cases.push(bad);
    for (index, value) in cases.into_iter().enumerate() {
        assert!(
            DocumentProjection::restore(
                ClientId::new("me").unwrap(),
                "workspace",
                &serde_json::to_vec(&value).unwrap()
            )
            .is_err(),
            "invalid checkpoint {index}"
        );
    }
    assert!(
        DocumentProjection::restore(
            ClientId::new("me").unwrap(),
            "workspace",
            &saved[..saved.len() - 1]
        )
        .is_err()
    );
    let mut trailing = saved;
    trailing.extend_from_slice(b"{}");
    assert!(
        DocumentProjection::restore(ClientId::new("me").unwrap(), "workspace", &trailing).is_err()
    );
}

#[test]
fn restored_checkpoints_enforce_batch_journal_and_file_limits() {
    let mut original = projection();
    original.submit(create("a")).unwrap();
    let value: serde_json::Value =
        serde_json::from_slice(&original.checkpoint("workspace").unwrap()).unwrap();
    let restore = |value: &serde_json::Value| {
        DocumentProjection::restore(
            ClientId::new("me").unwrap(),
            "workspace",
            &serde_json::to_vec(value).unwrap(),
        )
    };
    let mut oversized = value.clone();
    oversized["journal"][0]["batch"]["operations"][0]["panel"]["title"] =
        "x".repeat(1024 * 1024).into();
    assert!(matches!(
        restore(&oversized),
        Err(ProjectionError::LimitExceeded)
    ));
    let mut many = value;
    let mut entry = many["journal"][0].clone();
    entry["batch"]["operations"][0]["panel"]["title"] = "x".repeat(980_000).into();
    let entries: Vec<_> = (1..=9)
        .map(|id| {
            let mut entry = entry.clone();
            entry["status"]["id"] = id.into();
            entry
        })
        .collect();
    many["next_edit"] = 10.into();
    many["journal"] = entries.into();
    assert!(matches!(
        restore(&many),
        Err(ProjectionError::LimitExceeded)
    ));
    assert!(matches!(
        DocumentProjection::restore(
            ClientId::new("me").unwrap(),
            "workspace",
            &vec![b' '; cate_client::MAX_DOCUMENT_CHECKPOINT_BYTES + 1]
        ),
        Err(ProjectionError::LimitExceeded)
    ));
}

#[test]
fn counter_membership_cannot_erase_a_definitively_rejected_batch_on_restart() {
    let mut original = projection();
    let id = original.submit(create("a")).unwrap();
    let request = original.next_request().unwrap().unwrap();
    original
        .reject(&request.key, DocumentCommandError::DuplicateConflict)
        .unwrap();
    let saved = original.checkpoint("workspace").unwrap();
    let mut recovered =
        DocumentProjection::restore(ClientId::new("me").unwrap(), "workspace", &saved).unwrap();
    let mut different = snapshot("first");
    different
        .document
        .apply_batch(&create("different"), |_| Ok(()))
        .unwrap();
    different.sequence = 1;
    different.durable_through = 1;
    different
        .client_counters
        .insert(request.key.client.clone(), 1);
    recovered.install_snapshot(different).unwrap();
    assert_eq!(recovered.pending().count(), 1);
    assert_eq!(
        recovered.pending().next().unwrap().issue,
        Some(EditIssue::Rejected(DocumentCommandError::DuplicateConflict))
    );
    assert!(
        !recovered
            .visible()
            .panels
            .contains_key(&PanelId::new("a").unwrap())
    );
    let saved = recovered.checkpoint("workspace").unwrap();
    let mut again =
        DocumentProjection::restore(ClientId::new("me").unwrap(), "workspace", &saved).unwrap();
    assert_eq!(again.pending().count(), 1);
    again.withdraw(id).unwrap();
    assert_eq!(again.pending().count(), 0);
}

#[test]
fn matching_ordered_event_resolves_rejection_provenance_before_checkpointing() {
    let mut original = projection();
    original.submit(create("a")).unwrap();
    let request = original.next_request().unwrap().unwrap();
    original
        .reject(&request.key, DocumentCommandError::DuplicateConflict)
        .unwrap();
    // Exact ordered content is stronger evidence than counter-only membership.
    original.apply_event(applied(&request, 1)).unwrap();
    assert!(original.pending().next().unwrap().issue.is_none());
    let mut recovered = DocumentProjection::restore(
        ClientId::new("me").unwrap(),
        "workspace",
        &original.checkpoint("workspace").unwrap(),
    )
    .unwrap();
    let mut proof = recovered.confirmed().clone();
    proof.durable_through = 1;
    recovered.install_snapshot(proof).unwrap();
    assert_eq!(recovered.pending().count(), 0);
}

#[test]
fn process_recovery_refuses_runtime_rollback_below_observed_durable_history() {
    let original = seeded();
    let saved = original.checkpoint("workspace").unwrap();
    let mut recovered =
        DocumentProjection::restore(ClientId::new("me").unwrap(), "workspace", &saved).unwrap();
    let visible = recovered.visible().clone();
    let confirmed = recovered.confirmed().clone();
    assert_eq!(
        recovered.install_snapshot(snapshot("restarted")),
        Err(ProjectionError::DurableHistoryMissing {
            retained_through: 1,
            offered_through: 0,
            quarantined: false,
        })
    );
    // Matching total sequence from a different client does not prove the old
    // client's durably recorded operation still exists.
    let mut replaced = snapshot("restarted");
    replaced.document = visible.clone();
    replaced.sequence = 1;
    replaced.durable_through = 1;
    replaced
        .client_counters
        .insert(ClientId::new("other").unwrap(), 1);
    assert_eq!(
        recovered.install_snapshot(replaced),
        Err(ProjectionError::DurableHistoryMissing {
            retained_through: 1,
            offered_through: 1,
            quarantined: false,
        })
    );
    assert_eq!(recovered.visible(), &visible);
    assert_eq!(recovered.confirmed(), &confirmed);
    assert!(recovered.needs_snapshot());
    let mut valid = confirmed;
    valid.epoch = EpochId::new("restarted").unwrap();
    recovered.install_snapshot(valid).unwrap();
    assert!(!recovered.needs_snapshot());
}

#[test]
fn retained_changes_reconcile_restored_uncertain_work_before_more_sends() {
    let mut client = projection();
    client.submit(create("a")).unwrap();
    let original = client.next_request().unwrap().unwrap();
    let checkpoint = client.checkpoint("workspace").unwrap();
    let mut restored =
        DocumentProjection::restore(ClientId::new("me").unwrap(), "workspace", &checkpoint)
            .unwrap();
    restored
        .install_changes(cate_protocol::DocumentChanges {
            epoch: original.epoch.clone(),
            after: 0,
            sequence: 1,
            durable_through: 1,
            changes: vec![applied(&original, 1)],
            warnings: vec![],
            persistence_problem: None,
            editor_reveals: Default::default(),
        })
        .unwrap();
    assert_eq!(restored.confirmed().sequence, 1);
    assert_eq!(
        restored.confirmed().client_counters[&original.key.client],
        1
    );
    assert_eq!(restored.pending().count(), 0);
    assert!(restored.next_request().unwrap().is_none());
}

#[test]
fn malformed_retained_changes_never_partially_replace_projection_or_journal() {
    let mut source = projection();
    source.submit(create("a")).unwrap();
    let original = source.next_request().unwrap().unwrap();
    let valid = cate_protocol::DocumentChanges {
        epoch: original.epoch.clone(),
        after: 0,
        sequence: 1,
        durable_through: 1,
        changes: vec![applied(&original, 1)],
        warnings: vec![],
        persistence_problem: None,
        editor_reveals: Default::default(),
    };
    let checkpoint = source.checkpoint("workspace").unwrap();
    for mode in 0..8 {
        let mut client =
            DocumentProjection::restore(ClientId::new("me").unwrap(), "workspace", &checkpoint)
                .unwrap();
        let mut changes = valid.clone();
        match mode {
            0 => changes.after = 1,
            1 => changes.epoch = EpochId::new("other").unwrap(),
            2 => changes.sequence = 2,
            3 => changes.durable_through = 2,
            4 => {
                changes.changes[0] = DocumentEvent::Durable {
                    epoch: original.epoch.clone(),
                    through: 1,
                }
            }
            5 => {
                if let DocumentEvent::Applied { key, .. } = &mut changes.changes[0] {
                    key.counter = 2;
                }
            }
            6 => {
                changes.sequence = 2;
                let mut second = original.clone();
                second.key.counter = 2;
                second.batch = create("a");
                changes.changes.push(applied(&second, 2)); // first valid, second fails structure
            }
            7 => {
                if let DocumentEvent::Applied { epoch, .. } = &mut changes.changes[0] {
                    *epoch = EpochId::new("other").unwrap();
                }
            }
            _ => unreachable!(),
        }
        assert!(client.install_changes(changes).is_err(), "mode {mode}");
        assert_eq!(
            client.checkpoint("workspace").unwrap(),
            checkpoint,
            "mode {mode}"
        );
    }
}

fn retired_snapshot(confirmed: &DocumentSnapshot, retired: u64) -> DocumentSnapshot {
    let mut next = confirmed.clone();
    next.epoch = EpochId::new("restarted").unwrap();
    next.client_counters.clear();
    next.retired_counters = retired;
    next
}

#[test]
fn retired_peer_counters_must_be_covered_by_the_retired_sum() {
    let mut client = seeded();
    let confirmed = client.confirmed().clone();
    // Counters plus the retired sum must still add up to the sequence.
    assert_eq!(
        client.install_snapshot(retired_snapshot(&confirmed, 0)),
        Err(ProjectionError::InvalidSnapshot)
    );
    // Moving the peer's counter to another client does not prove retirement.
    let mut moved = retired_snapshot(&confirmed, 0);
    moved
        .client_counters
        .insert(ClientId::new("other").unwrap(), 1);
    assert!(matches!(
        client.install_snapshot(moved),
        Err(ProjectionError::DurableHistoryMissing { .. })
    ));
    client
        .install_snapshot(retired_snapshot(&confirmed, 1))
        .unwrap();
    assert!(!client.needs_snapshot());
    assert_eq!(client.confirmed().retired_counters, 1);
}

#[test]
fn a_retired_own_counter_restarts_after_durable_edits() {
    let mut client = projection();
    client.submit(create("a")).unwrap();
    let first = client.next_request().unwrap().unwrap();
    client.apply_event(applied(&first, 1)).unwrap();
    client
        .apply_event(DocumentEvent::Durable {
            epoch: first.epoch.clone(),
            through: 1,
        })
        .unwrap();
    client.submit(title("draft")).unwrap();
    let confirmed = client.confirmed().clone();
    client
        .install_snapshot(retired_snapshot(&confirmed, 1))
        .unwrap();
    let next = client.next_request().unwrap().unwrap();
    assert_eq!((next.key.counter, next.base_sequence), (1, 1));
}

#[test]
fn a_retired_own_counter_with_an_uncertain_edit_stops_for_recovery() {
    let mut client = projection();
    client.submit(create("a")).unwrap();
    let first = client.next_request().unwrap().unwrap();
    client.apply_event(applied(&first, 1)).unwrap();
    client
        .apply_event(DocumentEvent::Durable {
            epoch: first.epoch.clone(),
            through: 1,
        })
        .unwrap();
    client.submit(title("draft")).unwrap();
    let sent = client.next_request().unwrap().unwrap();
    assert_eq!(sent.key.counter, 2);
    let confirmed = client.confirmed().clone();
    let visible = client.visible().clone();
    assert_eq!(
        client.install_snapshot(retired_snapshot(&confirmed, 1)),
        Err(ProjectionError::IdentityRetired { uncertain: 1 })
    );
    assert!(client.needs_snapshot());
    assert_eq!(client.confirmed(), &confirmed);
    assert_eq!(client.visible(), &visible);
}

#[test]
fn undo_restores_a_relation_changed_by_choosing_its_pair_again() {
    use cate_model::{Relation, RelationId};
    let mut base = snapshot("first");
    base.document.apply_batch(&create("a"), |_| Ok(())).unwrap();
    let mut second = create("b");
    let Operation::CreatePanel { target, .. } = &mut second.operations[0] else {
        unreachable!()
    };
    *target = PlacementTarget::window(WindowId::main());
    let Operation::CreatePanel { panel, .. } = &mut second.operations[0] else {
        unreachable!()
    };
    panel.kind = PanelKind::Terminal;
    let original = Relation {
        from: PanelId::new("a").unwrap().into(),
        to: PanelId::new("b").unwrap().into(),
        from_side: None,
        to_side: None,
        waypoint: None,
    };
    let existing = RelationId::new("existing").unwrap();
    second.operations.push(Operation::AddRelation {
        id: existing.clone(),
        relation: original.clone(),
    });
    base.document.apply_batch(&second, |_| Ok(())).unwrap();
    let mut client = DocumentProjection::new(ClientId::new("me").unwrap(), base).unwrap();

    // The same pair with sides: one connection, updated.
    let reselected = Relation {
        from_side: Some(cate_model::Side::Left),
        to_side: Some(cate_model::Side::Right),
        ..original.clone()
    };
    client
        .submit(batch(Operation::CompareRelation {
            id: RelationId::new("reselected").unwrap(),
            expected: None,
            replacement: Some(Box::new(reselected.clone())),
        }))
        .unwrap();
    let edit = client.next_request().unwrap().unwrap();
    client.apply_event(applied(&edit, 1)).unwrap();
    assert_eq!(
        client.confirmed().document.relations,
        BTreeMap::from([(existing.clone(), reselected)])
    );

    client
        .submit_layout_history(cate_client::LayoutHistoryDirection::Undo)
        .unwrap();
    let inverse = client.next_request().unwrap().unwrap();
    client.apply_event(applied(&inverse, 2)).unwrap();
    assert_eq!(
        client.confirmed().document.relations,
        BTreeMap::from([(existing, original)])
    );
}

#[test]
fn closing_a_canvas_after_moving_its_panels_undoes_and_redoes_as_one_step() {
    use cate_model::{CanvasId, NodeId, Rect};
    let rect = |x| Rect {
        x,
        y: 40.0,
        width: 300.0,
        height: 200.0,
    };
    let canvas_panel = |id: &str, canvas: &str| Operation::CreatePanel {
        id: PanelId::new(id).unwrap(),
        panel: Panel {
            kind: PanelKind::Canvas,
            title: id.into(),
            canvas: Some(CanvasId::new(canvas).unwrap()),
            worktree: None,
            fields: BTreeMap::new(),
        },
        target: PlacementTarget::window(WindowId::main()),
    };
    let on = |canvas: &str, id: &str, x| PlacementTarget::CanvasNode {
        canvas: CanvasId::new(canvas).unwrap(),
        node: NodeId::new(id).unwrap(),
        stack: DockId::new(id).unwrap(),
        rect: rect(x),
    };
    let mut base = snapshot("first");
    let mut operations = vec![canvas_panel("first", "one"), canvas_panel("second", "two")];
    for (id, x) in [("editor", 20.0), ("review", 400.0)] {
        operations.push(Operation::CreatePanel {
            id: PanelId::new(id).unwrap(),
            panel: Panel {
                kind: PanelKind::Editor,
                title: id.into(),
                canvas: None,
                worktree: None,
                fields: BTreeMap::new(),
            },
            target: on("one", id, x),
        });
    }
    base.document
        .apply_batch(
            &Batch {
                operations,
                discard: Default::default(),
            },
            |_| Ok(()),
        )
        .unwrap();
    let original = base.document.clone();
    let mut client = DocumentProjection::new(ClientId::new("me").unwrap(), base).unwrap();

    client
        .submit(Batch {
            operations: vec![
                Operation::MovePanel {
                    id: PanelId::new("editor").unwrap(),
                    target: on("two", "moved-editor", 20.0),
                },
                Operation::MovePanel {
                    id: PanelId::new("review").unwrap(),
                    target: on("two", "moved-review", 400.0),
                },
                Operation::RemovePanel {
                    id: PanelId::new("first").unwrap(),
                },
            ],
            discard: Default::default(),
        })
        .unwrap();
    let edit = client.next_request().unwrap().unwrap();
    client.apply_event(applied(&edit, 1)).unwrap();
    let closed = client.confirmed().document.clone();
    assert!(!closed.panels.contains_key(&PanelId::new("first").unwrap()));
    assert!(!closed.canvases.contains_key(&CanvasId::new("one").unwrap()));
    assert_eq!(
        closed.canvases[&CanvasId::new("two").unwrap()].nodes.len(),
        2
    );

    client
        .submit_layout_history(cate_client::LayoutHistoryDirection::Undo)
        .unwrap();
    let undo = client.next_request().unwrap().unwrap();
    client.apply_event(applied(&undo, 2)).unwrap();
    assert_eq!(client.confirmed().document, original);

    client
        .submit_layout_history(cate_client::LayoutHistoryDirection::Redo)
        .unwrap();
    let redo = client.next_request().unwrap().unwrap();
    client.apply_event(applied(&redo, 3)).unwrap();
    assert_eq!(client.confirmed().document, closed);
}
