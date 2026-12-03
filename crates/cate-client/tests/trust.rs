use cate_client::{
    TrustConnection, TrustConnectionIssue as Issue, TrustDecisionFailure, TrustState,
};
use cate_model::EpochId;
use cate_protocol::{
    Message, Reply, RpcError, RpcErrorCode,
    trust_rpc::{self as rpc, TrustCursor, TrustHealth, TrustSnapshot},
};
fn snapshot(revision: u64, trusted: bool, decided: bool) -> TrustSnapshot {
    TrustSnapshot {
        cursor: TrustCursor {
            epoch: EpochId::new("epoch").unwrap(),
            revision,
        },
        trusted,
        decided,
        health: TrustHealth::Ready,
    }
}
fn requests(core: &mut TrustConnection) -> Vec<(u64, String, serde_json::Value)> {
    core.take_requests()
        .unwrap()
        .into_iter()
        .filter_map(|effect| match effect.message {
            Message::Request { id, method, params } => Some((id, method, params)),
            Message::Cancel { .. } => None,
            _ => panic!("unexpected trust effect"),
        })
        .collect()
}
fn reply(id: u64, value: impl serde::Serialize) -> Message {
    Message::Response {
        id,
        reply: Reply::Ok(serde_json::to_value(value).unwrap()),
    }
}
fn error(id: u64, code: RpcErrorCode) -> Message {
    Message::Response {
        id,
        reply: Reply::Error(RpcError {
            code,
            message: "fixture".into(),
        }),
    }
}
#[test]
fn explicit_decline_resolves_opening_without_becoming_a_trusted_execution_permit() {
    let mut core = TrustConnection::default();
    assert_eq!(core.decide(true), Err(Issue::NotReady));
    let attachment = core.attach().unwrap();
    let initial = requests(&mut core);
    assert_eq!(initial.len(), 1);
    assert_eq!(initial[0].1, rpc::SNAPSHOT);
    core.receive(attachment, reply(initial[0].0, snapshot(0, false, false)))
        .unwrap();
    assert_eq!(core.state(), TrustState::AwaitingDecision);
    assert!(!core.resolved());
    core.decide(false).unwrap();
    assert_eq!(core.state(), TrustState::Changing);
    let outgoing = requests(&mut core);
    let change = outgoing
        .iter()
        .find(|(_, method, _)| method == rpc::CHANGE)
        .unwrap();
    assert_eq!(change.2["expected"]["revision"], 0);
    core.receive(attachment, reply(change.0, snapshot(2, false, true)))
        .unwrap();
    assert_eq!(core.state(), TrustState::Untrusted);
    assert!(core.resolved());
    assert!(!core.take_result().unwrap().result.unwrap().trusted);
}
#[test]
fn a_newer_revocation_wins_over_an_older_durable_grant_acknowledgement() {
    let mut core = TrustConnection::default();
    let attachment = core.attach().unwrap();
    let initial = requests(&mut core);
    core.receive(attachment, reply(initial[0].0, snapshot(0, false, false)))
        .unwrap();
    core.decide(true).unwrap();
    let outgoing = requests(&mut core);
    let poll = outgoing
        .iter()
        .find(|(_, method, _)| method == rpc::POLL)
        .unwrap()
        .0;
    let change = outgoing
        .iter()
        .find(|(_, method, _)| method == rpc::CHANGE)
        .unwrap()
        .0;
    core.receive(attachment, reply(poll, snapshot(4, false, true)))
        .unwrap();
    core.receive(attachment, reply(change, snapshot(2, true, true)))
        .unwrap();
    assert!(core.take_result().unwrap().result.unwrap().trusted);
    assert_eq!(core.state(), TrustState::Untrusted);
    assert_eq!(core.snapshot().unwrap().cursor.revision, 4);
    core.decide(true).unwrap();
    let change = requests(&mut core)
        .into_iter()
        .find(|(_, method, _)| method == rpc::CHANGE)
        .unwrap();
    core.receive(attachment, error(change.0, RpcErrorCode::Conflict))
        .unwrap();
    assert!(matches!(
        core.take_result().unwrap().result,
        Err(TrustDecisionFailure::Remote(_))
    ));
    let outgoing = requests(&mut core);
    assert!(outgoing.iter().all(|(_, method, _)| method != rpc::CHANGE));
    let id = outgoing
        .iter()
        .find(|(_, method, _)| method == rpc::SNAPSHOT)
        .unwrap()
        .0;
    core.receive(attachment, reply(id, snapshot(6, false, true)))
        .unwrap();
    assert_eq!(core.state(), TrustState::Untrusted);
    core.decide(true).unwrap();
    core.connection_lost(attachment);
    assert!(matches!(
        core.take_result().unwrap().result,
        Err(TrustDecisionFailure::Disconnected)
    ));
    let fresh = core.attach().unwrap();
    assert_ne!(fresh, attachment);
    assert!(
        requests(&mut core)
            .iter()
            .all(|(_, method, _)| method == rpc::SNAPSHOT)
    );
}
#[test]
fn busy_retries_back_off_with_stale_timer_protection_and_deadlines_are_bounded() {
    let mut core = TrustConnection::default();
    let attachment = core.attach().unwrap();
    let initial = requests(&mut core);
    core.receive(
        attachment,
        error(initial[0].0, RpcErrorCode::ResourceExhausted),
    )
    .unwrap();
    assert!(requests(&mut core).is_empty());
    let first = core.take_retry().unwrap();
    assert_eq!(first.delay, std::time::Duration::from_millis(100));
    assert!(core.take_retry().is_none());
    core.retry_ready(first);
    let next = requests(&mut core);
    assert_eq!(next[0].1, rpc::SNAPSHOT);
    core.receive(
        attachment,
        error(next[0].0, RpcErrorCode::ResourceExhausted),
    )
    .unwrap();
    let second = core.take_retry().unwrap();
    assert_eq!(second.delay, std::time::Duration::from_millis(200));
    core.retry_ready(first);
    assert!(requests(&mut core).is_empty());
    core.retry_ready(second);
    for attempt in 0..3 {
        let next = requests(&mut core);
        let expired = core.request_expired(attachment, next[0].0);
        if attempt == 2 {
            assert_eq!(expired, Err(Issue::DeadlineExceeded));
        } else {
            expired.unwrap();
            let timer = core.take_retry().unwrap();
            core.retry_ready(timer);
        }
    }
    core.connection_lost(attachment);
    let fresh = core.attach().unwrap();
    core.retry_ready(second);
    let initial = requests(&mut core);
    core.receive(fresh, reply(initial[0].0, snapshot(0, false, false)))
        .unwrap();
    core.decide(true).unwrap();
    let outgoing = requests(&mut core);
    let change = outgoing
        .iter()
        .find(|(_, method, _)| method == rpc::CHANGE)
        .unwrap()
        .0;
    let poll = outgoing
        .iter()
        .find(|(_, method, _)| method == rpc::POLL)
        .unwrap()
        .0;
    let mut blocked = snapshot(1, false, false);
    blocked.health = TrustHealth::Blocked;
    core.receive(fresh, reply(poll, blocked)).unwrap();
    assert_eq!(core.state(), TrustState::Blocked);
    assert!(matches!(
        core.take_result().unwrap().result,
        Err(TrustDecisionFailure::Remote(_))
    ));
    core.receive(fresh, reply(change, snapshot(2, true, true)))
        .unwrap();
    assert_eq!(core.state(), TrustState::Blocked);
    assert!(requests(&mut core).is_empty());
}
#[test]
fn invalid_states_same_revision_changes_and_epoch_switches_cannot_grant_trust() {
    let mut core = TrustConnection::default();
    let attachment = core.attach().unwrap();
    let first = requests(&mut core);
    assert_eq!(
        core.receive(attachment, reply(first[0].0, snapshot(0, true, false))),
        Err(Issue::MalformedReply)
    );
    core.connection_lost(attachment);
    let attachment = core.attach().unwrap();
    let first = requests(&mut core);
    core.receive(attachment, reply(first[0].0, snapshot(0, false, false)))
        .unwrap();
    let poll = requests(&mut core);
    assert_eq!(
        core.receive(attachment, reply(poll[0].0, snapshot(0, true, true))),
        Err(Issue::MalformedReply)
    );
    core.connection_lost(attachment);
    let attachment = core.attach().unwrap();
    let first = requests(&mut core);
    core.receive(attachment, reply(first[0].0, snapshot(0, false, false)))
        .unwrap();
    core.refresh();
    let next = requests(&mut core);
    let mut switched = snapshot(0, true, true);
    switched.cursor.epoch = EpochId::new("other").unwrap();
    assert_eq!(
        core.receive(attachment, reply(next[0].0, switched)),
        Err(Issue::MalformedReply)
    );
    core.connection_lost(attachment);
    assert!(core.snapshot().is_none());
    core.receive(attachment, reply(next[0].0, snapshot(2, true, true)))
        .unwrap();
    assert_eq!(core.state(), TrustState::Disconnected);
}
