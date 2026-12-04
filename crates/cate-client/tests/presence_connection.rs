use cate_client::{
    PresenceAttachment, PresenceConnection, PresenceConnectionIssue as Issue,
    PresenceConnectionState as State, PresenceOutbound, PresenceView,
};
use cate_model::{EpochId, PanelId};
use cate_protocol::{
    Message, Reply, RpcError, RpcErrorCode,
    presence_rpc::{self as rpc, Attention, PresenceCursor, PresenceSnapshot},
};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;
fn view(id: &str) -> PresenceView {
    PresenceView {
        viewed: BTreeSet::from([PanelId::new(id).unwrap()]),
        focused: Some(PanelId::new(id).unwrap()),
        attention: Attention::Active,
    }
}
fn request(effects: &[PresenceOutbound], method: &str) -> (u64, Value) {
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
    assert_eq!(matches.len(), 1);
    matches[0].clone()
}
fn snapshot(revision: u64) -> PresenceSnapshot {
    PresenceSnapshot {
        cursor: PresenceCursor {
            epoch: EpochId::new("epoch").unwrap(),
            revision,
        },
        connection: 9,
        local_device: "9".repeat(64),
        observed_at_ms: revision * 10,
        entries: vec![],
    }
}
fn deliver(
    core: &mut PresenceConnection,
    attachment: PresenceAttachment,
    id: u64,
    value: impl Serialize,
) -> bool {
    core.receive(
        attachment,
        Message::Response {
            id,
            reply: Reply::Ok(serde_json::to_value(value).unwrap()),
        },
    )
    .unwrap()
}
fn live(core: &mut PresenceConnection, attachment: PresenceAttachment) {
    let (id, params) = request(&core.take_requests().unwrap(), rpc::POLL);
    assert_eq!(params, json!({"after":null}));
    assert!(deliver(core, attachment, id, snapshot(0)));
}
fn capacity_reply(id: u64) -> Message {
    Message::Response {
        id,
        reply: Reply::Error(RpcError {
            code: RpcErrorCode::ResourceExhausted,
            message: "presence capacity exhausted".into(),
        }),
    }
}
#[test]
fn reports_wait_for_snapshot_retry_exactly_and_coalesce_new_view_and_activity() {
    let mut core = PresenceConnection::default();
    core.publish(view("first"), true).unwrap();
    let attachment = core.attach().unwrap();
    live(&mut core, attachment);
    let effects = core.take_requests().unwrap();
    let (poll, _) = request(&effects, rpc::POLL);
    let (update, first) = request(&effects, rpc::UPDATE);
    assert_eq!(first["report"], 1);
    assert_eq!(
        first["active"], false,
        "offline activity cannot be replayed"
    );
    core.publish(view("second"), true).unwrap();
    core.publish(view("latest"), false).unwrap();
    assert!(core.take_requests().unwrap().is_empty());
    core.request_expired(attachment, update);
    let effects = core.take_requests().unwrap();
    assert!(
        effects
            .iter()
            .any(|effect| effect.message == Message::Cancel { id: update })
    );
    let (retry, retried) = request(&effects, rpc::UPDATE);
    assert_ne!(retry, update);
    assert_eq!(retried, first);
    deliver(&mut core, attachment, update, Value::Null);
    deliver(
        &mut core,
        attachment,
        retry,
        PresenceCursor {
            epoch: EpochId::new("epoch").unwrap(),
            revision: 1,
        },
    );
    let (next, latest) = request(&core.take_requests().unwrap(), rpc::UPDATE);
    assert_eq!(latest["report"], 2);
    assert_eq!(latest["viewed"], json!(["latest"]));
    assert_eq!(latest["active"], true);
    deliver(&mut core, attachment, poll, snapshot(5));
    deliver(
        &mut core,
        attachment,
        next,
        PresenceCursor {
            epoch: EpochId::new("epoch").unwrap(),
            revision: 2,
        },
    );
    assert_eq!(
        core.projection().cursor().unwrap().revision,
        5,
        "late report acknowledgement cannot roll back the poll cursor"
    );
}
#[test]
fn reconnect_clears_online_state_ignores_old_callbacks_and_reannounces_without_activity() {
    let mut core = PresenceConnection::default();
    let old = core.attach().unwrap();
    live(&mut core, old);
    core.publish(view("latest"), true).unwrap();
    let (id, params) = request(&core.take_requests().unwrap(), rpc::UPDATE);
    assert_eq!(params["active"], true);
    core.connection_lost(old);
    assert!(core.projection().snapshot().is_none());
    let current = core.attach().unwrap();
    assert_eq!(core.state(), State::Synchronizing);
    assert!(!deliver(&mut core, old, id, snapshot(100)));
    live(&mut core, current);
    let (_, params) = request(&core.take_requests().unwrap(), rpc::UPDATE);
    assert_eq!(params["report"], 1);
    assert_eq!(params["active"], false);
    assert_eq!(params["viewed"], json!(["latest"]));
    core.connection_lost(old);
    assert_eq!(core.state(), State::Live);
}

