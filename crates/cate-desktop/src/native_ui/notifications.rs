use cate_client::{
    AgentNotificationActivity, DocumentConnectionId, NotificationEvent, NotificationGate,
    NotificationSettings,
};
use cate_desktop::{AgentNotificationSnapshot, DesktopWorkspace};
use cate_model::{AgentStatus, EpochId};
use cate_protocol::{
    PersistenceProblem,
    external_api::TerminalResource,
    notification_rpc::{NotificationSnapshot, WorkspaceWarning},
};
use gpui_kit::SystemNotification;
use std::{sync::Arc, time::Duration};

#[derive(Clone)]
pub(super) struct Feed {
    pub folder: DesktopWorkspace,
    pub connection: Arc<(DocumentConnectionId, EpochId)>,
    pub observation: Option<Arc<AgentNotificationSnapshot>>,
    pub warnings: Option<Arc<NotificationSnapshot>>,
}

#[derive(Default)]
pub(super) struct Notifications {
    connection: Option<Arc<(DocumentConnectionId, EpochId)>>,
    activity: Option<AgentNotificationActivity>,
    gate: NotificationGate<()>,
    warnings_gate: NotificationGate<()>,
    observed_warnings: Vec<WorkspaceWarning>,
    /// The in-app toasts, oldest first: at most [`MAX_TOASTS`].
    pub toasts: Vec<Arc<Banner>>,
    posted: Vec<(String, AlertTarget)>,
}

/// Legacy `MAX_TOASTS`: a fifth toast pushes out the oldest.
pub(super) const MAX_TOASTS: usize = 4;

#[derive(Clone)]
enum AlertTarget {
    Agent {
        terminal: TerminalResource,
        status: AgentStatus,
    },
    Warning(WorkspaceWarning),
}

impl AlertTarget {
    fn is_current(&self, activity: Option<&AgentNotificationActivity>) -> bool {
        match self {
            Self::Agent { terminal, status } => {
                activity
                    .and_then(|activity| {
                        activity.notification_terminal(&terminal.session.panel, *status)
                    })
                    .as_ref()
                    == Some(terminal)
            }
            Self::Warning(_) => true,
        }
    }
}

pub(super) struct Banner {
    target: AlertTarget,
    pub title: String,
    pub body: String,
}

impl Banner {
    /// The terminal a click on the toast shows (legacy toast `onClick`).
    pub fn source_panel(&self) -> Option<&cate_model::PanelId> {
        match &self.target {
            AlertTarget::Agent { terminal, .. } => Some(&terminal.session.panel),
            AlertTarget::Warning(_) => None,
        }
    }

    pub fn warning_key(&self) -> Option<&'static str> {
        match self.target {
            AlertTarget::Agent { .. } => None,
            AlertTarget::Warning(warning) => Some(warning_key(warning)),
        }
    }
}

fn warning_key(warning: WorkspaceWarning) -> &'static str {
    match warning {
        WorkspaceWarning::DocumentQuarantined => "document-quarantined",
        WorkspaceWarning::DocumentPersistenceBlocked { .. } => "document-persistence",
        WorkspaceWarning::SettingsQuarantined => "settings-quarantined",
    }
}

fn warning_banner(warning: WorkspaceWarning) -> Banner {
    let (title, body) = match warning {
        WorkspaceWarning::DocumentQuarantined => (
            "Workspace document quarantined",
            "Cate preserved the unreadable workspace document for recovery.",
        ),
        WorkspaceWarning::DocumentPersistenceBlocked { problem } => (
            "Workspace saving was interrupted",
            match problem {
                PersistenceProblem::ExternalEdit => "The workspace document changed outside Cate.",
                PersistenceProblem::Io => "Cate could not write the workspace document.",
                PersistenceProblem::UncertainDurability => {
                    "Cate could not verify that the workspace document was saved."
                }
            },
        ),
        WorkspaceWarning::SettingsQuarantined => (
            "Workspace settings quarantined",
            "Cate preserved the unreadable workspace settings. Cate API access stays off until the settings file is valid again.",
        ),
    };
    Banner {
        target: AlertTarget::Warning(warning),
        title: title.into(),
        body: body.into(),
    }
}

