use super::*;
use crate::NotificationSettings;
use cate_model::{AgentProvider, AgentStatus, PanelId};
use cate_protocol::{
    agent_rpc::{ActivityCursor, ActivityEntry, AgentTurnCompletion},
    terminal_rpc::{SessionId, SessionInfo, SessionState},
};

fn running_session(epoch: &str, generation: u64, terminal: u64) -> SessionInfo {
    SessionInfo {
        id: SessionId {
            epoch: EpochId::new(epoch).unwrap(),
            panel: PanelId::new("terminal").unwrap(),
            generation,
        },
        state: SessionState::Running,
        terminal: Some(terminal),
        launch_operation: 0,
        stop_operation: 0,
        continue_operation: 0,
        can_continue: false,
        can_resume_agent: false,
    }
}

fn snapshot(session: &SessionInfo, revision: u64, status: AgentStatus) -> ActivitySnapshot {
    ActivitySnapshot {
        cursor: ActivityCursor {
            epoch: session.id.epoch.clone(),
            revision,
        },
        entries: vec![ActivityEntry {
            background: false,
            context_pending: false,
            context_sent_at: None,
            session: session.id.clone(),
            terminal: session.terminal.unwrap(),
            provider: AgentProvider::Codex,
            status,
        }],
        turn_completions: Vec::new(),
        permissions: Vec::new(),
        hooks_issues: Vec::new(),
    }
}

fn completed(session: &SessionInfo, revision: u64, sequence: u64) -> ActivitySnapshot {
    let mut activity = snapshot(session, revision, AgentStatus::Idle);
    activity.turn_completions.push(AgentTurnCompletion {
        terminal: TerminalResource {
            session: session.id.clone(),
            terminal: session.terminal.unwrap(),
        },
        sequence,
    });
    activity
}

struct Fixture {
    sessions: SessionCatalog,
    activity: AgentNotificationActivity,
    gate: NotificationGate<&'static str>,
}

impl Fixture {
    fn new(session: SessionInfo) -> Self {
        let epoch = session.id.epoch.clone();
        Self {
            sessions: SessionCatalog {
                epoch: epoch.clone(),
                sessions: vec![session],
            },
            activity: AgentNotificationActivity::new(epoch),
            gate: NotificationGate::default(),
        }
    }

    fn observe(&mut self, snapshot: ActivitySnapshot, now: u64) {
        self.activity.observe(
            &snapshot,
            &self.sessions,
            &mut self.gate,
            &"workspace",
            Duration::from_millis(now),
        );
    }

    fn due(&mut self, now: u64) -> Vec<(&'static str, NotificationEvent)> {
        self.gate.take_due(
            Duration::from_millis(now),
            NotificationSettings::default(),
            false,
        )
    }
}

#[test]
fn baseline_and_idle_are_quiet_until_the_current_agent_requests_approval() {
    let session = running_session("epoch", 1, 9);
    let mut fixture = Fixture::new(session.clone());
    fixture.observe(snapshot(&session, 1, AgentStatus::AwaitingApproval), 0);
    assert_eq!(fixture.gate.next_deadline(), None);
    fixture.observe(snapshot(&session, 2, AgentStatus::Running), 50);
    fixture.observe(snapshot(&session, 3, AgentStatus::Idle), 100);
    assert_eq!(fixture.gate.next_deadline(), None);

    fixture.observe(snapshot(&session, 4, AgentStatus::AwaitingApproval), 150);
    fixture.observe(snapshot(&session, 4, AgentStatus::AwaitingApproval), 250);
    fixture.observe(snapshot(&session, 5, AgentStatus::AwaitingApproval), 375);
    assert!(fixture.due(1945).is_empty());
    assert_eq!(
        fixture.due(1950),
        [(
            "workspace",
            NotificationEvent::AgentNeedsPermission {
                panel: session.id.panel,
                title: "Codex needs permission".into(),
                body: "Waiting for your approval.".into(),
            }
        )]
    );
}