#[test]
fn presence_publishes_each_distinct_view_once_and_republishes_it_on_reconnect() {
    let mut core = PresenceConnection::default();
    let mut attachment = core.attach().unwrap();
    live(&mut core, attachment);
    let initial = PresenceView {
        viewed: BTreeSet::new(),
        focused: None,
        attention: Attention::Active,
    };
    let focused = PresenceView {
        viewed: BTreeSet::from([
            PanelId::new("first").unwrap(),
            PanelId::new("second").unwrap(),
        ]),
        ..view("first")
    };
    let away = PresenceView {
        attention: Attention::Away,
        focused: None,
        ..focused.clone()
    };
    for (index, desired) in [initial, focused.clone(), away, focused.clone()]
        .into_iter()
        .enumerate()
    {
        core.publish(desired.clone(), false).unwrap();
        let (id, params) = request(&core.take_requests().unwrap(), rpc::UPDATE);
        let report = index as u64 + 1;
        assert_eq!(
            params,
            json!({
                "report": report,
                "viewed": desired.viewed,
                "focused": desired.focused,
                "attention": desired.attention,
                "active": false
            })
        );
        deliver(
            &mut core,
            attachment,
            id,
            PresenceCursor {
                epoch: EpochId::new("epoch").unwrap(),
                revision: report,
            },
        );
        core.publish(desired, false).unwrap();
        assert!(core.take_requests().unwrap().is_empty());
    }

    core.connection_lost(attachment);
    attachment = core.attach().unwrap();
    live(&mut core, attachment);
    let (_, params) = request(&core.take_requests().unwrap(), rpc::UPDATE);
    assert_eq!(
        params,
        json!({
            "report": 1,
            "viewed": focused.viewed,
            "focused": focused.focused,
            "attention": focused.attention,
            "active": false
        })
    );
    core.connection_lost(attachment);
    core.publish(view("second"), false).unwrap();
    assert!(core.take_requests().unwrap().is_empty());
}

#[test]
fn publication_capacity_keeps_polling_live_and_reannounces_latest_view_after_a_slot_opens() {
    let mut core = PresenceConnection::default();
    let attachment = core.attach().unwrap();
    live(&mut core, attachment);
    core.publish(view("initial"), true).unwrap();
    let effects = core.take_requests().unwrap();
    let (poll, _) = request(&effects, rpc::POLL);
    let (update, initial) = request(&effects, rpc::UPDATE);
    assert_eq!(initial["active"], true);
    assert!(!core.receive(attachment, capacity_reply(update)).unwrap());
    assert_eq!(core.state(), State::Live);
    assert_eq!(core.projection().snapshot(), Some(&snapshot(0)));
    core.publish(view("waiting"), true).unwrap();
    assert!(core.take_requests().unwrap().is_empty());

    // A concurrent poll may have captured the same older snapshot before the
    // server filled. Wait for a newer revision before trying another report.
    assert!(deliver(&mut core, attachment, poll, snapshot(0)));
    let effects = core.take_requests().unwrap();
    assert_eq!(effects.len(), 1);
    let (poll, _) = request(&effects, rpc::POLL);
    let mut full = snapshot(64);
    let first_connection = full.connection + 1;
    full.entries = (first_connection..)
        .take(rpc::MAX_CONNECTIONS)
        .map(|connection| rpc::PresenceEntry {
            connection,
            device: "a".repeat(64),
            name: "fixture".into(),
            features: BTreeSet::new(),
            viewed: BTreeSet::new(),
            focused: None,
            attention: Attention::Away,
            last_activity_ms: None,
        })
        .collect();
    assert!(deliver(&mut core, attachment, poll, full.clone()));
    assert_eq!(core.projection().snapshot(), Some(&full));
    let effects = core.take_requests().unwrap();
    assert_eq!(effects.len(), 1);
    let (poll, _) = request(&effects, rpc::POLL);
    core.publish(view("latest"), true).unwrap();
    assert!(core.take_requests().unwrap().is_empty());

    full.observed_at_ms += 1;
    assert!(deliver(&mut core, attachment, poll, full.clone()));
    let effects = core.take_requests().unwrap();
    assert_eq!(effects.len(), 1);
    let (poll, _) = request(&effects, rpc::POLL);
    assert!(full.entries.pop().is_some());
    full.cursor.revision += 1;
    assert!(deliver(&mut core, attachment, poll, full));
    let (update, latest) = request(&core.take_requests().unwrap(), rpc::UPDATE);
    assert_eq!(latest["report"], 2);
    assert_eq!(latest["viewed"], json!(["latest"]));
    assert_eq!(latest["active"], false);
    assert!(matches!(
        core.receive(
            attachment,
            Message::Response {
                id: update,
                reply: Reply::Error(RpcError {
                    code: RpcErrorCode::Unauthorized,
                    message: "denied".into(),
                }),
            },
        ),
        Err(Issue::Remote(error)) if error.code == RpcErrorCode::Unauthorized
    ));
    assert_eq!(core.state(), State::Blocked);
}

