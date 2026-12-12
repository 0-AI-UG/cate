use super::{Feed, Notifications};
use cate_client::{DocumentConnection, NotificationSettings};
use cate_desktop::{AgentNotificationSnapshot, DesktopWorkspace};
use cate_model::{AgentProvider, AgentStatus, ClientId, EpochId, PanelId};
use cate_protocol::{
    agent_rpc::{ActivityCursor, ActivityEntry, ActivitySnapshot, AgentTurnCompletion},
    external_api::TerminalResource,
    terminal_rpc::{SessionCatalog, SessionId, SessionInfo, SessionState},
};
use std::{sync::Arc, time::Duration};

struct ActivityFixture {
    feed: Feed,
    observer: Notifications,
    revision: u64,
}

impl ActivityFixture {
    fn new() -> Self {
        let attachment =
            DocumentConnection::new(ClientId::new("desktop-app-notifications").unwrap())
                .attach()
                .unwrap();
        Self {
            feed: Feed {
                folder: DesktopWorkspace::Local("/notification-test".into()),
                connection: Arc::new((attachment, EpochId::new("notification-epoch").unwrap())),
                observation: None,
                warnings: None,
            },
            observer: Notifications::default(),
            revision: 0,
        }
    }

    fn observe(&mut self, millis: u64, states: &[(&str, AgentStatus)]) {
        self.revision += 1;
        let epoch = &self.feed.connection.1;
        let mut activity = Vec::new();
        let mut sessions = Vec::new();
        let mut completions = Vec::new();
        for (index, (panel, status)) in states.iter().enumerate() {
            let session = SessionId {
                epoch: epoch.clone(),
                panel: PanelId::new(*panel).unwrap(),
                generation: 1,
            };
            let terminal = index as u64 + 1;
            activity.push(ActivityEntry {
                session: session.clone(),
                terminal,
                provider: AgentProvider::Codex,
                status: *status,
            });
            if *status == AgentStatus::Idle {
                completions.push(AgentTurnCompletion {
                    terminal: TerminalResource {
                        session: session.clone(),
                        terminal,
                    },
                    sequence: 1,
                });
            }
            sessions.push(SessionInfo {
                id: session,
                state: SessionState::Running,
                terminal: Some(terminal),
                launch_operation: 0,
                continue_operation: 0,
                stop_operation: 0,
                can_continue: false,
                can_resume_agent: false,
            });
        }
        self.feed.observation = Some(Arc::new(AgentNotificationSnapshot {
            activity: ActivitySnapshot {
                cursor: ActivityCursor {
                    epoch: epoch.clone(),
                    revision: self.revision,
                },
                entries: activity,
                turn_completions: completions,
                permissions: Vec::new(),
                hooks_issues: Vec::new(),
            },
            sessions: SessionCatalog {
                epoch: epoch.clone(),
                sessions,
            },
        }));
        self.observer
            .observe(Some(&self.feed), Duration::from_millis(millis));
    }
}

#[test]
fn desktop_notification_delivery_uses_focus_and_settings_when_the_alert_becomes_due() {
    let mut fixture = ActivityFixture::new();
    let cases = [
        (NotificationSettings::default(), true, false),
        (
            NotificationSettings {
                enabled: false,
                only_when_unfocused: true,
            },
            false,
            false,
        ),
        (
            NotificationSettings {
                enabled: true,
                only_when_unfocused: false,
            },
            true,
            true,
        ),
    ];
    for (index, (settings, focused, expected)) in cases.into_iter().enumerate() {
        let now = index as u64 * 2000;
        fixture.observe(now, &[("agent", AgentStatus::Running)]);
        fixture.observe(now + 1, &[("agent", AgentStatus::AwaitingApproval)]);
        assert_eq!(
            fixture
                .observer
                .take_due(Duration::from_millis(now + 1_501), settings, focused)
                .len(),
            usize::from(expected)
        );
    }
}

#[test]
fn desktop_notifications_debounce_per_agent_and_drop_a_cancelled_alert() {
    let mut fixture = ActivityFixture::new();
    use AgentStatus::{AwaitingApproval, Idle, Running};

    fixture.observe(0, &[("a", Running), ("b", Running)]);
    fixture.observe(1, &[("a", Idle), ("b", Running)]);
    fixture.observe(200, &[("a", AwaitingApproval), ("b", Idle)]);
    let settings = NotificationSettings::default();
    assert!(
        fixture
            .observer
            .take_due(Duration::from_millis(1_699), settings, false)
            .is_empty()
    );
    let displayed = fixture
        .observer
        .take_due(Duration::from_millis(1_700), settings, false);
    let alerts = displayed
        .iter()
        .map(|alert| (alert.source_panel().unwrap().as_str(), alert.title.as_str()))
        .collect::<Vec<_>>();
    assert_eq!(
        alerts,
        [("a", "Codex needs permission"), ("b", "Codex needs input")]
    );

    fixture.observe(1_800, &[("a", Running), ("b", Idle)]);
    fixture.observe(1_801, &[("a", Idle), ("b", Idle)]);
    fixture.observe(1_802, &[("a", Running), ("b", Idle)]);
    assert!(
        fixture
            .observer
            .take_due(Duration::from_secs(4), settings, false)
            .is_empty()
    );
}