impl Notifications {
    pub fn observe(&mut self, feed: Option<&Feed>, now: Duration) -> Vec<String> {
        let mut retired = Vec::new();
        if !self
            .connection
            .as_ref()
            .zip(feed)
            .is_some_and(|(current, feed)| Arc::ptr_eq(current, &feed.connection))
        {
            self.gate.clear_workspace(&());
            self.warnings_gate.clear_workspace(&());
            self.observed_warnings.clear();
            self.toasts.clear();
            retired.extend(self.posted.drain(..).map(|(tag, _)| tag));
            self.connection = feed.map(|feed| feed.connection.clone());
            self.activity = None;
        }
        if let Some(feed) = feed
            && let Some(observation) = feed.observation.as_deref()
        {
            let activity = self
                .activity
                .get_or_insert_with(|| AgentNotificationActivity::new(feed.connection.1.clone()));
            activity.observe(
                &observation.activity,
                &observation.sessions,
                &mut self.gate,
                &(),
                now,
            );
        } else if self.activity.take().is_some() {
            self.gate.clear_workspace(&());
        }
        let activity = self.activity.as_ref();
        self.toasts
            .retain(|banner| banner.target.is_current(activity));
        retired.extend(
            self.posted
                .extract_if(.., |(_, target)| !target.is_current(self.activity.as_ref()))
                .map(|(tag, _)| tag),
        );
        if let Some(snapshot) = feed.and_then(|feed| feed.warnings.as_deref()) {
            for warning in &snapshot.warnings {
                if !self.observed_warnings.contains(warning) {
                    self.warnings_gate.schedule(
                        (),
                        NotificationEvent::WorkspaceWarning(*warning),
                        now,
                    );
                }
            }
            self.observed_warnings.clone_from(&snapshot.warnings);
        }
        retired
    }

    pub fn deadline(&self) -> Option<Duration> {
        self.gate
            .next_deadline()
            .into_iter()
            .chain(self.warnings_gate.next_deadline())
            .min()
    }

    pub fn take_due(
        &mut self,
        now: Duration,
        settings: NotificationSettings,
        focused: bool,
    ) -> Vec<Banner> {
        self.gate
            .take_due(now, settings, focused)
            .into_iter()
            .chain(self.warnings_gate.take_due(now, settings, focused))
            .filter_map(|(_, event)| {
                let (panel, title, body, status) = match event {
                    NotificationEvent::AgentNeedsPermission { panel, title, body } => {
                        (panel, title, body, AgentStatus::AwaitingApproval)
                    }
                    NotificationEvent::AgentNeedsInput { panel, title, body } => {
                        (panel, title, body, AgentStatus::Idle)
                    }
                    NotificationEvent::WorkspaceWarning(warning) => {
                        return Some(warning_banner(warning));
                    }
                };
                let terminal = self
                    .activity
                    .as_ref()?
                    .notification_terminal(&panel, status)?;
                Some(Banner {
                    target: AlertTarget::Agent { terminal, status },
                    title,
                    body,
                })
            })
            .collect()
    }

    /// Sends due system alerts and returns in-app banners for timed dismissal.
    pub fn deliver_due(
        &mut self,
        now: Duration,
        settings: NotificationSettings,
        focused: bool,
        mut send_system: impl FnMut(SystemNotification),
    ) -> Vec<Arc<Banner>> {
        let mut shown = Vec::new();
        for notification in self.take_due(now, settings, focused) {
            if focused {
                shown.push(self.show_banner(notification));
            } else if let Some(tag) = self.record_system_alert(&notification) {
                send_system(SystemNotification {
                    tag: tag.into(),
                    title: notification.title.into(),
                    body: notification.body.into(),
                    actions: Vec::new(),
                });
            }
        }
        shown
    }

    /// Whether this view posted the system alert `tag`, and the terminal a
    /// click on it shows (legacy `runNotificationAction`).
    pub fn posted_alert(&self, tag: &str) -> Option<Option<cate_model::PanelId>> {
        let (_, target) = self.posted.iter().find(|(posted, _)| posted == tag)?;
        Some(match target {
            AlertTarget::Agent { terminal, .. } => Some(terminal.session.panel.clone()),
            AlertTarget::Warning(_) => None,
        })
    }

    pub fn record_system_alert(&mut self, alert: &Banner) -> Option<String> {
        let connection = self.connection.as_ref()?;
        let epoch = connection.1.as_str();
        let tag = match &alert.target {
            AlertTarget::Agent { terminal, .. } => {
                format!("cate-agent-{epoch}:{}", terminal.session.panel.as_str())
            }
            AlertTarget::Warning(warning) => {
                format!("cate-warning-{epoch}:{}", warning_key(*warning))
            }
        };
        self.posted.retain(|(posted, _)| *posted != tag);
        self.posted.push((tag.clone(), alert.target.clone()));
        Some(tag)
    }

