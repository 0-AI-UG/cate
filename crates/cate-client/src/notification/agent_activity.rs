use super::{NotificationEvent, NotificationGate};
use cate_model::{AgentStatus, EpochId, PanelId};
use cate_protocol::{
    agent_rpc::{ActivityEntry, ActivitySnapshot},
    external_api::TerminalResource,
    terminal_rpc::{SessionCatalog, SessionInfo, SessionState},
};
use std::time::Duration;

/// Project notifications from an admitted workspace's live activity.
/// Create a new projection when the workspace connection is replaced.
pub struct AgentNotificationActivity {
    epoch: EpochId,
    revision: Option<u64>,
    observed: Vec<Observation>,
}

#[derive(PartialEq, Eq)]
struct Observation {
    entry: ActivityEntry,
    completion: Option<u64>,
}

impl Observation {
    fn same_terminal(&self, other: &Self) -> bool {
        self.entry.session == other.entry.session
            && self.entry.terminal == other.entry.terminal
            && self.entry.provider == other.entry.provider
    }
}

impl AgentNotificationActivity {
    pub fn is_waiting(&self, panel: &PanelId) -> bool {
        self.notification_terminal(panel, AgentStatus::AwaitingApproval)
            .is_some()
    }

    pub fn notification_terminal(
        &self,
        panel: &PanelId,
        status: AgentStatus,
    ) -> Option<TerminalResource> {
        self.observed
            .iter()
            .find(|current| {
                &current.entry.session.panel == panel
                    && current.entry.status == status
                    && (status == AgentStatus::AwaitingApproval || current.completion.is_some())
            })
            .map(|current| TerminalResource {
                session: current.entry.session.clone(),
                terminal: current.entry.terminal,
            })
    }

    pub fn new(epoch: EpochId) -> Self {
        Self {
            epoch,
            revision: None,
            observed: Vec::new(),
        }
    }

    /// Cancel notifications whose exact terminal incarnation has gone away, even
    /// when an activity poll has not yet returned the matching update.
    pub fn reconcile_sessions<W: Eq>(
        &mut self,
        sessions: &SessionCatalog,
        gate: &mut NotificationGate<W>,
        workspace: &W,
    ) {
        if sessions.epoch != self.epoch || !sessions.valid() {
            return;
        }
        self.observed.retain(|observed| {
            let entry = &observed.entry;
            let current = sessions
                .sessions
                .iter()
                .any(|session| live_terminal(session, entry));
            if !current {
                gate.cancel_panel(workspace, &entry.session.panel);
            }
            current
        });
    }

    /// Returns what it scheduled, for a shell that also shows it in place.
    pub fn observe<W: Clone + Eq>(
        &mut self,
        activity: &ActivitySnapshot,
        sessions: &SessionCatalog,
        gate: &mut NotificationGate<W>,
        workspace: &W,
        now: Duration,
    ) -> Vec<NotificationEvent> {
        let mut news = Vec::new();
        if sessions.epoch != self.epoch || !sessions.valid() {
            return news;
        }
        self.reconcile_sessions(sessions, gate, workspace);
        if activity.cursor.epoch != self.epoch
            || !activity.valid()
            || self
                .revision
                .is_some_and(|revision| activity.cursor.revision <= revision)
        {
            return news;
        }

        let observed: Vec<_> = sessions
            .sessions
            .iter()
            .filter_map(|session| {
                let entry = activity
                    .entries
                    .iter()
                    .find(|entry| live_terminal(session, entry))?;
                let completion = activity
                    .turn_completions
                    .iter()
                    .find(|completion| {
                        completion.terminal.terminal == entry.terminal
                            && completion.terminal.session == entry.session
                    })
                    .map(|completion| completion.sequence);
                Some(Observation {
                    entry: entry.clone(),
                    completion,
                })
            })
            .collect();
        for previous in &self.observed {
            if !observed.contains(previous) {
                gate.cancel_panel(workspace, &previous.entry.session.panel);
            }
        }
        // The first snapshot is a baseline. Only workspace warnings have
        // retained delivery, so reconnecting to an existing wait is quiet.
        if self.revision.is_some() {
            for current in &observed {
                let previous = self
                    .observed
                    .iter()
                    .find(|previous| previous.same_terminal(current));
                let entry = &current.entry;
                let name = entry.provider.definition().display_name;
                let event = match entry.status {
                    AgentStatus::AwaitingApproval
                        if previous
                            .is_none_or(|previous| previous.entry.status != entry.status) =>
                    {
                        // What the agent asks to do, when its CLI said;
                        // legacy `permissionBody` fallback otherwise.
                        let asked = activity.permissions.iter().find(|permission| {
                            permission.terminal.terminal == entry.terminal
                                && permission.terminal.session == entry.session
                        });
                        Some(NotificationEvent::AgentNeedsPermission {
                            panel: entry.session.panel.clone(),
                            title: format!("{name} needs permission"),
                            body: asked.map_or_else(
                                || "Waiting for your approval.".to_owned(),
                                |permission| permission.detail.clone(),
                            ),
                        })
                    }
                    // A turn that ends while its approval waits was denied:
                    // the permission alert already asked for the user
                    // (legacy transition gate).
                    AgentStatus::Idle
                        if current.completion.is_some()
                            && current.completion
                                > previous.and_then(|previous| previous.completion)
                            && previous.is_none_or(|previous| {
                                previous.entry.status != AgentStatus::AwaitingApproval
                            }) =>
                    {
                        Some(NotificationEvent::AgentNeedsInput {
                            panel: entry.session.panel.clone(),
                            title: format!("{name} needs input"),
                            body: format!("{name} is waiting for your response."),
                        })
                    }
                    _ => None,
                };
                if let Some(event) = event {
                    news.push(event.clone());
                    gate.schedule(workspace.clone(), event, now);
                }
            }
        }
        self.revision = Some(activity.cursor.revision);
        self.observed = observed;
        news
    }
}

fn live_terminal(session: &SessionInfo, entry: &ActivityEntry) -> bool {
    session.id == entry.session
        && session.terminal == Some(entry.terminal)
        && session.state == SessionState::Running
}

#[cfg(test)]
mod tests;
