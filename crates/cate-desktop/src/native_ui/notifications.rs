use cate_client::{
    AgentNotificationActivity, NotificationEvent, NotificationGate, NotificationSettings,
};
use cate_desktop::{AgentNotificationSnapshot, DesktopWorkspace, OpenWorkspace};
use cate_model::{AgentStatus, EpochId, PanelId};
use cate_protocol::{
    PersistenceProblem,
    external_api::TerminalResource,
    notification_rpc::{NotificationSnapshot, ResetFile, WorkspaceWarning},
};
use gpui_kit::SystemNotification;
use std::{sync::Arc, time::Duration};

/// What one open workspace reports. A new runtime has a new epoch.
#[derive(Clone)]
pub(super) struct Feed {
    pub folder: DesktopWorkspace,
    pub epoch: EpochId,
    pub observation: Option<Arc<AgentNotificationSnapshot>>,
    pub warnings: Option<Arc<NotificationSnapshot>>,
}

impl Feed {
    /// A workspace the window has open and does not show.
    pub fn kept(open: &OpenWorkspace) -> Option<Self> {
        let epoch = match (&open.activity, &open.warnings) {
            (Some(activity), _) => &activity.activity.cursor.epoch,
            (None, warnings) => &warnings.as_ref()?.cursor.epoch,
        };
        Some(Self {
            folder: open.workspace.clone(),
            epoch: epoch.clone(),
            observation: open.activity.clone(),
            warnings: open.warnings.clone(),
        })
    }
}

/// The alerts of every workspace the window has open, shown or not.
#[derive(Default)]
pub(super) struct Notifications(Vec<(DesktopWorkspace, WorkspaceAlerts)>);

impl Notifications {
    /// Takes the latest reports and answers the posted alerts that are over.
    /// A workspace in `listed` keeps its alerts while it reports nothing: it
    /// is between two connections, or stopped.
    pub fn observe(
        &mut self,
        feeds: &[Feed],
        listed: &[DesktopWorkspace],
        now: Duration,
    ) -> Vec<String> {
        let mut retired = Vec::new();
        self.0.retain_mut(|(workspace, alerts)| {
            let open =
                listed.contains(workspace) || feeds.iter().any(|feed| feed.folder == *workspace);
            if !open {
                retired.extend(alerts.observe(None, now));
            }
            open
        });
        for feed in feeds {
            let index = self
                .0
                .iter()
                .position(|(workspace, _)| *workspace == feed.folder)
                .unwrap_or_else(|| {
                    self.0.push((feed.folder.clone(), Default::default()));
                    self.0.len() - 1
                });
            retired.extend(self.0[index].1.observe(Some(feed), now));
        }
        retired
    }

    pub fn deadline(&self) -> Option<Duration> {
        self.0
            .iter()
            .filter_map(|(_, alerts)| alerts.deadline())
            .min()
    }

    /// Posts what is due as system alerts (Electron `createNotificationDisplay`).
    pub fn deliver_due(
        &mut self,
        now: Duration,
        settings: NotificationSettings,
        focused: bool,
        mut post: impl FnMut(SystemNotification),
    ) {
        for (_, alerts) in &mut self.0 {
            alerts.deliver_due(now, settings, focused, &mut post);
        }
    }

    /// Where a click on the posted alert `tag` leads: its workspace, and its
    /// panel if it has one.
    pub fn posted_alert(&self, tag: &str) -> Option<(DesktopWorkspace, Option<PanelId>)> {
        self.0
            .iter()
            .find_map(|(workspace, alerts)| Some((workspace.clone(), alerts.posted_alert(tag)?)))
    }
}

#[derive(Default)]
struct WorkspaceAlerts {
    epoch: Option<EpochId>,
    activity: Option<AgentNotificationActivity>,
    gate: NotificationGate<()>,
    warnings_gate: NotificationGate<()>,
    observed_warnings: Vec<WorkspaceWarning>,
    reset: Vec<ResetFile>,
    posted: Vec<(String, AlertTarget)>,
}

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

pub(super) struct Alert {
    target: AlertTarget,
    pub title: String,
    pub body: String,
}

impl Alert {
    /// The terminal a click on the alert shows.
    #[cfg(test)]
    pub fn source_panel(&self) -> Option<&cate_model::PanelId> {
        match &self.target {
            AlertTarget::Agent { terminal, .. } => Some(&terminal.session.panel),
            AlertTarget::Warning(_) => None,
        }
    }
}