#[test]
fn an_unfocused_native_alert_retains_its_terminal_tag_and_display_text() {
    let mut fixture = ActivityFixture::new();
    fixture.observe(0, &[("p1", AgentStatus::Running)]);
    fixture.observe(1, &[("p1", AgentStatus::Idle)]);
    let alerts = fixture.observer.take_due(
        Duration::from_secs(2),
        NotificationSettings::default(),
        false,
    );
    let [alert] = &alerts[..] else {
        panic!("one notification is due for the idle terminal");
    };
    assert_eq!(alert.title, "Codex needs input");
    assert_eq!(alert.body, "Codex is waiting for your response.");
    assert_eq!(alert.source_panel().unwrap().as_str(), "p1");
    assert_eq!(
        fixture.observer.record_system_alert(alert).as_deref(),
        Some("cate-agent-notification-epoch:p1")
    );
    assert!(fixture.observer.toasts.is_empty());
}

#[test]
fn a_removed_terminal_or_replaced_workspace_retires_its_in_app_and_posted_alert() {
    let mut fixture = ActivityFixture::new();
    fixture.observe(
        0,
        &[
            ("p1", AgentStatus::Running),
            ("p2", AgentStatus::Running),
            ("p3", AgentStatus::Running),
        ],
    );
    fixture.observe(
        1,
        &[
            ("p1", AgentStatus::AwaitingApproval),
            ("p2", AgentStatus::AwaitingApproval),
            ("p3", AgentStatus::AwaitingApproval),
        ],
    );
    let alerts = fixture.observer.take_due(
        Duration::from_secs(2),
        NotificationSettings::default(),
        false,
    );
    assert_eq!(alerts.len(), 3);
    let mut posted = None;
    let mut removed_posted = None;
    let mut shown = None;
    for alert in alerts {
        match alert.source_panel().unwrap().as_str() {
            "p1" => posted = fixture.observer.record_system_alert(&alert),
            "p2" => shown = Some(fixture.observer.show_banner(alert)),
            "p3" => removed_posted = fixture.observer.record_system_alert(&alert),
            panel => panic!("unexpected notification from {panel}"),
        }
    }
    let posted = posted.unwrap();
    let removed_posted = removed_posted.unwrap();
    let shown = shown.unwrap();
    assert_eq!(fixture.observer.toasts.len(), 1);
    assert_eq!(shown.source_panel().unwrap().as_str(), "p2");
    let first_panel = PanelId::new("p1").unwrap();
    assert_eq!(
        fixture.observer.posted_alert(&posted),
        Some(Some(first_panel.clone()))
    );
    assert_eq!(
        fixture.observer.posted_alert(&removed_posted),
        Some(Some(PanelId::new("p3").unwrap()))
    );
    assert_eq!(
        fixture
            .observer
            .posted_alert("cate-agent-notification-epoch:nope"),
        None
    );

    fixture.observe(1100, &[("p1", AgentStatus::AwaitingApproval)]);
    assert!(fixture.observer.toasts.is_empty());
    assert!(!fixture.observer.dismiss_banner(&shown));
    assert_eq!(fixture.observer.posted_alert(&removed_posted), None);
    assert_eq!(
        fixture.observer.posted_alert(&posted),
        Some(Some(first_panel))
    );

    let mut other = ActivityFixture::new();
    other.feed.folder = DesktopWorkspace::Local("/other-notification-test".into());
    assert_eq!(
        fixture
            .observer
            .observe(Some(&other.feed), Duration::from_secs(4)),
        [posted.as_str()]
    );
    assert_eq!(fixture.observer.posted_alert(&posted), None);
    assert!(fixture.observer.toasts.is_empty());
    assert!(fixture.observer.deadline().is_none());
}

#[test]
fn dismissing_one_visible_toast_keeps_the_other_until_its_own_removal() {
    use AgentStatus::{AwaitingApproval, Idle, Running};

    let mut fixture = ActivityFixture::new();
    let settings = NotificationSettings {
        enabled: true,
        only_when_unfocused: false,
    };
    fixture.observe(0, &[("first", Running), ("second", Running)]);
    fixture.observe(1, &[("first", AwaitingApproval), ("second", Idle)]);
    let alerts = fixture
        .observer
        .take_due(Duration::from_secs(2), settings, true);
    let shown: Vec<_> = alerts
        .into_iter()
        .map(|alert| fixture.observer.show_banner(alert))
        .collect();
    let [first, second] = shown.as_slice() else {
        panic!("both focused workspace toasts should be shown");
    };
    assert_eq!(first.title, "Codex needs permission");
    assert_eq!(second.title, "Codex needs input");

    assert!(fixture.observer.dismiss_banner(first));
    assert!(!fixture.observer.dismiss_banner(first));
    assert_eq!(fixture.observer.toasts.len(), 1);
    assert!(Arc::ptr_eq(&fixture.observer.toasts[0], second));

    assert_eq!(
        super::super::TOAST_LIFETIME,
        Duration::from_secs(8),
        "the shell schedules expiry using the legacy default lifetime"
    );
    assert!(fixture.observer.dismiss_banner(second));
    assert!(fixture.observer.toasts.is_empty());
}
