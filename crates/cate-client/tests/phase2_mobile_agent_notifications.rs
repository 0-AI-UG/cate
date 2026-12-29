use cate_client::{
    AgentNotificationActivity, NotificationEvent, NotificationGate, NotificationSettings,
};
use cate_model::{AgentProvider, AgentStatus, EpochId, PanelId};
use cate_protocol::{
    agent_rpc::{ActivityCursor, ActivityEntry, ActivitySnapshot, AgentTurnCompletion},
    external_api::TerminalResource,
    terminal_rpc::{SessionCatalog, SessionId, SessionInfo, SessionState},
};
use std::time::Duration;

struct Activity {
    sessions: SessionCatalog,
    current: ActivitySnapshot,
    observer: AgentNotificationActivity,
    gate: NotificationGate<&'static str>,
}

impl Activity {
    fn new() -> Self {
        let epoch = EpochId::new("mobile-agent-fixture").unwrap();
        let sessions: Vec<_> = [("claude", 7), ("codex", 9)]
            .into_iter()
            .map(|(panel, terminal)| SessionInfo {
                id: SessionId {
                    epoch: epoch.clone(),
                    panel: PanelId::new(panel).unwrap(),
                    generation: 1,
                },
                state: SessionState::Running,
                terminal: Some(terminal),
                launch_operation: 0,
                stop_operation: 0,
                continue_operation: 0,
                can_continue: false,
                can_resume_agent: false,
            })
            .collect();
        let entries = sessions
            .iter()
            .zip([AgentProvider::ClaudeCode, AgentProvider::Codex])
            .map(|(session, provider)| ActivityEntry {
                background: false,
                context_pending: false,
                context_sent_at: None,
                session: session.id.clone(),
                terminal: session.terminal.unwrap(),
                provider,
                status: AgentStatus::Running,
            })
            .collect();
        let mut fixture = Self {
            sessions: SessionCatalog {
                epoch: epoch.clone(),
                sessions,
            },
            current: ActivitySnapshot {
                cursor: ActivityCursor {
                    epoch: epoch.clone(),
                    revision: 1,
                },
                entries,
                turn_completions: vec![],
                permissions: Vec::new(),
                hooks_issues: Vec::new(),
            },
            observer: AgentNotificationActivity::new(epoch),
            gate: NotificationGate::default(),
        };
        fixture.publish(0);
        fixture
    }

    fn terminal(&self) -> TerminalResource {
        let claude = &self.current.entries[0];
        TerminalResource {
            session: claude.session.clone(),
            terminal: claude.terminal,
        }
    }

    fn publish(&mut self, time: u64) {
        self.observer.observe(
            &self.current,
            &self.sessions,
            &mut self.gate,
            &"paired-workspace",
            Duration::from_millis(time),
        );
        self.current.cursor.revision += 1;
    }

    fn due(&mut self, time: u64, focused: bool) -> Vec<(&'static str, NotificationEvent)> {
        self.gate.take_due(
            Duration::from_millis(time),
            NotificationSettings::default(),
            focused,
        )
    }
}

#[test]
fn approval_delivery_targets_the_exact_waiting_agent_and_resume_cancels_the_wait() {
    let mut activity = Activity::new();
    let terminal = activity.terminal();
    let panel = &terminal.session.panel;
    assert!(!activity.observer.is_waiting(panel));
    assert!(activity.due(2500, false).is_empty());

    activity.current.entries[0].status = AgentStatus::AwaitingApproval;
    activity.publish(3000);
    assert_eq!(
        activity
            .observer
            .notification_terminal(panel, AgentStatus::AwaitingApproval),
        Some(terminal.clone())
    );
    assert!(
        !activity
            .observer
            .is_waiting(&activity.current.entries[1].session.panel)
    );
    assert!(activity.due(4795, false).is_empty());
    let notices = activity.due(4800, false);
    let [
        (
            workspace,
            NotificationEvent::AgentNeedsPermission {
                panel: noticed_panel,
                title,
                body,
            },
        ),
    ] = notices.as_slice()
    else {
        panic!("expected one background approval alert: {notices:?}");
    };
    assert_eq!(
        (*workspace, noticed_panel, title.as_str()),
        ("paired-workspace", panel, "Claude Code needs permission")
    );

    activity.current.entries[0].status = AgentStatus::Running;
    activity.publish(5000);
    assert!(!activity.observer.is_waiting(panel));
    assert!(activity.due(6900, false).is_empty());
    activity.current.entries[0].status = AgentStatus::AwaitingApproval;
    activity.publish(7000);
    activity.current.entries[0].status = AgentStatus::Running;
    activity.publish(7250);
    assert!(activity.due(9100, false).is_empty());

    assert_eq!(body, "Waiting for your approval.");
}

#[test]
fn a_foreground_completion_suppresses_delivery_without_clearing_agent_attention() {
    let mut activity = Activity::new();
    let terminal = activity.terminal();
    let panel = &terminal.session.panel;
    activity.current.entries[0].status = AgentStatus::Idle;
    activity.current.turn_completions = vec![AgentTurnCompletion {
        terminal: terminal.clone(),
        sequence: 1,
    }];
    activity.publish(500);
    assert_eq!(
        activity.gate.next_deadline(),
        Some(Duration::from_millis(2300))
    );
    assert!(activity.due(2300, true).is_empty());
    assert_eq!(
        activity
            .observer
            .notification_terminal(panel, AgentStatus::Idle),
        Some(terminal.clone())
    );
    assert!(activity.due(2500, false).is_empty());

    activity.current.entries[0].status = AgentStatus::Running;
    activity.current.turn_completions.clear();
    activity.publish(3000);
    assert!(
        activity
            .observer
            .notification_terminal(panel, AgentStatus::Idle)
            .is_none()
    );
    activity.current.entries[0].status = AgentStatus::Idle;
    activity.current.turn_completions = vec![AgentTurnCompletion {
        terminal: terminal.clone(),
        sequence: 2,
    }];
    activity.publish(3500);
    assert_eq!(
        activity.due(5300, false),
        [(
            "paired-workspace",
            NotificationEvent::AgentNeedsInput {
                panel: panel.clone(),
                title: "Claude Code needs input".into(),
                body: "Claude Code is waiting for your response.".into(),
            }
        )]
    );
}