fn warning_key(warning: WorkspaceWarning) -> &'static str {
    match warning {
        WorkspaceWarning::DocumentQuarantined => "document-quarantined",
        WorkspaceWarning::DocumentOfOtherFormat { .. } => "document-format",
        WorkspaceWarning::DocumentPersistenceBlocked { .. } => "document-persistence",
        WorkspaceWarning::SettingsQuarantined => "settings-quarantined",
        WorkspaceWarning::DraftsQuarantined => "drafts-quarantined",
        WorkspaceWarning::AgentNotMoved { .. } => "agent-not-moved",
    }
}

fn warning_alert(warning: WorkspaceWarning, reset: Option<&ResetFile>) -> Alert {
    if let Some(ResetFile { kept, .. }) = reset
        && warning == WorkspaceWarning::DraftsQuarantined
    {
        return Alert {
            target: AlertTarget::Warning(warning),
            title: "Unsaved changes could not be read".into(),
            body: format!(
                "The workspace opened without its unsaved files. They were kept as {kept}."
            ),
        };
    }
    if let Some(ResetFile { file, kept, .. }) = reset {
        return Alert {
            target: AlertTarget::Warning(warning),
            title: "A Cate file could not be read".into(),
            body: format!(
                "{file} was reset to its defaults. The unreadable file was kept as {kept}."
            ),
        };
    }
    let kept;
    let (title, body) = match warning {
        WorkspaceWarning::DocumentQuarantined => (
            "Workspace document quarantined",
            "Cate preserved the unreadable workspace document for recovery.",
        ),
        WorkspaceWarning::DocumentOfOtherFormat { format } => {
            kept = format!(
                "Another version of Cate wrote its panels. They were kept as document.json.format-{format}. Your project files are not touched."
            );
            ("The workspace starts empty", kept.as_str())
        }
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
        WorkspaceWarning::DraftsQuarantined => (
            "Unsaved changes could not be read",
            "The workspace opened without its unsaved files. Your saved files are not touched.",
        ),
        WorkspaceWarning::AgentNotMoved { provider } => {
            kept = format!(
                "{} could not move to the other worktree",
                provider.definition().display_name
            );
            (kept.as_str(), "Its session is kept.")
        }
    };
    Alert {
        target: AlertTarget::Warning(warning),
        title: title.into(),
        body: body.into(),
    }
}

