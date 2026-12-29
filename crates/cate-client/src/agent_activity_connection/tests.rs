use super::*;
use crate::{AgentNotificationActivity, NotificationEvent, NotificationGate, NotificationSettings};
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
            background: false,
            context_pending: false,
            context_sent_at: None,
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
        permissions: Vec::new(),
        hooks_issues: Vec::new(),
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
fn the_same_agent_panel_id_has_independent_activity_on_each_workspace_attachment() {
    let now = Instant::now();
    let alpha = epoch("alpha");
    let beta = epoch("beta");
    let mut first = AgentNotificationRequests::default();
    let mut second = AgentNotificationRequests::default();
    let mut first_activity = AgentNotificationActivity::new(alpha.clone());
    let mut second_activity = AgentNotificationActivity::new(beta.clone());
    let mut alerts = NotificationGate::default();
    let pending = NotificationEvent::AgentNeedsInput {
        panel: PanelId::new("agent").unwrap(),
        title: "Codex needs input".into(),
        body: "Codex is waiting.".into(),
    };
    for (watch, observer, epoch) in [
        (&mut first, &mut first_activity, &alpha),
        (&mut second, &mut second_activity, &beta),
    ] {
        let mut initial = activity(epoch, 1);
        let entry = &mut initial.entries[0];
        entry.status = AgentStatus::Idle;
        initial.turn_completions.push(AgentTurnCompletion {
            terminal: TerminalResource {
                session: entry.session.clone(),
                terminal: entry.terminal,
            },
            sequence: 1,
        });
        watch.watch(Some(epoch.clone()));
        request(watch, 1, Activity::SPEC.name);
        watch.receive(1, Activity::reply(&initial).unwrap(), now);
        request(watch, 2, Sessions::SPEC.name);
        watch.receive(2, Sessions::reply(&sessions(&initial)).unwrap(), now);
        let paired = watch.take_snapshot().unwrap();
        assert_eq!(paired.activity, initial);
        observer.observe(
            &paired.activity,
            &paired.sessions,
            &mut alerts,
            epoch,
            Duration::ZERO,
        );
        assert_eq!(
            request(watch, 3, PollActivity::SPEC.name),
            serde_json::to_value(&initial.cursor).unwrap()
        );
    }
    assert_eq!(alerts.next_deadline(), None);
    alerts.schedule(alpha.clone(), pending.clone(), Duration::ZERO);
    alerts.schedule(beta.clone(), pending.clone(), Duration::ZERO);

    let mut running = activity(&alpha, 2);
    running.entries[0].status = AgentStatus::Running;
    first.receive(3, PollActivity::reply(&running).unwrap(), now);
    request(&mut first, 4, Sessions::SPEC.name);
    first.receive(4, Sessions::reply(&sessions(&running)).unwrap(), now);
    let paired = first.take_snapshot().unwrap();
    assert_eq!(paired.activity, running);
    first_activity.observe(
        &paired.activity,
        &paired.sessions,
        &mut alerts,
        &alpha,
        Duration::from_millis(10),
    );
    assert_eq!(
        alerts.take_due(
            Duration::from_secs(5),
            NotificationSettings::default(),
            false,
        ),
        vec![(beta.clone(), pending)]
    );
    assert!(second.take_snapshot().is_none());
    assert!(second.take_request().is_none());

    request(&mut first, 5, PollActivity::SPEC.name);
    first.watch(None);
    assert_eq!(first.take_request(), Some(Message::Cancel { id: 5 }));
    first.receive(5, PollActivity::reply(&activity(&alpha, 3)).unwrap(), now);
    assert!(first.take_snapshot().is_none());
    assert!(first.take_request().is_none());

    let mut survivor = activity(&beta, 2);
    survivor.entries[0].status = AgentStatus::Running;
    second.receive(3, PollActivity::reply(&survivor).unwrap(), now);
    request(&mut second, 4, Sessions::SPEC.name);
    second.receive(4, Sessions::reply(&sessions(&survivor)).unwrap(), now);
    assert_eq!(second.take_snapshot().unwrap().activity, survivor);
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