#[test]
fn a_free_heartbeat_retries_when_the_freeing_poll_preceded_the_capacity_reply() {
    let mut core = PresenceConnection::default();
    let attachment = core.attach().unwrap();
    live(&mut core, attachment);
    core.publish(view("panel"), true).unwrap();
    let effects = core.take_requests().unwrap();
    let (poll, _) = request(&effects, rpc::POLL);
    let (update, _) = request(&effects, rpc::UPDATE);
    let mut free = snapshot(65);
    assert!(deliver(&mut core, attachment, poll, free.clone()));
    assert!(!core.receive(attachment, capacity_reply(update)).unwrap());

    let effects = core.take_requests().unwrap();
    assert_eq!(effects.len(), 1);
    let (poll, params) = request(&effects, rpc::POLL);
    assert_eq!(params["after"]["revision"], free.cursor.revision);
    free.observed_at_ms += 25_000;
    assert!(deliver(&mut core, attachment, poll, free.clone()));
    assert_eq!(core.projection().cursor(), Some(&free.cursor));
    let (_, latest) = request(&core.take_requests().unwrap(), rpc::UPDATE);
    assert_eq!(latest["report"], 2);
    assert_eq!(latest["viewed"], json!(["panel"]));
    assert_eq!(latest["active"], false);
}

#[test]
fn poll_deadlines_reuse_the_cursor_and_permanent_or_malformed_replies_clear_presence() {
    let mut core = PresenceConnection::default();
    let attachment = core.attach().unwrap();
    let (first, params) = request(&core.take_requests().unwrap(), rpc::POLL);
    core.request_expired(attachment, first);
    let (retry, retried) = request(&core.take_requests().unwrap(), rpc::POLL);
    assert_eq!(retried, params);
    deliver(&mut core, attachment, first, Value::Null);
    deliver(&mut core, attachment, retry, snapshot(0));
    core.publish(view("panel"), true).unwrap();
    let effects = core.take_requests().unwrap();
    let (update, _) = request(&effects, rpc::UPDATE);
    assert_eq!(
        core.receive(
            attachment,
            Message::Response {
                id: update,
                reply: Reply::Ok(json!({"epoch":"other","revision":1}))
            }
        ),
        Err(Issue::MalformedReply)
    );
    assert_eq!(core.state(), State::Blocked);
    assert!(core.projection().snapshot().is_none());
    assert!(
        core.take_requests()
            .unwrap()
            .iter()
            .all(|effect| matches!(effect.message, Message::Cancel { .. }))
    );
    let fresh = core.attach().unwrap();
    live(&mut core, fresh);
    let (poll, _) = request(&core.take_requests().unwrap(), rpc::POLL);
    assert!(matches!(
        core.receive(
            fresh,
            Message::Response {
                id: poll,
                reply: Reply::Error(RpcError {
                    code: RpcErrorCode::Unauthorized,
                    message: "denied".into()
                })
            }
        ),
        Err(Issue::Remote(_))
    ));
    assert_eq!(core.state(), State::Blocked);
}