impl WorkspaceAlerts {
    fn observe(&mut self, feed: Option<&Feed>, now: Duration) -> Vec<String> {
        let mut retired = Vec::new();
        if self.epoch.as_ref() != feed.map(|feed| &feed.epoch) {
            self.gate.clear_workspace(&());
            self.warnings_gate.clear_workspace(&());
            self.observed_warnings.clear();
            self.reset.clear();
            retired.extend(self.posted.drain(..).map(|(tag, _)| tag));
            self.epoch = feed.map(|feed| feed.epoch.clone());
            self.activity = None;
        }
        if let Some(feed) = feed
            && let Some(observation) = feed.observation.as_deref()
        {
            let activity = self
                .activity
                .get_or_insert_with(|| AgentNotificationActivity::new(feed.epoch.clone()));
            activity.observe(
                &observation.activity,
                &observation.sessions,
                &mut self.gate,
                &(),
                now,
            );
        }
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
            self.reset.clone_from(&snapshot.reset);
        }
        retired
    }

    fn deadline(&self) -> Option<Duration> {
        self.gate
            .next_deadline()
            .into_iter()
            .chain(self.warnings_gate.next_deadline())
            .min()
    }

    fn take_due(
        &mut self,
        now: Duration,
        settings: NotificationSettings,
        focused: bool,
    ) -> Vec<Alert> {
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
                        let reset = self.reset.iter().find(|reset| reset.warning == warning);
                        return Some(warning_alert(warning, reset));
                    }
                };
                let terminal = self
                    .activity
                    .as_ref()?
                    .notification_terminal(&panel, status)?;
                Some(Alert {
                    target: AlertTarget::Agent { terminal, status },
                    title,
                    body,
                })
            })
            .collect()
    }

    fn deliver_due(
        &mut self,
        now: Duration,
        settings: NotificationSettings,
        focused: bool,
        mut post: impl FnMut(SystemNotification),
    ) {
        for alert in self.take_due(now, settings, focused) {
            if let Some(tag) = self.record_system_alert(&alert) {
                post(SystemNotification {
                    tag: tag.into(),
                    title: alert.title.into(),
                    body: alert.body.into(),
                    actions: Vec::new(),
                });
            }
        }
    }

    /// Whether this view posted the system alert `tag`, and the terminal a
    /// click on it shows (legacy `runNotificationAction`).
    fn posted_alert(&self, tag: &str) -> Option<Option<PanelId>> {
        let (_, target) = self.posted.iter().find(|(posted, _)| posted == tag)?;
        Some(match target {
            AlertTarget::Agent { terminal, .. } => Some(terminal.session.panel.clone()),
            AlertTarget::Warning(_) => None,
        })
    }

    fn record_system_alert(&mut self, alert: &Alert) -> Option<String> {
        let epoch = self.epoch.as_ref()?.as_str();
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::AgentProvider;
    use cate_protocol::{
        agent_rpc::{ActivityCursor, ActivityEntry, ActivitySnapshot, AgentTurnCompletion},
        terminal_rpc::{SessionCatalog, SessionId, SessionInfo, SessionState},
    };

    fn feed() -> Feed {
        Feed {
            folder: DesktopWorkspace::Local("/notification-fixture".into()),
            epoch: EpochId::new("epoch").unwrap(),
            observation: None,
            warnings: None,
        }
    }

    fn observation(feed: &mut Feed, revision: u64, status: AgentStatus) {
        let epoch = feed.epoch.clone();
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
                    context_pending: false,
                    context_sent_at: None,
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
            context_pending: false,
            context_sent_at: None,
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
        let mut notifications = WorkspaceAlerts::default();
        observation(&mut attached, 1, AgentStatus::Running);
        notifications.observe(Some(&attached), Duration::ZERO);
        observation(&mut attached, 2, AgentStatus::AwaitingApproval);
        notifications.observe(Some(&attached), Duration::ZERO);

        let mut posted = Vec::new();
        notifications.deliver_due(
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
    }

    #[test]
    fn retained_workspace_warnings_deliver_once_and_retire_with_the_feed() {
        use cate_protocol::notification_rpc::NotificationCursor;

        let mut attached = feed();
        attached.warnings = Some(Arc::new(NotificationSnapshot {
            cursor: NotificationCursor {
                epoch: attached.epoch.clone(),
                revision: 2,
            },
            warnings: vec![
                WorkspaceWarning::DocumentQuarantined,
                WorkspaceWarning::DocumentOfOtherFormat { format: 1 },
                WorkspaceWarning::DocumentPersistenceBlocked {
                    problem: PersistenceProblem::ExternalEdit,
                },
            ],
            reset: vec![ResetFile {
                warning: WorkspaceWarning::DocumentQuarantined,
                file: "/data/document.json".into(),
                kept: "/data/document.json.quarantine".into(),
            }],
        }));
        let mut view = WorkspaceAlerts::default();
        assert!(view.observe(Some(&attached), Duration::ZERO).is_empty());
        view.observe(Some(&attached), Duration::from_millis(250));
        let now = Duration::from_millis(300);
        let due = view.take_due(now, NotificationSettings::default(), false);
        assert_eq!(due.len(), 3);
        assert_eq!(due[0].title, "A Cate file could not be read");
        assert_eq!(
            due[0].body,
            "/data/document.json was reset to its defaults. The unreadable file was kept as /data/document.json.quarantine."
        );
        assert_eq!(due[1].title, "The workspace starts empty");
        assert_eq!(
            due[1].body,
            "Another version of Cate wrote its panels. They were kept as document.json.format-1. Your project files are not touched."
        );
        let tags: Vec<_> = due
            .iter()
            .map(|alert| view.record_system_alert(alert).unwrap())
            .collect();
        assert_eq!(
            tags,
            [
                "cate-warning-epoch:document-quarantined",
                "cate-warning-epoch:document-format",
                "cate-warning-epoch:document-persistence",
            ]
        );
        assert!(view.observe(Some(&attached), now).is_empty());
        assert!(view.deadline().is_none());
        assert_eq!(view.observe(None, now), tags);
    }

    #[test]
    fn an_alert_posts_while_the_app_is_focused_when_the_setting_allows_it() {
        let mut attached = feed();
        let mut view = WorkspaceAlerts::default();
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
        let panel = &attached.observation.as_ref().unwrap().sessions.sessions[0]
            .id
            .panel;
        let mut posted = Vec::new();
        view.deliver_due(now, settings, true, |alert| posted.push(alert));
        let [alert] = posted.as_slice() else {
            panic!("an idle transition posts one alert");
        };
        assert_eq!(alert.title.as_str(), "Codex needs input");
        assert_eq!(alert.body.as_str(), "Codex is waiting for your response.");
        assert_eq!(view.posted_alert(&alert.tag), Some(Some(panel.clone())));
        view.observe(Some(&attached), now);
        assert!(view.take_due(now, settings, true).is_empty());
    }

    #[test]
    fn notification_view_retires_only_posted_alerts_whose_live_target_ends() {
        let mut attached = feed();
        let mut view = WorkspaceAlerts::default();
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
        let mut view = WorkspaceAlerts::default();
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

        let mut restarted = attached.clone();
        restarted.epoch = EpochId::new("restarted").unwrap();
        assert_eq!(
            view.observe(Some(&restarted), Duration::from_secs(6)),
            [tag]
        );
        assert_eq!(view.deadline(), None);
    }

    #[test]
    fn notification_view_delivers_completion_and_clears_it_when_the_conversation_resets() {
        let mut attached = feed();
        let mut view = WorkspaceAlerts::default();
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
        let due = view.take_due(
            Duration::from_secs(2),
            NotificationSettings::default(),
            false,
        );
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].title, "Codex needs input");
        assert!(
            matches!(&due[0].target, AlertTarget::Agent { terminal, .. } if terminal.terminal == 17)
        );
        let tag = view.record_system_alert(&due[0]).unwrap();
        observation(&mut attached, 3, AgentStatus::Idle);
        assert_eq!(view.observe(Some(&attached), Duration::from_secs(2)), [tag]);
    }

    #[test]
    fn a_workspace_keeps_its_alerts_while_it_moves_between_connections() {
        let mut attached = feed();
        let workspace = attached.folder.clone();
        let listed = [workspace.clone()];
        let mut open = Notifications::default();
        observation(&mut attached, 1, AgentStatus::Running);
        open.observe(&[attached.clone()], &listed, Duration::ZERO);
        // Not shown any more: the agent stops to ask while nothing reports it.
        open.observe(&[], &listed, Duration::ZERO);
        observation(&mut attached, 2, AgentStatus::AwaitingApproval);
        let kept = OpenWorkspace {
            workspace: workspace.clone(),
            connection: cate_desktop::OpenConnection::Connected,
            document: None,
            activity: attached.observation.clone(),
            warnings: None,
            terminals: None,
            problem: None,
            sharing: Default::default(),
        };
        open.observe(&[Feed::kept(&kept).unwrap()], &listed, Duration::ZERO);
        let mut tags = Vec::new();
        open.deliver_due(
            open.deadline().unwrap(),
            NotificationSettings::default(),
            false,
            |alert| tags.push(alert.tag.to_string()),
        );
        assert_eq!(tags, ["cate-agent-epoch:agent"]);
        assert_eq!(
            open.posted_alert(&tags[0]),
            Some((workspace, Some(PanelId::new("agent").unwrap())))
        );
        assert_eq!(open.observe(&[], &[], Duration::ZERO), tags);
        assert_eq!(open.posted_alert(&tags[0]), None);
    }

    #[test]
    fn a_new_runtime_starts_quiet() {
        let mut attached = feed();
        let mut view = WorkspaceAlerts::default();
        observation(&mut attached, 1, AgentStatus::Running);
        view.observe(Some(&attached), Duration::ZERO);
        observation(&mut attached, 2, AgentStatus::AwaitingApproval);
        view.observe(Some(&attached), Duration::ZERO);
        assert_eq!(view.deadline(), Some(Duration::from_millis(1_800)));

        attached.epoch = EpochId::new("restarted").unwrap();
        observation(&mut attached, 1, AgentStatus::AwaitingApproval);
        view.observe(Some(&attached), Duration::from_millis(200));
        assert_eq!(view.deadline(), None);
    }
}

#[cfg(test)]
#[path = "phase2_desktop_app_notifications.rs"]
mod phase2_desktop_app;