#[test]
fn completion_only_notifies_once_while_waiting_for_input() {
    let session = running_session("epoch", 1, 9);
    let mut fixture = Fixture::new(session.clone());
    fixture.observe(completed(&session, 1, 1), 0);
    assert_eq!(fixture.gate.next_deadline(), None);
    fixture.observe(snapshot(&session, 2, AgentStatus::Running), 50);
    fixture.observe(completed(&session, 3, 2), 100);
    fixture.observe(completed(&session, 4, 2), 200);
    assert!(fixture.due(1895).is_empty());
    assert_eq!(
        fixture.due(1900),
        [(
            "workspace",
            NotificationEvent::AgentNeedsInput {
                panel: session.id.panel.clone(),
                title: "Codex needs input".into(),
                body: "Codex is waiting for your response.".into(),
            }
        )]
    );
    fixture.observe(completed(&session, 5, 2), 1950);
    assert_eq!(fixture.gate.next_deadline(), None);

    fixture.observe(snapshot(&session, 6, AgentStatus::Running), 2050);
    fixture.observe(completed(&session, 7, 3), 2100);
    assert!(fixture.gate.next_deadline().is_some());
    fixture.observe(snapshot(&session, 8, AgentStatus::Idle), 2150);
    fixture.observe(completed(&session, 7, 3), 2200);
    assert!(fixture.due(3500).is_empty());
    fixture.observe(completed(&session, 9, 4), 3550);
    assert_eq!(fixture.due(5350).len(), 1);
}

#[test]
fn an_agent_whose_helper_works_on_notifies_once_when_all_of_it_ended() {
    let session = running_session("epoch", 1, 9);
    let mut fixture = Fixture::new(session.clone());
    fixture.observe(snapshot(&session, 1, AgentStatus::Running), 0);
    let mut beside = snapshot(&session, 2, AgentStatus::Idle);
    beside.entries[0].background = true;
    fixture.observe(beside, 50);
    assert_eq!(fixture.gate.next_deadline(), None);
    // The helper asks after its agent's turn, which needs the person too.
    fixture.observe(snapshot(&session, 3, AgentStatus::AwaitingApproval), 100);
    assert_eq!(fixture.due(1900).len(), 1);
    fixture.observe(completed(&session, 4, 1), 2000);
    // Another change of the entry neither takes it back nor repeats it.
    let mut context = completed(&session, 5, 1);
    context.entries[0].context_pending = true;
    fixture.observe(context, 2100);
    assert_eq!(fixture.due(3800).len(), 1);
    assert!(fixture.due(9000).is_empty());
}

#[test]
fn running_or_disappearing_agent_cancels_the_wait_and_stale_activity_cannot_reopen_it() {
    let session = running_session("epoch", 1, 9);
    let stale_epoch = running_session("old-epoch", 1, 9);
    let mut fixture = Fixture::new(session.clone());
    fixture.observe(snapshot(&session, 1, AgentStatus::Running), 0);
    fixture.observe(snapshot(&session, 2, AgentStatus::AwaitingApproval), 50);
    fixture.observe(snapshot(&session, 3, AgentStatus::Running), 100);
    fixture.observe(snapshot(&session, 2, AgentStatus::AwaitingApproval), 150);
    fixture.observe(
        snapshot(&stale_epoch, 100, AgentStatus::AwaitingApproval),
        175,
    );
    assert_eq!(fixture.gate.next_deadline(), None);
    fixture.observe(snapshot(&session, 4, AgentStatus::AwaitingApproval), 200);
    assert!(fixture.gate.next_deadline().is_some());

    let mut gone = snapshot(&session, 5, AgentStatus::Exited);
    gone.entries.clear();
    fixture.observe(gone, 250);
    assert!(fixture.due(5000).is_empty());
}

#[test]
fn panel_reuse_requires_the_current_generation_and_terminal_number() {
    let old = running_session("epoch", 1, 9);
    let new = running_session("epoch", 2, 17);
    let mut fixture = Fixture::new(old.clone());
    fixture.observe(snapshot(&old, 1, AgentStatus::Running), 0);
    fixture.observe(snapshot(&old, 2, AgentStatus::AwaitingApproval), 50);
    assert!(fixture.gate.next_deadline().is_some());

    fixture.sessions.sessions = vec![new.clone()];
    fixture
        .activity
        .reconcile_sessions(&fixture.sessions, &mut fixture.gate, &"workspace");
    assert_eq!(fixture.gate.next_deadline(), None);
    fixture.observe(snapshot(&old, 3, AgentStatus::AwaitingApproval), 100);
    let mut wrong_terminal = snapshot(&new, 4, AgentStatus::AwaitingApproval);
    wrong_terminal.entries[0].terminal = old.terminal.unwrap();
    fixture.observe(wrong_terminal, 150);
    let mut ambiguous = snapshot(&new, 5, AgentStatus::AwaitingApproval);
    ambiguous.entries.push(ambiguous.entries[0].clone());
    fixture.observe(ambiguous, 200);
    assert_eq!(fixture.gate.next_deadline(), None);

    fixture.observe(snapshot(&new, 6, AgentStatus::AwaitingApproval), 250);
    assert_eq!(fixture.due(2050).len(), 1);
}

