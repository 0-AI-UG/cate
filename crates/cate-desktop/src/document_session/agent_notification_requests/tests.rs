use super::*;
use cate_model::{AgentProvider, AgentStatus, PanelId};
use cate_protocol::{
    RpcError, RpcErrorCode,
    agent_rpc::{ActivityEntry, AgentTurnCompletion},
    external_api::TerminalResource,
    terminal_rpc::{SessionId, SessionInfo, SessionState},
};

fn epoch(name: &str) -> EpochId {
    EpochId::new(name).unwrap()
}

fn activity(epoch: &EpochId, revision: u64) -> ActivitySnapshot {
    ActivitySnapshot {
        cursor: ActivityCursor {
            epoch: epoch.clone(),
            revision,
        },
        entries: vec![ActivityEntry {
            session: SessionId {
                epoch: epoch.clone(),
                panel: PanelId::new("agent").unwrap(),
                generation: 1,
            },
            terminal: 9,
            provider: AgentProvider::Codex,
            status: AgentStatus::AwaitingApproval,
        }],
        turn_completions: Vec::new(),
    }
}

fn sessions(activity: &ActivitySnapshot) -> SessionCatalog {
    let entry = &activity.entries[0];
    SessionCatalog {
        epoch: activity.cursor.epoch.clone(),
        sessions: vec![SessionInfo {
            id: entry.session.clone(),
            state: SessionState::Running,
            terminal: Some(entry.terminal),
            launch_operation: 0,
            stop_operation: 0,
            continue_operation: 0,
            can_continue: false,
            can_resume_agent: false,
        }],
    }
}

fn request(
    watch: &mut AgentNotificationRequests,
    expected_id: u64,
    expected_method: &str,
) -> serde_json::Value {
    let Some(Message::Request { id, method, params }) = watch.take_request() else {
        panic!("missing {expected_method} request");
    };
    assert_eq!(id, expected_id);
    assert_eq!(method, expected_method);
    params
}

#[test]
fn activity_observation_reads_sessions_after_each_activity_reply() {
    let mut watch = AgentNotificationRequests::default();
    let epoch = epoch("workspace");
    let activity = activity(&epoch, 7);
    let mut sessions = sessions(&activity);
    let now = Instant::now();
    watch.watch(Some(epoch));
    assert!(request(&mut watch, 1, Activity::SPEC.name).is_null());
    assert!(watch.take_request().is_none());
    watch.receive(1, Activity::reply(&activity).unwrap(), now);
    assert!(watch.take_snapshot().is_none());
    assert!(request(&mut watch, 2, Sessions::SPEC.name).is_null());

    // The terminal was replaced before the later session observation.
    sessions.sessions[0].id.generation = 2;
    sessions.sessions[0].terminal = Some(10);
    watch.receive(2, Sessions::reply(&sessions).unwrap(), now);
    assert!(watch.take_request().is_none());
    let paired = watch.take_snapshot().unwrap();
    assert_eq!(paired.activity, activity);
    assert_eq!(paired.sessions, sessions);
    let cursor = request(&mut watch, 3, PollActivity::SPEC.name);
    assert_eq!(cursor, serde_json::to_value(&activity.cursor).unwrap());
}