    /// Shows `alert` as the newest toast; it replaces an older one about the
    /// same warning or terminal. The returned handle dismisses exactly it.
    pub fn show_banner(&mut self, alert: Banner) -> Arc<Banner> {
        let alert = Arc::new(alert);
        self.toasts.retain(|prior| match alert.warning_key() {
            Some(key) => prior.warning_key() != Some(key),
            None => prior.source_panel() != alert.source_panel(),
        });
        self.toasts.push(alert.clone());
        let over = self.toasts.len().saturating_sub(MAX_TOASTS);
        self.toasts.drain(..over);
        alert
    }

    pub fn dismiss_banner(&mut self, displayed: &Arc<Banner>) -> bool {
        let len = self.toasts.len();
        self.toasts.retain(|banner| !Arc::ptr_eq(banner, displayed));
        self.toasts.len() != len
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_client::DocumentConnection;
    use cate_model::{AgentProvider, ClientId, PanelId};
    use cate_protocol::{
        agent_rpc::{ActivityCursor, ActivityEntry, ActivitySnapshot, AgentTurnCompletion},
        terminal_rpc::{SessionCatalog, SessionId, SessionInfo, SessionState},
    };

    fn feed() -> Feed {
        let attachment = DocumentConnection::new(ClientId::new("notifications").unwrap())
            .attach()
            .unwrap();
        Feed {
            folder: DesktopWorkspace::Local("/notification-fixture".into()),
            connection: Arc::new((attachment, EpochId::new("epoch").unwrap())),
            observation: None,
            warnings: None,
        }
    }

    fn observation(feed: &mut Feed, revision: u64, status: AgentStatus) {
        let epoch = feed.connection.1.clone();
        let session = SessionId {
            epoch: epoch.clone(),
            panel: PanelId::new("agent").unwrap(),
            generation: 1,
        };
        feed.observation = Some(Arc::new(AgentNotificationSnapshot {
            activity: ActivitySnapshot {
                cursor: ActivityCursor {
                    epoch: epoch.clone(),
                    revision,
                },
                entries: vec![ActivityEntry {
                    session: session.clone(),
                    terminal: 17,
                    provider: AgentProvider::Codex,
                    status,
                }],
                turn_completions: Vec::new(),
                permissions: Vec::new(),
                hooks_issues: Vec::new(),
            },
            sessions: SessionCatalog {
                epoch,
                sessions: vec![SessionInfo {
                    id: session,
                    state: SessionState::Running,
                    terminal: Some(17),
                    launch_operation: 0,
                    stop_operation: 0,
                    continue_operation: 0,
                    can_continue: false,
                    can_resume_agent: false,
                }],
            },
        }));
    }

    fn second_terminal(feed: &mut Feed, status: AgentStatus) {
        let snapshot = Arc::get_mut(feed.observation.as_mut().unwrap()).unwrap();
        let mut session = snapshot.sessions.sessions[0].clone();
        session.id.panel = PanelId::new("other").unwrap();
        session.terminal = Some(29);
        snapshot.activity.entries.push(ActivityEntry {
            session: session.id.clone(),
            terminal: 29,
            provider: AgentProvider::Codex,
            status,
        });
        snapshot.sessions.sessions.push(session);
    }

    #[test]
    fn an_unfocused_agent_alert_uses_only_the_installed_system_adapter() {
        let mut attached = feed();
        let mut notifications = Notifications::default();
        observation(&mut attached, 1, AgentStatus::Running);
        notifications.observe(Some(&attached), Duration::ZERO);
        observation(&mut attached, 2, AgentStatus::AwaitingApproval);
        notifications.observe(Some(&attached), Duration::ZERO);

        let mut posted = Vec::new();
        let banners = notifications.deliver_due(
            Duration::from_secs(2),
            NotificationSettings::default(),
            false,
            |notification| posted.push(notification),
        );
        let [alert] = posted.as_slice() else {
            panic!("the installed adapter should receive one notification");
        };
        assert_eq!(alert.title.as_str(), "Codex needs permission");
        assert_eq!(alert.tag.as_str(), "cate-agent-epoch:agent");
        assert_eq!(
            notifications.posted_alert(&alert.tag),
            Some(Some(PanelId::new("agent").unwrap()))
        );
        assert!(banners.is_empty());
        assert!(notifications.toasts.is_empty());
    }

    #[test]
    fn retained_workspace_warnings_deliver_once_and_retire_with_the_feed() {
        use cate_protocol::notification_rpc::NotificationCursor;

        let mut attached = feed();
        attached.warnings = Some(Arc::new(NotificationSnapshot {
            cursor: NotificationCursor {
                epoch: attached.connection.1.clone(),
                revision: 2,
            },
            warnings: vec![
                WorkspaceWarning::DocumentQuarantined,
                WorkspaceWarning::DocumentPersistenceBlocked {
                    problem: PersistenceProblem::ExternalEdit,
                },
            ],
        }));
        let mut view = Notifications::default();
        assert!(view.observe(Some(&attached), Duration::ZERO).is_empty());
        view.observe(Some(&attached), Duration::from_millis(250));
        let now = Duration::from_millis(300);
        let due = view.take_due(now, NotificationSettings::default(), false);
        assert_eq!(due.len(), 2);
        let tags: Vec<_> = due
            .iter()
            .map(|alert| view.record_system_alert(alert).unwrap())
            .collect();
        assert_eq!(
            tags,
            [
                "cate-warning-epoch:document-quarantined",
                "cate-warning-epoch:document-persistence",
            ]
        );
        for alert in due {
            view.show_banner(alert);
        }
        assert_eq!(view.toasts.len(), 2);
        assert!(view.observe(Some(&attached), now).is_empty());
        assert!(view.deadline().is_none());
        assert_eq!(view.observe(None, now), tags);
        assert!(view.toasts.is_empty());
    }

    #[test]
    fn at_most_four_toasts_show_and_each_agent_toast_names_its_terminal() {
        use cate_protocol::terminal_rpc::SessionId;
        let agent = |panel: &str| Banner {
            target: AlertTarget::Agent {
                terminal: TerminalResource {
                    session: SessionId {
                        epoch: EpochId::new("epoch").unwrap(),
                        panel: PanelId::new(panel).unwrap(),
                        generation: 1,
                    },
                    terminal: 1,
                },
                status: AgentStatus::Idle,
            },
            title: panel.into(),
            body: String::new(),
        };
        let mut view = Notifications::default();
        view.show_banner(warning_banner(WorkspaceWarning::DocumentQuarantined));
        for panel in ["one", "two", "three", "four"] {
            view.show_banner(agent(panel));
        }
        let titles = |view: &Notifications| {
            view.toasts
                .iter()
                .map(|toast| toast.title.clone())
                .collect::<Vec<_>>()
        };
        // The oldest leaves for the fifth, like legacy.
        assert_eq!(titles(&view), ["one", "two", "three", "four"]);
        // A newer toast about the same terminal replaces its older one.
        view.show_banner(agent("two"));
        assert_eq!(titles(&view), ["one", "three", "four", "two"]);
        assert_eq!(
            view.toasts[0].source_panel(),
            Some(&PanelId::new("one").unwrap())
        );
        assert_eq!(
            warning_banner(WorkspaceWarning::DocumentQuarantined).source_panel(),
            None
        );
    }

    #[test]
    fn an_in_app_input_toast_carries_its_live_terminal_action_and_retires_once() {
        let mut attached = feed();
        let mut view = Notifications::default();
        observation(&mut attached, 1, AgentStatus::Running);
        view.observe(Some(&attached), Duration::ZERO);
        observation(&mut attached, 2, AgentStatus::Idle);
        let completed = Arc::get_mut(attached.observation.as_mut().unwrap()).unwrap();
        let entry = &completed.activity.entries[0];
        completed
            .activity
            .turn_completions
            .push(AgentTurnCompletion {
                terminal: TerminalResource {
                    session: entry.session.clone(),
                    terminal: entry.terminal,
                },
                sequence: 1,
            });
        view.observe(Some(&attached), Duration::ZERO);

        let now = Duration::from_secs(2);
        let settings = NotificationSettings {
            enabled: true,
            only_when_unfocused: false,
        };
        let alert = view
            .take_due(now, settings, true)
            .pop()
            .expect("an idle transition must display an input notification");
        let displayed = view.show_banner(alert);
        assert_eq!(displayed.title, "Codex needs input");
        assert_eq!(displayed.body, "Codex is waiting for your response.");
        let session = &attached.observation.as_ref().unwrap().sessions.sessions[0];
        assert_eq!(displayed.source_panel(), Some(&session.id.panel));
        let AlertTarget::Agent { terminal, status } = &displayed.target else {
            panic!("the input toast must carry a live terminal target");
        };
        assert_eq!(
            (*status, &terminal.session),
            (AgentStatus::Idle, &session.id)
        );
        assert_eq!(Some(terminal.terminal), session.terminal);

        assert!(view.dismiss_banner(&displayed));
        assert!(!view.dismiss_banner(&displayed));
        assert!(view.toasts.is_empty());
        view.observe(Some(&attached), now);
        assert!(view.take_due(now, settings, true).is_empty());
    }

    #[test]
    fn dismiss_only_retires_the_exact_displayed_banner() {
        let mut view = Notifications::default();
        let warning = WorkspaceWarning::DocumentQuarantined;
        view.show_banner(warning_banner(warning));
        let old_warning = view.toasts[0].clone();
        view.show_banner(warning_banner(warning));
        assert_eq!(view.toasts.len(), 1);
        let current_warning = view.toasts[0].clone();
        assert!(!view.dismiss_banner(&old_warning));
        assert!(view.dismiss_banner(&current_warning));
        assert!(view.toasts.is_empty());

        let mut attached = feed();
        observation(&mut attached, 1, AgentStatus::Running);
        view.observe(Some(&attached), Duration::ZERO);
        observation(&mut attached, 2, AgentStatus::AwaitingApproval);
        view.observe(Some(&attached), Duration::ZERO);
        let alert = view
            .take_due(
                Duration::from_secs(2),
                NotificationSettings::default(),
                false,
            )
            .pop()
            .unwrap();
        view.show_banner(alert);
        let old_agent = view.toasts.last().unwrap().clone();

        attached.connection = Arc::new((*attached.connection).clone());
        observation(&mut attached, 1, AgentStatus::Running);
        view.observe(Some(&attached), Duration::from_secs(2));
        observation(&mut attached, 2, AgentStatus::AwaitingApproval);
        view.observe(Some(&attached), Duration::from_secs(2));
        let alert = view
            .take_due(
                Duration::from_secs(4),
                NotificationSettings::default(),
                false,
            )
            .pop()
            .unwrap();
        view.show_banner(alert);
        let current_agent = view.toasts.last().unwrap().clone();
        assert!(!view.dismiss_banner(&old_agent));
        assert!(view.dismiss_banner(&current_agent));
        assert!(view.toasts.is_empty());
    }

    #[test]
    fn notification_view_retires_only_posted_alerts_whose_live_target_ends() {
        let mut attached = feed();
        let mut view = Notifications::default();
        observation(&mut attached, 1, AgentStatus::Running);
        second_terminal(&mut attached, AgentStatus::Running);
        assert!(view.observe(Some(&attached), Duration::ZERO).is_empty());

        observation(&mut attached, 2, AgentStatus::AwaitingApproval);
        second_terminal(&mut attached, AgentStatus::AwaitingApproval);
        assert!(view.observe(Some(&attached), Duration::ZERO).is_empty());
        let due = view.take_due(
            Duration::from_secs(2),
            NotificationSettings::default(),
            false,
        );
        assert_eq!(due.len(), 2);
        assert_eq!(
            view.record_system_alert(&due[0]).unwrap(),
            "cate-agent-epoch:agent"
        );
        assert_eq!(
            view.record_system_alert(&due[1]).unwrap(),
            "cate-agent-epoch:other"
        );

        observation(&mut attached, 3, AgentStatus::Running);
        second_terminal(&mut attached, AgentStatus::AwaitingApproval);
        assert_eq!(
            view.observe(Some(&attached), Duration::from_secs(4)),
            ["cate-agent-epoch:agent"]
        );
        assert!(
            view.observe(Some(&attached), Duration::from_secs(4))
                .is_empty()
        );
        assert_eq!(
            view.observe(None, Duration::from_secs(6)),
            ["cate-agent-epoch:other"]
        );
        assert!(view.observe(None, Duration::from_secs(6)).is_empty());
    }

    #[test]
    fn notification_view_retires_a_posted_alert_on_same_panel_terminal_replacement() {
        let mut attached = feed();
        let mut view = Notifications::default();
        observation(&mut attached, 1, AgentStatus::Running);
        view.observe(Some(&attached), Duration::ZERO);
        observation(&mut attached, 2, AgentStatus::AwaitingApproval);
        view.observe(Some(&attached), Duration::ZERO);
        let posted = view.take_due(
            Duration::from_secs(2),
            NotificationSettings::default(),
            false,
        );
        let tag = view.record_system_alert(&posted[0]).unwrap();
        assert_eq!(
            view.posted_alert(&tag),
            Some(posted[0].source_panel().cloned())
        );
        assert_eq!(view.posted_alert("cate-agent-other:panel"), None);

        observation(&mut attached, 3, AgentStatus::AwaitingApproval);
        let snapshot = Arc::get_mut(attached.observation.as_mut().unwrap()).unwrap();
        snapshot.sessions.sessions[0].id.generation = 2;
        snapshot.sessions.sessions[0].terminal = Some(99);
        snapshot.activity.entries[0].session.generation = 2;
        snapshot.activity.entries[0].terminal = 99;
        assert_eq!(
            view.observe(Some(&attached), Duration::from_secs(4))
                .as_slice(),
            std::slice::from_ref(&tag)
        );

        let replacement = view.take_due(
            Duration::from_secs(6),
            NotificationSettings::default(),
            false,
        );
        assert!(
            matches!(&replacement[0].target, AlertTarget::Agent { terminal, .. } if terminal.terminal == 99)
        );
        assert_eq!(view.record_system_alert(&replacement[0]), Some(tag.clone()));

        let mut reattached = attached.clone();
        reattached.connection = Arc::new((*attached.connection).clone());
        assert_eq!(
            view.observe(Some(&reattached), Duration::from_secs(6)),
            [tag]
        );
        assert_eq!(view.deadline(), None);
    }

    #[test]
    fn notification_view_delivers_completion_and_clears_it_when_the_conversation_resets() {
        let mut attached = feed();
        let mut view = Notifications::default();
        observation(&mut attached, 1, AgentStatus::Running);
        view.observe(Some(&attached), Duration::ZERO);
        observation(&mut attached, 2, AgentStatus::Idle);
        let completed = Arc::get_mut(attached.observation.as_mut().unwrap()).unwrap();
        let entry = &completed.activity.entries[0];
        completed
            .activity
            .turn_completions
            .push(AgentTurnCompletion {
                terminal: TerminalResource {
                    session: entry.session.clone(),
                    terminal: entry.terminal,
                },
                sequence: 1,
            });
        view.observe(Some(&attached), Duration::ZERO);
        let mut due = view.take_due(
            Duration::from_secs(2),
            NotificationSettings::default(),
            false,
        );
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].title, "Codex needs input");
        assert!(
            matches!(&due[0].target, AlertTarget::Agent { terminal, .. } if terminal.terminal == 17)
        );
        view.show_banner(due.pop().unwrap());
        observation(&mut attached, 3, AgentStatus::Idle);
        view.observe(Some(&attached), Duration::from_secs(2));
        assert!(view.toasts.is_empty());
    }

    #[test]
    fn notification_view_retires_pending_delivery_on_same_epoch_reattachment() {
        let mut attached = feed();
        let mut view = Notifications::default();
        observation(&mut attached, 1, AgentStatus::Running);
        view.observe(Some(&attached), Duration::ZERO);
        observation(&mut attached, 2, AgentStatus::AwaitingApproval);
        view.observe(Some(&attached), Duration::ZERO);
        assert_eq!(view.deadline(), Some(cate_client::AGENT_WAIT_SETTLE));

        let mut reattached = attached.clone();
        reattached.connection = Arc::new((*attached.connection).clone());
        view.observe(Some(&reattached), Duration::from_millis(200));
        assert_eq!(view.deadline(), None);
        assert!(
            view.take_due(
                Duration::from_secs(2),
                NotificationSettings::default(),
                false
            )
            .is_empty()
        );

        observation(&mut reattached, 3, AgentStatus::Running);
        view.observe(Some(&reattached), Duration::from_secs(2));
        observation(&mut reattached, 4, AgentStatus::AwaitingApproval);
        view.observe(Some(&reattached), Duration::from_secs(2));
        let mut due = view.take_due(
            Duration::from_secs(4),
            NotificationSettings::default(),
            false,
        );
        assert_eq!(due.len(), 1);
        view.show_banner(due.pop().unwrap());
        observation(&mut reattached, 5, AgentStatus::Running);
        view.observe(Some(&reattached), Duration::from_secs(4));
        assert!(view.toasts.is_empty());
    }
}

#[cfg(test)]
#[path = "phase2_desktop_app_notifications.rs"]
mod phase2_desktop_app;