#[test]
fn permission_alert_names_the_request_and_a_denied_turn_end_stays_silent() {
    let session = running_session("epoch", 1, 9);
    let mut fixture = Fixture::new(session.clone());
    fixture.observe(snapshot(&session, 1, AgentStatus::Running), 0);
    let mut asking = snapshot(&session, 2, AgentStatus::AwaitingApproval);
    asking
        .permissions
        .push(cate_protocol::agent_rpc::AgentPermission {
            terminal: TerminalResource {
                session: session.id.clone(),
                terminal: session.terminal.unwrap(),
            },
            detail: "printf ready".into(),
            question: false,
            ask_id: None,
            standing: false,
        });
    fixture.observe(asking, 50);
    assert_eq!(
        fixture.due(1850),
        [(
            "workspace",
            NotificationEvent::AgentNeedsPermission {
                panel: session.id.panel.clone(),
                title: "Codex needs permission".into(),
                body: "printf ready".into(),
            }
        )]
    );
    // Denied at the terminal: the runtime names no completion.
    fixture.observe(snapshot(&session, 3, AgentStatus::Idle), 2000);
    assert!(fixture.due(5000).is_empty());
    // The next ordinary turn completes with an alert again.
    fixture.observe(snapshot(&session, 4, AgentStatus::Running), 5500);
    fixture.observe(completed(&session, 5, 2), 6000);
    assert_eq!(fixture.due(8000).len(), 1);
}

#[test]
fn a_plan_offered_at_the_prompt_asks_for_permission_once_the_turn_is_over() {
    let session = running_session("epoch", 1, 9);
    let mut fixture = Fixture::new(session.clone());
    fixture.observe(snapshot(&session, 1, AgentStatus::Running), 0);
    let mut offering = completed(&session, 2, 1);
    offering
        .permissions
        .push(cate_protocol::agent_rpc::AgentPermission {
            terminal: TerminalResource {
                session: session.id.clone(),
                terminal: session.terminal.unwrap(),
            },
            detail: "Start on this plan?".into(),
            question: false,
            ask_id: None,
            standing: true,
        });
    assert!(offering.valid());
    // Not while an agent it started still works.
    let mut early = offering.clone();
    early.turn_completions.clear();
    fixture.observe(early, 50);
    assert_eq!(fixture.gate.next_deadline(), None);
    offering.cursor.revision = 3;
    fixture.observe(offering, 100);
    let due = fixture.due(1900);
    assert!(matches!(
        &due[..],
        [(_, NotificationEvent::AgentNeedsPermission { body, .. })] if body == "Start on this plan?"
    ));
}

#[test]
fn a_question_is_told_as_one_also_while_the_agent_works_on() {
    let session = running_session("epoch", 1, 9);
    let mut fixture = Fixture::new(session.clone());
    let asking = |revision, status, standing| {
        let mut asking = snapshot(&session, revision, status);
        asking
            .permissions
            .push(cate_protocol::agent_rpc::AgentPermission {
                terminal: TerminalResource {
                    session: session.id.clone(),
                    terminal: session.terminal.unwrap(),
                },
                detail: "Which branch?".into(),
                question: true,
                ask_id: Some("q1".into()),
                standing,
            });
        assert!(asking.valid());
        asking
    };
    let question = (
        "workspace",
        NotificationEvent::AgentQuestion {
            panel: session.id.panel.clone(),
            title: "Codex has a question".into(),
            body: "Which branch?".into(),
            ask_id: Some("q1".into()),
        },
    );
    fixture.observe(snapshot(&session, 1, AgentStatus::Running), 0);
    fixture.observe(asking(2, AgentStatus::AwaitingApproval, false), 50);
    assert_eq!(fixture.due(1850), std::slice::from_ref(&question));

    fixture.observe(snapshot(&session, 3, AgentStatus::Running), 2000);
    fixture.observe(asking(4, AgentStatus::Running, true), 2050);
    assert_eq!(fixture.due(3850), [question]);
}