#[test]
fn activity_observation_rejects_foreign_epochs_and_regressing_cursors() {
    let mut watch = AgentNotificationRequests::default();
    let local = epoch("workspace");
    let foreign = epoch("foreign");
    let current = activity(&local, 7);
    let wrong = activity(&foreign, 7);
    let now = Instant::now();
    watch.watch(Some(local.clone()));
    request(&mut watch, 1, Activity::SPEC.name);
    watch.receive(1, Activity::reply(&wrong).unwrap(), now);
    assert!(watch.take_snapshot().is_none());
    assert!(watch.take_request().is_none());
    assert_eq!(watch.retry_at(), Some(now + RETRY_DELAY));
    watch.retry_ready();

    request(&mut watch, 2, Activity::SPEC.name);
    watch.receive(2, Activity::reply(&current).unwrap(), now);
    request(&mut watch, 3, Sessions::SPEC.name);
    watch.receive(3, Sessions::reply(&sessions(&wrong)).unwrap(), now);
    assert!(watch.take_snapshot().is_none());
    assert!(watch.take_request().is_none());
    watch.retry_ready();

    request(&mut watch, 4, Activity::SPEC.name);
    watch.receive(4, Activity::reply(&current).unwrap(), now);
    request(&mut watch, 5, Sessions::SPEC.name);
    watch.receive(5, Sessions::reply(&sessions(&current)).unwrap(), now);
    assert!(watch.take_snapshot().is_some());
    request(&mut watch, 6, PollActivity::SPEC.name);
    watch.receive(6, PollActivity::reply(&activity(&local, 6)).unwrap(), now);
    assert!(watch.take_snapshot().is_none());
    assert!(watch.take_request().is_none());
    assert_eq!(watch.retry_at(), Some(now + RETRY_DELAY));
}

#[test]
fn activity_observation_requires_a_completion_for_the_exact_idle_terminal() {
    let mut watch = AgentNotificationRequests::default();
    let epoch = epoch("workspace");
    let mut valid = activity(&epoch, 1);
    let entry = &mut valid.entries[0];
    entry.status = AgentStatus::Idle;
    valid.turn_completions.push(AgentTurnCompletion {
        terminal: TerminalResource {
            session: entry.session.clone(),
            terminal: entry.terminal,
        },
        sequence: 1,
    });
    let mut wrong = valid.clone();
    wrong.turn_completions[0].terminal.terminal += 1;

    let now = Instant::now();
    watch.watch(Some(epoch));
    request(&mut watch, 1, Activity::SPEC.name);
    watch.receive(1, Activity::reply(&wrong).unwrap(), now);
    assert!(watch.take_snapshot().is_none());
    assert!(watch.take_request().is_none());
    assert_eq!(watch.retry_at(), Some(now + RETRY_DELAY));
    watch.retry_ready();

    request(&mut watch, 2, Activity::SPEC.name);
    watch.receive(2, Activity::reply(&valid).unwrap(), now);
    request(&mut watch, 3, Sessions::SPEC.name);
    let catalog = sessions(&valid);
    watch.receive(3, Sessions::reply(&catalog).unwrap(), now);
    assert_eq!(watch.take_snapshot().unwrap().activity, valid);
}

#[test]
fn activity_observation_retires_deadlines_leaves_and_late_replies() {
    let mut watch = AgentNotificationRequests::default();
    let epoch = epoch("workspace");
    let activity = activity(&epoch, 1);
    let now = Instant::now();
    watch.watch(Some(epoch.clone()));
    request(&mut watch, 1, Activity::SPEC.name);
    watch.expire(1, now);
    assert_eq!(watch.take_request(), Some(Message::Cancel { id: 1 }));
    assert!(watch.take_request().is_none());
    watch.receive(1, Activity::reply(&activity).unwrap(), now);
    assert!(watch.take_snapshot().is_none());

    watch.retry_ready();
    request(&mut watch, 2, Activity::SPEC.name);
    watch.receive(
        2,
        Reply::Error(RpcError {
            code: RpcErrorCode::Conflict,
            message: "temporarily unavailable".into(),
        }),
        now,
    );
    assert!(watch.take_request().is_none());
    assert_eq!(watch.retry_at(), Some(now + RETRY_DELAY));
    watch.retry_ready();
    request(&mut watch, 3, Activity::SPEC.name);
    watch.receive(3, Activity::reply(&activity).unwrap(), now);
    request(&mut watch, 4, Sessions::SPEC.name);
    watch.watch(None);
    assert_eq!(watch.take_request(), Some(Message::Cancel { id: 4 }));
    assert!(watch.take_request().is_none());

    watch.watch(Some(epoch));
    request(&mut watch, 5, Activity::SPEC.name);
    watch.receive(4, Sessions::reply(&sessions(&activity)).unwrap(), now);
    assert!(watch.take_snapshot().is_none());
}
