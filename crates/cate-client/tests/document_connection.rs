use cate_client::{
    DocumentConnection, DocumentConnectionId, DocumentConnectionIssue as Issue,
    DocumentConnectionState as State, DocumentOutbound, EditState, ProjectionError,
};
use cate_model::{
    Batch, ClientId, DockId, Document, EpochId, Operation, Panel, PanelId, PanelKind,
    PlacementTarget, WindowId,
};
use cate_protocol::{
    DocumentAck, DocumentCommandError, DocumentEvent, DocumentFeedFailure, DocumentFeedItem,
    DocumentMutation, DocumentPollReply, DocumentRpcResult, DocumentSnapshot, DocumentSubscribed,
    Message, Reply, RpcError, RpcErrorCode, document_rpc as rpc,
};
use serde::Serialize;
use serde_json::{Value, json};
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
fn create() -> Batch {
    create_panel(
        "panel",
        PlacementTarget::Window {
            window: WindowId::main(),
            stack: DockId::new("main").unwrap(),
        },
    )
}
fn create_panel(panel: &str, target: PlacementTarget) -> Batch {
    Batch {
        operations: vec![Operation::CreatePanel {
            id: PanelId::new(panel).unwrap(),
            panel: Panel {
                kind: PanelKind::Editor,
                title: "fixture".into(),
                canvas: None,
                worktree: None,
                fields: BTreeMap::new(),
            },
            target,
        }],
        discard: Default::default(),
    }
}
fn request(effects: &[DocumentOutbound], method: &str) -> (u64, Value) {
    let matches: Vec<_> = effects
        .iter()
        .filter_map(|effect| match &effect.message {
            Message::Request {
                id,
                method: name,
                params,
            } if name == method => Some((*id, params.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(matches.len(), 1, "{method}: {effects:?}");
    matches[0].clone()
}
fn deliver(
    core: &mut DocumentConnection,
    connection: DocumentConnectionId,
    id: u64,
    value: impl Serialize,
) {
    core.receive(
        connection,
        Message::Response {
            id,
            reply: Reply::Ok(serde_json::to_value(value).unwrap()),
        },
    )
    .unwrap();
}
fn remote(
    core: &mut DocumentConnection,
    connection: DocumentConnectionId,
    id: u64,
    code: RpcErrorCode,
) {
    core.receive(
        connection,
        Message::Response {
            id,
            reply: Reply::Error(RpcError {
                code,
                message: "fixture error".into(),
            }),
        },
    )
    .unwrap();
}
fn synchronize(
    core: &mut DocumentConnection,
    connection: DocumentConnectionId,
    snapshot: DocumentSnapshot,
) -> u64 {
    let effects = core.take_requests().unwrap();
    assert!(effects.iter().all(|effect| effect.connection == connection));
    let resume = effects.iter().any(|effect| matches!(&effect.message, Message::Request { method, .. } if method == rpc::RESUME));
    let (id, params) = request(&effects, if resume { rpc::RESUME } else { rpc::SUBSCRIBE });
    let subscription = params["subscription"].as_u64().unwrap();
    if resume {
        deliver(
            core,
            connection,
            id,
            DocumentRpcResult::<cate_protocol::DocumentResumed>::Value(
                cate_protocol::DocumentResumed {
                    subscription,
                    state: cate_protocol::DocumentResumeState::Snapshot(snapshot),
                },
            ),
        );
    } else {
        deliver(
            core,
            connection,
            id,
            DocumentRpcResult::Value(DocumentSubscribed {
                subscription,
                snapshot,
            }),
        );
    }
    assert_eq!(core.state(), State::Live);
    subscription
}
fn live() -> (DocumentConnection, DocumentConnectionId) {
    let mut core = DocumentConnection::new(ClientId::new("me").unwrap());
    let connection = core.attach().unwrap();
    synchronize(&mut core, connection, snapshot("first"));
    (core, connection)
}
fn applied(mutation: &DocumentMutation) -> DocumentEvent {
    DocumentEvent::Applied {
        epoch: mutation.epoch.clone(),
        sequence: 1,
        key: mutation.key.clone(),
        batch: mutation.batch.clone(),
    }
}

#[test]
fn snapshot_gates_sends_and_ack_event_orderings_converge_without_duplicate_requests() {
    for ack_first in [true, false] {
        let (mut core, connection) = live();
        core.submit(create()).unwrap();
        let effects = core.take_requests().unwrap();
        assert_eq!(effects.len(), 2);
        let (poll, params) = request(&effects, rpc::POLL);
        let (apply, params_apply) = request(&effects, rpc::APPLY);
        let mutation: DocumentMutation = serde_json::from_value(params_apply).unwrap();
        assert!(core.take_requests().unwrap().is_empty());
        let ack = DocumentRpcResult::Value(DocumentAck {
            epoch: mutation.epoch.clone(),
            sequence: 1,
            durable_through: 0,
            replayed: false,
        });
        let event = DocumentPollReply {
            subscription: params["subscription"].as_u64().unwrap(),
            cursor: 1,
            item: DocumentFeedItem::Event(applied(&mutation)),
        };
        if ack_first {
            deliver(&mut core, connection, apply, &ack);
            deliver(&mut core, connection, poll, event);
        } else {
            deliver(&mut core, connection, poll, event);
            deliver(&mut core, connection, apply, &ack);
        }
        let effects = core.take_requests().unwrap();
        assert_eq!(effects.len(), 1);
        let (poll, params) = request(&effects, rpc::POLL);
        assert_eq!(params["after"], 1);
        deliver(
            &mut core,
            connection,
            poll,
            DocumentPollReply {
                subscription: 1,
                cursor: 2,
                item: DocumentFeedItem::Event(DocumentEvent::Durable {
                    epoch: mutation.epoch,
                    through: 1,
                }),
            },
        );
        let projection = core.projection().unwrap();
        assert_eq!(projection.pending().count(), 0);
        assert_eq!(projection.confirmed().durable_through, 1);
    }
}

#[test]
fn subscription_and_poll_timeouts_retry_the_same_id_and_cursor() {
    let mut core = DocumentConnection::new(ClientId::new("me").unwrap());
    let connection = core.attach().unwrap();
    let (first, params) = request(&core.take_requests().unwrap(), rpc::SUBSCRIBE);
    remote(&mut core, connection, first, RpcErrorCode::DeadlineExceeded);
    let (retry, retry_params) = request(&core.take_requests().unwrap(), rpc::SUBSCRIBE);
    assert_ne!(first, retry);
    assert_eq!(params, retry_params);
    deliver(
        &mut core,
        connection,
        retry,
        DocumentRpcResult::Value(DocumentSubscribed {
            subscription: 1,
            snapshot: snapshot("first"),
        }),
    );
    let (poll, params) = request(&core.take_requests().unwrap(), rpc::POLL);
    remote(&mut core, connection, poll, RpcErrorCode::Cancelled);
    let (retry, retry_params) = request(&core.take_requests().unwrap(), rpc::POLL);
    assert_eq!(params, retry_params);
    deliver(
        &mut core,
        connection,
        retry,
        DocumentPollReply {
            subscription: 1,
            cursor: 0,
            item: DocumentFeedItem::Idle,
        },
    );
    let (_, params) = request(&core.take_requests().unwrap(), rpc::POLL);
    assert_eq!(params["after"], 0);
    // A late reply for retired work cannot replace the fresh snapshot.
    deliver(&mut core, connection, first, json!({"malformed":"retired"}));
    assert_eq!(core.state(), State::Live);
}

#[test]
fn cancelled_mutations_resynchronize_before_replaying_the_original_operation_key() {
    let (mut core, connection) = live();
    let edit = core.submit(create()).unwrap();
    let effects = core.take_requests().unwrap();
    let (apply, params) = request(&effects, rpc::APPLY);
    let (poll, _) = request(&effects, rpc::POLL);
    let original: DocumentMutation = serde_json::from_value(params).unwrap();
    remote(&mut core, connection, apply, RpcErrorCode::Cancelled);
    assert_eq!(core.state(), State::Synchronizing);
    assert_eq!(
        core.withdraw(edit),
        Err(Issue::Projection(ProjectionError::UnsafeWithdrawal))
    );
    let effects = core.take_requests().unwrap();
    assert!(
        effects
            .iter()
            .any(|effect| effect.message == Message::Cancel { id: poll })
    );
    let (subscribe, params) = request(&effects, rpc::SUBSCRIBE);
    assert_eq!(params["subscription"], 2);
    deliver(
        &mut core,
        connection,
        subscribe,
        DocumentRpcResult::Value(DocumentSubscribed {
            subscription: 2,
            snapshot: snapshot("first"),
        }),
    );
    let (_, params) = request(&core.take_requests().unwrap(), rpc::APPLY);
    let retried: DocumentMutation = serde_json::from_value(params).unwrap();
    assert_eq!(retried.key, original.key);
    assert_eq!(retried.batch, original.batch);
}

#[test]
fn reconnect_resends_an_unapplied_mutation_once_and_retires_it_after_confirmation() {
    let (mut core, old_connection) = live();
    core.submit(create()).unwrap();
    let (old_apply, params) = request(&core.take_requests().unwrap(), rpc::APPLY);
    let original: DocumentMutation = serde_json::from_value(params).unwrap();
    core.connection_lost(old_connection);
    assert_eq!(core.projection().unwrap().pending().count(), 1);
    assert!(core.take_requests().unwrap().is_empty());

    let connection = core.attach().unwrap();
    let subscription = synchronize(&mut core, connection, snapshot("first"));
    let effects = core.take_requests().unwrap();
    let (apply, params) = request(&effects, rpc::APPLY);
    let (poll, _) = request(&effects, rpc::POLL);
    let replay: DocumentMutation = serde_json::from_value(params).unwrap();
    assert_eq!(replay.key, original.key);
    assert_eq!(replay.batch, original.batch);
    assert_eq!(replay.base_sequence, 0);
    assert!(core.take_requests().unwrap().is_empty());

    let ack = DocumentRpcResult::Value(DocumentAck {
        epoch: replay.epoch.clone(),
        sequence: 1,
        durable_through: 1,
        replayed: false,
    });
    deliver(&mut core, old_connection, old_apply, &ack);
    assert_eq!(core.projection().unwrap().confirmed().sequence, 0);
    deliver(&mut core, connection, apply, &ack);
    deliver(
        &mut core,
        connection,
        poll,
        DocumentPollReply {
            subscription,
            cursor: 1,
            item: DocumentFeedItem::Event(applied(&replay)),
        },
    );
    let projection = core.projection().unwrap();
    assert_eq!(projection.confirmed().sequence, 1);
    assert_eq!(projection.pending().count(), 0);
    assert_eq!(projection.visible(), &projection.confirmed().document);
    assert!(
        projection
            .visible()
            .panels
            .contains_key(&PanelId::new("panel").unwrap())
    );
}

#[test]
fn injected_deadlines_cancel_only_known_requests_and_keep_mutation_outcomes_uncertain() {
    let (mut core, connection) = live();
    let edit = core.submit(create()).unwrap();
    let effects = core.take_requests().unwrap();
    let (apply, params) = request(&effects, rpc::APPLY);
    let (poll, params_poll) = request(&effects, rpc::POLL);
    let original: DocumentMutation = serde_json::from_value(params).unwrap();
    core.request_expired(connection, poll);
    let effects = core.take_requests().unwrap();
    let (retried, params_retry) = request(&effects, rpc::POLL);
    assert_eq!(params_retry, params_poll);
    assert!(
        effects
            .iter()
            .any(|effect| effect.message == Message::Cancel { id: poll })
    );
    core.request_expired(connection, apply);
    assert_eq!(core.state(), State::Synchronizing);
    assert_eq!(
        core.withdraw(edit),
        Err(Issue::Projection(ProjectionError::UnsafeWithdrawal))
    );
    let effects = core.take_requests().unwrap();
    for id in [apply, retried] {
        assert!(
            effects
                .iter()
                .any(|effect| effect.message == Message::Cancel { id })
        );
    }
    let (subscribe, params) = request(&effects, rpc::SUBSCRIBE);
    core.request_expired(connection, apply); // Retired requests cannot cancel the fresh subscription.
    deliver(
        &mut core,
        connection,
        subscribe,
        DocumentRpcResult::Value(DocumentSubscribed {
            subscription: params["subscription"].as_u64().unwrap(),
            snapshot: snapshot("first"),
        }),
    );
    let (_, params) = request(&core.take_requests().unwrap(), rpc::APPLY);
    assert_eq!(
        serde_json::from_value::<DocumentMutation>(params)
            .unwrap()
            .key,
        original.key
    );
}

/// A close waits for the runtime before it shows, and a lost connection
/// leaves everything open: the answers behind it are not used again later.
#[test]
fn a_held_removal_shows_once_accepted_and_is_not_sent_again_after_a_lost_connection() {
    let mut open = snapshot("first");
    open.document.apply_batch(&create(), |_| Ok(())).unwrap();
    let panel = PanelId::new("panel").unwrap();
    let remove = || Batch {
        operations: vec![Operation::RemovePanel { id: panel.clone() }],
        discard: [(panel.clone(), cate_model::Discard::Work("text".into()))].into(),
    };
    let shown = |core: &DocumentConnection| {
        let projection = core.projection().unwrap();
        (
            projection.visible().panels.contains_key(&panel),
            projection.pending().count(),
        )
    };
    for sent in [false, true] {
        let mut core = DocumentConnection::new(ClientId::new("me").unwrap());
        let connection = core.attach().unwrap();
        synchronize(&mut core, connection, open.clone());
        let edit = core.submit_held(remove()).unwrap();
        assert_eq!(shown(&core), (true, 1));
        if sent {
            request(&core.take_requests().unwrap(), rpc::APPLY);
            assert_eq!(shown(&core), (true, 1));
        }
        core.connection_lost(connection);
        let connection = core.attach().unwrap();
        synchronize(&mut core, connection, open.clone());
        assert_eq!(shown(&core), (true, 0));
        assert!(!core.projection().unwrap().exact_edit_accepted(edit));
        assert!(core.take_requests().unwrap().iter().all(|effect| {
            !matches!(&effect.message, Message::Request { method, .. } if method == rpc::APPLY)
        }));
    }

    let mut core = DocumentConnection::new(ClientId::new("me").unwrap());
    let connection = core.attach().unwrap();
    synchronize(&mut core, connection, open);
    let edit = core.submit_held(remove()).unwrap();
    let effects = core.take_requests().unwrap();
    let (poll, params) = request(&effects, rpc::POLL);
    let (_, apply) = request(&effects, rpc::APPLY);
    let mutation: DocumentMutation = serde_json::from_value(apply).unwrap();
    assert_eq!(mutation.batch, remove());
    deliver(
        &mut core,
        connection,
        poll,
        DocumentPollReply {
            subscription: params["subscription"].as_u64().unwrap(),
            cursor: 1,
            item: DocumentFeedItem::Event(applied(&mutation)),
        },
    );
    assert!(!shown(&core).0);
    assert!(core.projection().unwrap().exact_edit_accepted(edit));
}

#[test]
fn reconnect_snapshot_proves_a_lost_ack_and_old_generations_cannot_mutate_state() {
    let (mut core, old) = live();
    core.submit(create()).unwrap();
    let (apply, params) = request(&core.take_requests().unwrap(), rpc::APPLY);
    let original: DocumentMutation = serde_json::from_value(params).unwrap();
    core.connection_lost(old);
    assert_eq!(core.state(), State::Disconnected);
    assert!(core.take_requests().unwrap().is_empty());
    let connection = core.attach().unwrap();
    assert_ne!(connection, old);
    core.connection_lost(old);
    let mut persisted = snapshot("first");
    persisted
        .document
        .apply_batch(&original.batch, |_| Ok(()))
        .unwrap();
    persisted.sequence = 1;
    persisted.durable_through = 1;
    persisted.client_counters.insert(original.key.client, 1);
    synchronize(&mut core, connection, persisted);
    deliver(&mut core, old, apply, json!({"malformed":"old transport"}));
    assert_eq!(core.projection().unwrap().pending().count(), 0);
    assert_eq!(core.state(), State::Live);
    let effects = core.take_requests().unwrap();
    assert!(effects.iter().all(
        |effect| !matches!(&effect.message,Message::Request {method,..} if method==rpc::APPLY)
    ));
}

#[test]
fn changed_epoch_replays_confirmed_non_durable_work_without_allocating_another_key() {
    let (mut core, old) = live();
    core.submit(create()).unwrap();
    let effects = core.take_requests().unwrap();
    let (apply, params) = request(&effects, rpc::APPLY);
    let (poll, _) = request(&effects, rpc::POLL);
    let original: DocumentMutation = serde_json::from_value(params).unwrap();
    deliver(
        &mut core,
        old,
        apply,
        DocumentRpcResult::Value(DocumentAck {
            epoch: original.epoch.clone(),
            sequence: 1,
            durable_through: 0,
            replayed: false,
        }),
    );
    deliver(
        &mut core,
        old,
        poll,
        DocumentPollReply {
            subscription: 1,
            cursor: 1,
            item: DocumentFeedItem::Event(applied(&original)),
        },
    );
    assert!(matches!(
        core.projection().unwrap().pending().next().unwrap().state,
        EditState::Accepted { .. }
    ));
    core.connection_lost(old);
    let connection = core.attach().unwrap();
    synchronize(&mut core, connection, snapshot("restarted"));
    let (_, params) = request(&core.take_requests().unwrap(), rpc::APPLY);
    let replay: DocumentMutation = serde_json::from_value(params).unwrap();
    assert_eq!(replay.key, original.key);
    assert_ne!(replay.epoch, original.epoch);
    assert!(
        core.projection()
            .unwrap()
            .pending()
            .next()
            .unwrap()
            .recovering
    );
}

#[test]
fn lag_starts_a_new_subscription_but_size_and_authorization_failures_stop_automatic_sends() {
    let (mut core, connection) = live();
    let (poll, _) = request(&core.take_requests().unwrap(), rpc::POLL);
    deliver(
        &mut core,
        connection,
        poll,
        DocumentPollReply {
            subscription: 1,
            cursor: 1,
            item: DocumentFeedItem::ResyncRequired(DocumentFeedFailure::Lagged { missed: 7 }),
        },
    );
    assert_eq!(core.state(), State::Synchronizing);
    let (subscribe, params) = request(&core.take_requests().unwrap(), rpc::SUBSCRIBE);
    assert_eq!(params["subscription"], 2);
    remote(&mut core, connection, subscribe, RpcErrorCode::Unauthorized);
    assert_eq!(core.state(), State::Blocked);
    assert!(core.take_requests().unwrap().is_empty());
    let (mut core, connection) = live();
    let (poll, _) = request(&core.take_requests().unwrap(), rpc::POLL);
    deliver(
        &mut core,
        connection,
        poll,
        DocumentPollReply {
            subscription: 1,
            cursor: 1,
            item: DocumentFeedItem::ResyncRequired(DocumentFeedFailure::TooLarge),
        },
    );
    assert_eq!(core.state(), State::Blocked);
    let effects = core.take_requests().unwrap();
    request(&effects, rpc::UNSUBSCRIBE);
    assert!(core.take_requests().unwrap().is_empty());
    assert!(matches!(
        core.issue(),
        Some(Issue::Feed(DocumentFeedFailure::TooLarge))
    ));
}

#[test]
fn malformed_cursors_are_not_acknowledged_and_persistence_limits_do_not_resync_in_a_loop() {
    let (mut core, connection) = live();
    let (poll, _) = request(&core.take_requests().unwrap(), rpc::POLL);
    assert_eq!(
        core.receive(
            connection,
            Message::Response {
                id: poll,
                reply: Reply::Ok(
                    serde_json::to_value(DocumentPollReply {
                        subscription: 1,
                        cursor: 7,
                        item: DocumentFeedItem::Idle
                    })
                    .unwrap()
                )
            }
        ),
        Err(Issue::MalformedReply)
    );
    assert_eq!(core.state(), State::Blocked);
    request(&core.take_requests().unwrap(), rpc::UNSUBSCRIBE);
    for error in [
        DocumentCommandError::LimitExceeded,
        DocumentCommandError::PersistenceBlocked,
        DocumentCommandError::PersistenceFailure,
        DocumentCommandError::Stopped,
    ] {
        let (mut core, connection) = live();
        core.submit(create()).unwrap();
        let (apply, _) = request(&core.take_requests().unwrap(), rpc::APPLY);
        deliver(
            &mut core,
            connection,
            apply,
            DocumentRpcResult::<DocumentAck>::Rejected(error),
        );
        assert_eq!(core.state(), State::Blocked);
        let effects = core.take_requests().unwrap();
        assert!(effects.iter().all(|effect|!matches!(&effect.message,Message::Request {method,..} if method==rpc::SUBSCRIBE || method==rpc::APPLY)));
        assert!(core.take_requests().unwrap().is_empty());
        assert_eq!(core.projection().unwrap().pending().count(), 1);
    }
}

#[test]
fn definitive_domain_rejections_remain_visible_and_can_be_withdrawn_without_resubmitting() {
    let (mut core, connection) = live();
    let edit = core.submit(create()).unwrap();
    let (apply, _) = request(&core.take_requests().unwrap(), rpc::APPLY);
    let reason = DocumentCommandError::InvalidBatch("owning guard rejected the edit".into());
    deliver(
        &mut core,
        connection,
        apply,
        DocumentRpcResult::<DocumentAck>::Rejected(reason.clone()),
    );
    assert_eq!(core.state(), State::Live);
    assert!(core.projection().unwrap().visible().panels.is_empty());
    assert!(matches!(core.issue(),Some(Issue::Domain(error)) if error==&reason));
    assert!(core.take_requests().unwrap().is_empty());
    core.withdraw(edit).unwrap();
    assert_eq!(core.projection().unwrap().pending().count(), 0);
}

fn large_change() -> Batch {
    let mut batch = create();
    if let Operation::CreatePanel { panel, .. } = &mut batch.operations[0] {
        panel.fields.insert("data".into(), json!(""));
    }
    let overhead = serde_json::to_vec(&batch).unwrap().len();
    if let Operation::CreatePanel { panel, .. } = &mut batch.operations[0] {
        panel.fields.insert(
            "data".into(),
            json!("x".repeat(cate_protocol::MAX_CONTROL_BYTES - overhead - 16)),
        );
    }
    batch
}

#[test]
fn control_size_preflight_prepares_upload_without_losing_the_optimistic_edit() {
    let (mut core, _) = live();
    core.submit(large_change()).unwrap();
    let effects = core.take_requests().unwrap();
    let (_, params) = request(&effects, rpc::PREPARE_UPLOAD);
    assert!(params["length"].as_u64().unwrap() > cate_protocol::MAX_CONTROL_BYTES as u64);
    assert_eq!(core.state(), State::Live);
    assert_eq!(core.projection().unwrap().visible().panels.len(), 1);
    assert_eq!(core.projection().unwrap().pending().count(), 1);
    assert!(core.take_requests().unwrap().is_empty());
}

fn start_bulk(
    core: &mut DocumentConnection,
    connection: DocumentConnectionId,
    bytes: &[u8],
) -> cate_client::DocumentBulkFetch {
    let effects = core.take_requests().unwrap();
    let (id, _) = request(&effects, rpc::SUBSCRIBE);
    offer_bulk_snapshot(core, connection, id, bytes)
}

fn offer_bulk_snapshot(
    core: &mut DocumentConnection,
    connection: DocumentConnectionId,
    id: u64,
    bytes: &[u8],
) -> cate_client::DocumentBulkFetch {
    use sha2::{Digest, Sha256};
    let handle = cate_protocol::BulkHandle {
        ticket: cate_protocol::BulkTicket::from_bytes([7; 16]),
        descriptor: cate_protocol::BulkDescriptor {
            id: 1,
            length: bytes.len() as u64,
            sha256: Sha256::digest(bytes).into(),
        },
    };
    deliver(
        core,
        connection,
        id,
        DocumentRpcResult::<DocumentSubscribed>::Bulk(handle),
    );
    assert_eq!(core.state(), State::Synchronizing);
    assert!(core.take_requests().unwrap().is_empty());
    core.take_bulk_fetch().unwrap()
}

#[test]
fn bulk_snapshot_requires_verification_and_release_before_polling_or_mutating() {
    let mut core = DocumentConnection::new(ClientId::new("me").unwrap());
    let connection = core.attach().unwrap();
    let bytes = serde_json::to_vec(&DocumentSubscribed {
        subscription: 1,
        snapshot: snapshot("bulk"),
    })
    .unwrap();
    let fetch = start_bulk(&mut core, connection, &bytes);
    assert!(core.projection().is_none());
    assert!(core.take_bulk_fetch().is_none());
    core.complete_bulk_fetch(&fetch, &bytes).unwrap();
    assert_eq!(core.state(), State::Live);
    core.submit(create()).unwrap();
    let effects = core.take_requests().unwrap();
    let (release, params) = request(&effects, rpc::RELEASE_BULK);
    assert_eq!(effects.len(), 1);
    assert_eq!(params, serde_json::to_value(&fetch.handle).unwrap());
    assert!(core.take_requests().unwrap().is_empty());
    core.request_expired(connection, release);
    let effects = core.take_requests().unwrap();
    let (retry, _) = request(&effects, rpc::RELEASE_BULK);
    deliver(&mut core, connection, retry, false); // idempotent release
    let effects = core.take_requests().unwrap();
    request(&effects, rpc::POLL);
    request(&effects, rpc::APPLY);
}

#[test]
fn bulk_rejects_wrong_digest_length_json_subscription_and_invalid_projection() {
    for mode in 0..5 {
        let mut core = DocumentConnection::new(ClientId::new("me").unwrap());
        let connection = core.attach().unwrap();
        let mut state = snapshot("bulk");
        if mode == 4 {
            state.sequence = 1;
        }
        let mut bytes = if mode == 2 {
            b"not json".to_vec()
        } else {
            serde_json::to_vec(&DocumentSubscribed {
                subscription: if mode == 3 { 2 } else { 1 },
                snapshot: state,
            })
            .unwrap()
        };
        let fetch = start_bulk(&mut core, connection, &bytes);
        if mode == 0 {
            bytes[0] ^= 1;
        }
        if mode == 1 {
            bytes.pop();
        }
        assert!(core.complete_bulk_fetch(&fetch, &bytes).is_err());
        assert_eq!(core.state(), State::Blocked);
        assert!(core.projection().is_none());
        let effects = core.take_requests().unwrap();
        request(&effects, rpc::RELEASE_BULK);
        request(&effects, rpc::UNSUBSCRIBE);
    }
}

#[test]
fn failed_or_obsolete_bulk_fetch_preserves_edits_and_cannot_replace_a_new_connection() {
    let (mut core, connection) = live();
    let edit = core.submit(create()).unwrap();
    core.resynchronize().unwrap();
    let bytes = serde_json::to_vec(&DocumentSubscribed {
        subscription: 2,
        snapshot: snapshot("first"),
    })
    .unwrap();
    let fetch = start_bulk(&mut core, connection, &bytes);
    core.bulk_fetch_failed(&fetch);
    let effects = core.take_requests().unwrap();
    let (id, _) = request(&effects, rpc::RELEASE_BULK);
    assert!(!effects.iter().any(
        |effect| matches!(&effect.message, Message::Request {method,..} if method == rpc::SUBSCRIBE)
    ));
    deliver(&mut core, connection, id, true);
    let effects = core.take_requests().unwrap();
    let (_, params) = request(&effects, rpc::SUBSCRIBE);
    assert_eq!(params["subscription"], 3);
    let replacement = core.attach().unwrap();
    core.complete_bulk_fetch(&fetch, &bytes).unwrap();
    core.bulk_fetch_failed(&fetch);
    assert_eq!(core.state(), State::Synchronizing);
    synchronize(&mut core, replacement, snapshot("next"));
    assert_eq!(
        core.projection().unwrap().pending().next().unwrap().id,
        edit
    );
}

#[test]
fn bulk_event_advances_its_cursor_only_after_verified_delivery_and_release() {
    use sha2::{Digest, Sha256};
    let (mut core, connection) = live();
    let (poll, _) = request(&core.take_requests().unwrap(), rpc::POLL);
    let payload = DocumentPollReply {
        subscription: 1,
        cursor: 1,
        item: DocumentFeedItem::Event(DocumentEvent::Applied {
            epoch: snapshot("first").epoch,
            sequence: 1,
            key: cate_protocol::OperationKey {
                client: ClientId::new("other").unwrap(),
                counter: 1,
            },
            batch: create(),
        }),
    };
    let bytes = serde_json::to_vec(&payload).unwrap();
    let handle = cate_protocol::BulkHandle {
        ticket: cate_protocol::BulkTicket::from_bytes([8; 16]),
        descriptor: cate_protocol::BulkDescriptor {
            id: 2,
            length: bytes.len() as u64,
            sha256: Sha256::digest(&bytes).into(),
        },
    };
    deliver(
        &mut core,
        connection,
        poll,
        DocumentPollReply {
            subscription: 1,
            cursor: 1,
            item: DocumentFeedItem::Bulk(handle),
        },
    );
    let fetch = core.take_bulk_fetch().unwrap();
    assert_eq!(
        fetch.kind,
        cate_client::DocumentBulkKind::Poll {
            after: 0,
            cursor: 1
        }
    );
    assert_eq!(core.projection().unwrap().confirmed().sequence, 0);
    assert!(core.take_requests().unwrap().is_empty());
    core.complete_bulk_fetch(&fetch, &bytes).unwrap();
    assert_eq!(core.projection().unwrap().confirmed().sequence, 1);
    let effects = core.take_requests().unwrap();
    let (release, _) = request(&effects, rpc::RELEASE_BULK);
    assert_eq!(effects.len(), 1);
    deliver(&mut core, connection, release, true);
    let (_, params) = request(&core.take_requests().unwrap(), rpc::POLL);
    assert_eq!(params["after"], 1);
    core.complete_bulk_fetch(&fetch, &bytes).unwrap(); // obsolete duplicate
    assert_eq!(core.projection().unwrap().confirmed().sequence, 1);
}

#[test]
fn bulk_event_rejects_payload_cursor_subscription_kind_and_digest_mismatches() {
    use sha2::{Digest, Sha256};
    for mode in 0..5 {
        let (mut core, connection) = live();
        let (poll, _) = request(&core.take_requests().unwrap(), rpc::POLL);
        let mut payload = DocumentPollReply {
            subscription: if mode == 0 { 2 } else { 1 },
            cursor: if mode == 1 { 2 } else { 1 },
            item: DocumentFeedItem::Event(DocumentEvent::Applied {
                epoch: snapshot("first").epoch,
                sequence: 1,
                key: cate_protocol::OperationKey {
                    client: ClientId::new("other").unwrap(),
                    counter: 1,
                },
                batch: create(),
            }),
        };
        let mut handle = cate_protocol::BulkHandle {
            ticket: cate_protocol::BulkTicket::from_bytes([9; 16]),
            descriptor: cate_protocol::BulkDescriptor {
                id: 2,
                length: 0,
                sha256: [0; 32],
            },
        };
        if mode == 2 {
            payload.item = DocumentFeedItem::Bulk(handle.clone());
        }
        if mode == 3 {
            payload.item = DocumentFeedItem::Idle;
        }
        let mut bytes = serde_json::to_vec(&payload).unwrap();
        handle.descriptor.length = bytes.len() as u64;
        handle.descriptor.sha256 = Sha256::digest(&bytes).into();
        deliver(
            &mut core,
            connection,
            poll,
            DocumentPollReply {
                subscription: 1,
                cursor: 1,
                item: DocumentFeedItem::Bulk(handle),
            },
        );
        let fetch = core.take_bulk_fetch().unwrap();
        if mode == 4 {
            bytes[0] ^= 1;
        }
        assert!(core.complete_bulk_fetch(&fetch, &bytes).is_err());
        assert_eq!(core.state(), State::Blocked);
        assert_eq!(core.projection().unwrap().confirmed().sequence, 0);
        let effects = core.take_requests().unwrap();
        request(&effects, rpc::RELEASE_BULK);
        request(&effects, rpc::UNSUBSCRIBE);
    }
}

#[test]
fn process_restore_discards_transport_state_and_reconciles_the_original_mutation() {
    let (mut original, connection) = live();
    original.submit(create()).unwrap();
    let effects = original.take_requests().unwrap();
    let (_, mutation) = request(&effects, rpc::APPLY);
    let mutation: DocumentMutation = serde_json::from_value(mutation).unwrap();
    // Both a live poll and uncertain mutation are outstanding at process loss.
    request(&effects, rpc::POLL);
    let checkpoint = original.checkpoint("machine/workspace").unwrap();
    let mut restored = DocumentConnection::restore(
        ClientId::new("me").unwrap(),
        "machine/workspace",
        &checkpoint,
    )
    .unwrap();
    assert_eq!(restored.state(), State::Disconnected);
    assert!(restored.take_requests().unwrap().is_empty());
    assert!(restored.projection().unwrap().needs_snapshot());
    assert_eq!(
        restored.projection().unwrap().visible(),
        original.projection().unwrap().visible()
    );
    let attached = restored.attach().unwrap();
    assert_eq!(restored.state(), State::Synchronizing);
    let effects = restored.take_requests().unwrap();
    assert_eq!(
        effects.len(),
        1,
        "old cancels, polls and tickets cannot survive restart"
    );
    let (id, params) = request(&effects, rpc::RESUME);
    assert_eq!(id, 1);
    assert_eq!(params["subscription"], 1);
    let mut proof = snapshot("first");
    proof
        .document
        .apply_batch(&mutation.batch, |_| Ok(()))
        .unwrap();
    proof.sequence = 1;
    proof.durable_through = 1;
    proof.client_counters.insert(mutation.key.client, 1);
    deliver(
        &mut restored,
        attached,
        id,
        DocumentRpcResult::<cate_protocol::DocumentResumed>::Value(
            cate_protocol::DocumentResumed {
                subscription: 1,
                state: cate_protocol::DocumentResumeState::Snapshot(proof),
            },
        ),
    );
    assert_eq!(restored.state(), State::Live);
    assert_eq!(restored.projection().unwrap().pending().count(), 0);
    let effects = restored.take_requests().unwrap();
    assert_eq!(effects.len(), 1);
    request(&effects, rpc::POLL);
    // Saving a restored controller also needs no active connection.
    restored.connection_lost(attached);
    let saved = restored.checkpoint("machine/workspace").unwrap();
    let again =
        DocumentConnection::restore(ClientId::new("me").unwrap(), "machine/workspace", &saved)
            .unwrap();
    assert_eq!(again.projection().unwrap().confirmed().sequence, 1);
    assert!(
        DocumentConnection::new(ClientId::new("me").unwrap())
            .checkpoint("machine/workspace")
            .is_err()
    );
    // Existing generation behavior remains scoped to its original controller.
    original.connection_lost(connection);
}

fn upload_handle(request: &cate_protocol::DocumentUploadRequest) -> cate_protocol::BulkHandle {
    cate_protocol::BulkHandle {
        ticket: cate_protocol::BulkTicket::from_bytes([8; 16]),
        descriptor: cate_protocol::BulkDescriptor {
            id: request.upload + 100,
            length: request.length,
            sha256: request.sha256,
        },
    }
}
fn prepared_upload(
    core: &mut DocumentConnection,
    connection: DocumentConnectionId,
) -> (Vec<DocumentOutbound>, cate_client::DocumentBulkUpload) {
    core.submit(large_change()).unwrap();
    let effects = core.take_requests().unwrap();
    let (id, params) = request(&effects, rpc::PREPARE_UPLOAD);
    let reservation: cate_protocol::DocumentUploadRequest = serde_json::from_value(params).unwrap();
    deliver(
        core,
        connection,
        id,
        DocumentRpcResult::Value(upload_handle(&reservation)),
    );
    let upload = core.take_bulk_upload().unwrap();
    assert!(core.take_bulk_upload().is_none());
    (effects, upload)
}
#[test]
fn uploaded_mutation_waits_for_transfer_and_releases_before_more_work() {
    let (mut core, connection) = live();
    let (effects, upload) = prepared_upload(&mut core, connection);
    let mutation: DocumentMutation = serde_json::from_slice(&upload.bytes).unwrap();
    assert_eq!(mutation.key.counter, 1);
    assert_eq!(mutation.key.client, ClientId::new("me").unwrap());
    assert!(format!("{upload:?}").len() < 1024);
    assert!(core.take_requests().unwrap().is_empty());
    core.complete_bulk_upload(&upload).unwrap();
    let (id, params) = request(&core.take_requests().unwrap(), rpc::APPLY_UPLOAD);
    assert_eq!(
        serde_json::from_value::<cate_protocol::BulkHandle>(params).unwrap(),
        upload.handle
    );
    deliver(
        &mut core,
        connection,
        id,
        DocumentRpcResult::Value(DocumentAck {
            epoch: EpochId::new("first").unwrap(),
            sequence: 1,
            durable_through: 0,
            replayed: false,
        }),
    );
    let (release, params) = request(&core.take_requests().unwrap(), rpc::RELEASE_BULK);
    assert_eq!(
        serde_json::from_value::<cate_protocol::BulkHandle>(params).unwrap(),
        upload.handle
    );
    assert!(core.take_requests().unwrap().is_empty());
    deliver(&mut core, connection, release, true);
    let (poll, _) = request(&effects, rpc::POLL);
    deliver(
        &mut core,
        connection,
        poll,
        DocumentPollReply {
            subscription: 1,
            cursor: 1,
            item: DocumentFeedItem::Event(DocumentEvent::Applied {
                epoch: EpochId::new("first").unwrap(),
                sequence: 1,
                key: mutation.key,
                batch: mutation.batch,
            }),
        },
    );
    assert_eq!(core.projection().unwrap().confirmed().sequence, 1);
}
#[test]
fn upload_prepare_deadline_reuses_metadata_and_old_generation_callbacks_are_ignored() {
    let (mut core, connection) = live();
    core.submit(large_change()).unwrap();
    let (id, params) = request(&core.take_requests().unwrap(), rpc::PREPARE_UPLOAD);
    core.request_expired(connection, id);
    let (retry, again) = request(&core.take_requests().unwrap(), rpc::PREPARE_UPLOAD);
    assert_ne!(id, retry);
    assert_eq!(params, again);
    let reservation: cate_protocol::DocumentUploadRequest = serde_json::from_value(params).unwrap();
    let handle = upload_handle(&reservation);
    deliver(
        &mut core,
        connection,
        id,
        DocumentRpcResult::Value(handle.clone()),
    );
    assert!(core.take_bulk_upload().is_none());
    deliver(
        &mut core,
        connection,
        retry,
        DocumentRpcResult::Value(handle),
    );
    let old = core.take_bulk_upload().unwrap();
    let original: DocumentMutation = serde_json::from_slice(&old.bytes).unwrap();
    let checkpoint = core.checkpoint("workspace").unwrap();
    let restored =
        DocumentConnection::restore(ClientId::new("me").unwrap(), "workspace", &checkpoint)
            .unwrap();
    assert_eq!(
        restored
            .projection()
            .unwrap()
            .pending()
            .next()
            .unwrap()
            .key
            .as_ref(),
        Some(&original.key)
    );
    core.connection_lost(connection);
    let next = core.attach().unwrap();
    synchronize(&mut core, next, snapshot("first"));
    core.complete_bulk_upload(&old).unwrap();
    let (prepare, params) = request(&core.take_requests().unwrap(), rpc::PREPARE_UPLOAD);
    let reservation: cate_protocol::DocumentUploadRequest = serde_json::from_value(params).unwrap();
    assert_eq!(reservation.upload, 1);
    deliver(
        &mut core,
        next,
        prepare,
        DocumentRpcResult::Value(upload_handle(&reservation)),
    );
    let current = core.take_bulk_upload().unwrap();
    let resumed: DocumentMutation = serde_json::from_slice(&current.bytes).unwrap();
    assert_eq!(resumed.key, original.key);
    assert_eq!(resumed.batch, original.batch);
    core.complete_bulk_upload(&old).unwrap();
    assert!(core.take_requests().unwrap().is_empty());
    core.complete_bulk_upload(&current).unwrap();
    request(&core.take_requests().unwrap(), rpc::APPLY_UPLOAD);
}
#[test]
fn invalid_upload_grant_or_mutated_effect_blocks_without_losing_the_edit() {
    for corrupt_effect in [false, true] {
        let (mut core, connection) = live();
        core.submit(large_change()).unwrap();
        let (id, params) = request(&core.take_requests().unwrap(), rpc::PREPARE_UPLOAD);
        let reservation: cate_protocol::DocumentUploadRequest =
            serde_json::from_value(params).unwrap();
        let mut handle = upload_handle(&reservation);
        if !corrupt_effect {
            handle.descriptor.sha256 = [0; 32];
        }
        let result = core.receive(
            connection,
            Message::Response {
                id,
                reply: Reply::Ok(serde_json::to_value(DocumentRpcResult::Value(handle)).unwrap()),
            },
        );
        if corrupt_effect {
            result.unwrap();
            let mut effect = core.take_bulk_upload().unwrap();
            effect.bytes = std::sync::Arc::from(b"wrong".as_slice());
            assert_eq!(
                core.complete_bulk_upload(&effect).unwrap_err(),
                Issue::MalformedReply
            );
        } else {
            assert_eq!(result.unwrap_err(), Issue::MalformedReply);
        }
        assert_eq!(core.state(), State::Blocked);
        assert_eq!(core.projection().unwrap().pending().count(), 1);
    }
}
#[test]
fn resynchronizing_releases_both_upload_and_event_download_handles() {
    let (mut core, connection) = live();
    let (effects, upload) = prepared_upload(&mut core, connection);
    core.complete_bulk_upload(&upload).unwrap();
    request(&core.take_requests().unwrap(), rpc::APPLY_UPLOAD);
    let (poll, _) = request(&effects, rpc::POLL);
    let download = cate_protocol::BulkHandle {
        ticket: cate_protocol::BulkTicket::from_bytes([19; 16]),
        descriptor: cate_protocol::BulkDescriptor {
            id: 900,
            length: 10,
            sha256: [1; 32],
        },
    };
    deliver(
        &mut core,
        connection,
        poll,
        DocumentPollReply {
            subscription: 1,
            cursor: 1,
            item: DocumentFeedItem::Bulk(download.clone()),
        },
    );
    let fetch = core.take_bulk_fetch().unwrap();
    core.resynchronize().unwrap();
    assert!(!core.is_bulk_fetch_current(&fetch));
    assert!(!core.is_bulk_upload_current(&upload));
    let mut released = Vec::new();
    for transfer in 0..2 {
        let effects = core.take_requests().unwrap();
        if transfer == 0 {
            let (close, params) = request(&effects, rpc::UNSUBSCRIBE);
            assert_eq!(params, json!({"subscription": 1}));
            deliver(&mut core, connection, close, true);
        }
        let (id, params) = request(&effects, rpc::RELEASE_BULK);
        released.push(serde_json::from_value::<cate_protocol::BulkHandle>(params).unwrap());
        deliver(&mut core, connection, id, true);
    }
    assert!(released.contains(&upload.handle) && released.contains(&download));
    request(&core.take_requests().unwrap(), rpc::SUBSCRIBE);
}

#[test]
fn a_failed_replacement_cannot_cancel_unsubscribe_for_the_previous_subscription() {
    let mut core = DocumentConnection::new(ClientId::new("me").unwrap());
    let connection = core.attach().unwrap();
    let bytes = serde_json::to_vec(&DocumentSubscribed {
        subscription: 1,
        snapshot: snapshot("first"),
    })
    .unwrap();
    let fetch = start_bulk(&mut core, connection, &bytes);
    core.resynchronize().unwrap();
    assert!(!core.is_bulk_fetch_current(&fetch));
    let effects = core.take_requests().unwrap();
    let (unsubscribe, params) = request(&effects, rpc::UNSUBSCRIBE);
    assert_eq!(params, json!({"subscription": 1}));
    let (release, _) = request(&effects, rpc::RELEASE_BULK);
    deliver(&mut core, connection, release, true);

    let (replacement, params) = request(&core.take_requests().unwrap(), rpc::SUBSCRIBE);
    assert_eq!(params, json!({"subscription": 2}));
    // The server can reject a new capture before replacing its old slot.
    remote(
        &mut core,
        connection,
        replacement,
        RpcErrorCode::ResourceExhausted,
    );
    assert_eq!(core.state(), State::Blocked);
    assert!(core.take_requests().unwrap().is_empty());
    core.resynchronize().unwrap();
    assert_eq!(synchronize(&mut core, connection, snapshot("first")), 3);
    deliver(&mut core, connection, unsubscribe, false);
    assert_eq!(core.state(), State::Live);
    assert_eq!(
        request(&core.take_requests().unwrap(), rpc::POLL).1,
        json!({"subscription": 3, "after": 0})
    );
}

#[test]
fn reconnect_resume_retries_the_same_base_and_reconciles_a_lost_ack() {
    let (mut core, old) = live();
    core.submit(create()).unwrap();
    let (_, params) = request(&core.take_requests().unwrap(), rpc::APPLY);
    let mutation: DocumentMutation = serde_json::from_value(params).unwrap();
    core.connection_lost(old);
    let connection = core.attach().unwrap();
    let (first, params) = request(&core.take_requests().unwrap(), rpc::RESUME);
    assert_eq!(params, json!({"subscription":1,"epoch":"first","after":0}));
    core.request_expired(connection, first);
    let effects = core.take_requests().unwrap();
    let (retry, retried) = request(&effects, rpc::RESUME);
    assert_eq!(params, retried);
    assert_ne!(first, retry);
    deliver(&mut core, old, first, Value::Null);
    deliver(&mut core, connection, first, Value::Null); // retired deadline reply
    assert_eq!(core.state(), State::Synchronizing);
    deliver(
        &mut core,
        connection,
        retry,
        DocumentRpcResult::<cate_protocol::DocumentResumed>::Value(
            cate_protocol::DocumentResumed {
                subscription: 1,
                state: cate_protocol::DocumentResumeState::Changes(
                    cate_protocol::DocumentChanges {
                        epoch: mutation.epoch.clone(),
                        after: 0,
                        sequence: 1,
                        durable_through: 1,
                        changes: vec![applied(&mutation)],
                        warnings: vec![],
                        persistence_problem: None,
                        editor_reveals: Default::default(),
                    },
                ),
            },
        ),
    );
    assert_eq!(core.state(), State::Live);
    assert_eq!(core.projection().unwrap().pending().count(), 0);
    let effects = core.take_requests().unwrap();
    let (_, params) = request(&effects, rpc::POLL);
    assert_eq!(params, json!({"subscription":1,"after":0}));
    assert!(!effects.iter().any(
        |effect| matches!(&effect.message, Message::Request {method,..} if method == rpc::APPLY)
    ));
}

#[test]
fn malformed_resume_blocks_without_changing_cached_intent_and_explicit_retry_uses_snapshot() {
    for wrong_subscription in [false, true] {
        let (mut core, old) = live();
        core.submit(create()).unwrap();
        let saved = core.checkpoint("workspace").unwrap();
        core.connection_lost(old);
        let connection = core.attach().unwrap();
        let (id, _) = request(&core.take_requests().unwrap(), rpc::RESUME);
        let result = core.receive(
            connection,
            Message::Response {
                id,
                reply: Reply::Ok(
                    serde_json::to_value(
                        DocumentRpcResult::<cate_protocol::DocumentResumed>::Value(
                            cate_protocol::DocumentResumed {
                                subscription: if wrong_subscription { 2 } else { 1 },
                                state: cate_protocol::DocumentResumeState::Changes(
                                    cate_protocol::DocumentChanges {
                                        epoch: EpochId::new("first").unwrap(),
                                        after: 1,
                                        sequence: 1,
                                        durable_through: 0,
                                        changes: vec![],
                                        warnings: vec![],
                                        persistence_problem: None,
                                        editor_reveals: Default::default(),
                                    },
                                ),
                            },
                        ),
                    )
                    .unwrap(),
                ),
            },
        );
        assert!(result.is_err());
        assert_eq!(core.state(), State::Blocked);
        assert_eq!(core.checkpoint("workspace").unwrap(), saved);
        core.resynchronize().unwrap();
        request(&core.take_requests().unwrap(), rpc::SUBSCRIBE);
    }
}

#[test]
fn durable_recovery_keeps_the_checkpoint_and_replays_the_exact_key_after_verification() {
    use cate_protocol::{DocumentResumeState, DocumentResumed, DocumentWarning};

    let create_tab = |name| {
        create_panel(
            name,
            PlacementTarget::Tab {
                stack: DockId::new("main").unwrap(),
                index: 1,
            },
        )
    };
    let client = ClientId::new("me").unwrap();
    let mut durable = snapshot("first");
    durable.document.apply_batch(&create(), |_| Ok(())).unwrap();
    durable.sequence = 1;
    durable.durable_through = 1;
    durable.client_counters.insert(client.clone(), 1);

    let mut original = DocumentConnection::new(client.clone());
    let connection = original.attach().unwrap();
    synchronize(&mut original, connection, durable.clone());
    let edit = original.submit(create_tab("pending")).unwrap();
    let (_, params) = request(&original.take_requests().unwrap(), rpc::APPLY);
    let sent: DocumentMutation = serde_json::from_value(params).unwrap();
    let checkpoint = original.checkpoint("workspace").unwrap();
    let expected_visible = original.projection().unwrap().visible().clone();

    let mut restored =
        DocumentConnection::restore(client.clone(), "workspace", &checkpoint).unwrap();
    let connection = restored.attach().unwrap();
    let (resume, params) = request(&restored.take_requests().unwrap(), rpc::RESUME);
    assert_eq!(
        params,
        json!({"subscription": 1, "epoch": "first", "after": 1})
    );

    let mut unverified = snapshot("restarted");
    unverified.warnings = vec![DocumentWarning::QuarantinedState];
    let result = restored.receive(
        connection,
        Message::Response {
            id: resume,
            reply: Reply::Ok(
                serde_json::to_value(DocumentRpcResult::<DocumentResumed>::Value(
                    DocumentResumed {
                        subscription: 1,
                        state: DocumentResumeState::Snapshot(unverified),
                    },
                ))
                .unwrap(),
            ),
        },
    );
    let missing = Issue::Projection(ProjectionError::DurableHistoryMissing {
        retained_through: 1,
        offered_through: 0,
        quarantined: true,
    });
    assert_eq!(result, Err(missing.clone()));
    assert_eq!(restored.issue(), Some(&missing));
    assert_eq!(restored.state(), State::Blocked);
    assert_eq!(restored.checkpoint("workspace").unwrap(), checkpoint);
    let projection = restored.projection().unwrap();
    assert_eq!(projection.visible(), &expected_visible);
    let pending = projection.pending().next().unwrap();
    assert_eq!(pending.id, edit);
    assert_eq!(pending.key.as_ref(), Some(&sent.key));
    assert_eq!(
        restored.submit(create_tab("blocked")),
        Err(Issue::Projection(ProjectionError::ResyncRequired))
    );

    // An explicit retry retains cleanup even if the failed subscription's
    // unsubscribe effect has not been taken yet.
    restored.resynchronize().unwrap();
    let effects = restored.take_requests().unwrap();
    assert_eq!(effects.len(), 2);
    let (first_close, params) = request(&effects, rpc::UNSUBSCRIBE);
    assert_eq!(params, json!({"subscription": 1}));
    let (fresh, params) = request(&effects, rpc::SUBSCRIBE);
    assert_eq!(params, json!({"subscription": 2}));

    // A matching total sequence alone does not prove the original client's
    // durable history. Hold the checkpoint through this second rejection.
    let mut verified = durable;
    verified.epoch = EpochId::new("restarted").unwrap();
    let mut wrong_counter = verified.clone();
    wrong_counter.client_counters = BTreeMap::from([(ClientId::new("other").unwrap(), 1)]);
    let result = restored.receive(
        connection,
        Message::Response {
            id: fresh,
            reply: Reply::Ok(
                serde_json::to_value(DocumentRpcResult::Value(DocumentSubscribed {
                    subscription: 2,
                    snapshot: wrong_counter,
                }))
                .unwrap(),
            ),
        },
    );
    assert_eq!(
        result,
        Err(Issue::Projection(ProjectionError::DurableHistoryMissing {
            retained_through: 1,
            offered_through: 1,
            quarantined: false,
        }))
    );
    assert_eq!(restored.state(), State::Blocked);
    assert_eq!(restored.checkpoint("workspace").unwrap(), checkpoint);
    assert!(restored.take_requests().unwrap().is_empty());
    deliver(&mut restored, connection, first_close, false);

    restored.resynchronize().unwrap();
    let effects = restored.take_requests().unwrap();
    assert_eq!(effects.len(), 2);
    let (close, params) = request(&effects, rpc::UNSUBSCRIBE);
    assert_eq!(params, json!({"subscription": 2}));
    deliver(&mut restored, connection, close, true);
    let (subscribe, params) = request(&effects, rpc::SUBSCRIBE);
    assert_eq!(params, json!({"subscription": 3}));
    let bytes = serde_json::to_vec(&DocumentSubscribed {
        subscription: 3,
        snapshot: verified.clone(),
    })
    .unwrap();
    let fetch = offer_bulk_snapshot(&mut restored, connection, subscribe, &bytes);
    assert_eq!(restored.checkpoint("workspace").unwrap(), checkpoint);
    restored.complete_bulk_fetch(&fetch, &bytes).unwrap();
    assert_eq!(restored.state(), State::Live);
    assert!(restored.issue().is_none());
    let effects = restored.take_requests().unwrap();
    assert_eq!(effects.len(), 1);
    let (release, _) = request(&effects, rpc::RELEASE_BULK);
    deliver(&mut restored, connection, release, true);

    let effects = restored.take_requests().unwrap();
    let (apply, params) = request(&effects, rpc::APPLY);
    let replay: DocumentMutation = serde_json::from_value(params).unwrap();
    assert_eq!(replay.key, sent.key);
    assert_eq!(replay.batch, sent.batch);
    assert_eq!(replay.base_sequence, 1);
    assert_eq!(replay.epoch, verified.epoch);
    assert!(restored.take_requests().unwrap().is_empty());

    let ack = DocumentRpcResult::Value(DocumentAck {
        epoch: replay.epoch.clone(),
        sequence: 2,
        durable_through: 2,
        replayed: false,
    });
    deliver(&mut restored, connection, apply, &ack);
    let (poll, _) = request(&effects, rpc::POLL);
    deliver(
        &mut restored,
        connection,
        poll,
        DocumentPollReply {
            subscription: 3,
            cursor: 1,
            item: DocumentFeedItem::Event(DocumentEvent::Applied {
                epoch: replay.epoch,
                sequence: 2,
                key: replay.key,
                batch: replay.batch,
            }),
        },
    );
    deliver(&mut restored, connection, apply, &ack);
    let projection = restored.projection().unwrap();
    assert_eq!(projection.confirmed().sequence, 2);
    assert_eq!(projection.confirmed().durable_through, 2);
    assert_eq!(&projection.confirmed().document, &expected_visible);
    assert_eq!(projection.pending().count(), 0);
    let confirmed = projection.confirmed().clone();
    restored.connection_lost(connection);
    let connection = restored.attach().unwrap();
    synchronize(&mut restored, connection, confirmed);
    let effects = restored.take_requests().unwrap();
    assert_eq!(effects.len(), 1);
    request(&effects, rpc::POLL);
}

#[test]
fn verified_bulk_snapshot_rejects_duplicate_opaque_fields_before_installing_projection() {
    let mut core = DocumentConnection::new(ClientId::new("me").unwrap());
    let connection = core.attach().unwrap();
    let mut captured = snapshot("first");
    captured
        .document
        .apply_batch(&create(), |_| Ok(()))
        .unwrap();
    captured.sequence = 1;
    captured.durable_through = 1;
    captured
        .client_counters
        .insert(ClientId::new("remote").unwrap(), 1);
    captured
        .document
        .panels
        .get_mut(&PanelId::new("panel").unwrap())
        .unwrap()
        .fields
        .insert("data".into(), json!({"opaque":1}));
    let valid = serde_json::to_string(&DocumentSubscribed {
        subscription: 1,
        snapshot: captured,
    })
    .unwrap();
    let ambiguous = valid
        .replace("\"opaque\":1", "\"opaque\":0,\"opaque\":1")
        .into_bytes();
    assert_ne!(ambiguous, valid.as_bytes());
    // The grant hashes exactly these bytes: failure must come from JSON policy,
    // even though transport length/digest verification succeeds.
    let fetch = start_bulk(&mut core, connection, &ambiguous);
    assert!(core.complete_bulk_fetch(&fetch, &ambiguous).is_err());
    assert_eq!(core.state(), State::Blocked);
    assert!(core.projection().is_none());
    let cleanup = core.take_requests().unwrap();
    request(&cleanup, rpc::RELEASE_BULK);
    request(&cleanup, rpc::UNSUBSCRIBE);
}
