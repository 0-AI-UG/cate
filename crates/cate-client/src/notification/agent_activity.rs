use super::{NotificationEvent, NotificationGate};
use cate_model::{AgentStatus, EpochId, PanelId};
use cate_protocol::{
    agent_notices::{AgentNotice, AgentNoticeKind, AgentNotices},
    agent_rpc::ActivitySnapshot,
    external_api::TerminalResource,
    terminal_rpc::SessionCatalog,
};
use std::time::Duration;

/// Project notifications from an admitted workspace's live activity.
/// Create a new projection when the workspace connection is replaced.
pub struct AgentNotificationActivity(AgentNotices);

impl AgentNotificationActivity {
    pub fn is_waiting(&self, panel: &PanelId) -> bool {
        self.notification_terminal(panel, AgentStatus::AwaitingApproval)
            .is_some()
    }

    /// What the panel's agent did when last observed.
    pub fn status(&self, panel: &PanelId) -> Option<AgentStatus> {
        self.0.status(panel)
    }

    pub fn notification_terminal(
        &self,
        panel: &PanelId,
        status: AgentStatus,
    ) -> Option<TerminalResource> {
        self.0.notification_terminal(panel, status)
    }

    pub fn new(epoch: EpochId) -> Self {
        Self(AgentNotices::new(epoch))
    }

    /// Cancel notifications whose exact terminal incarnation has gone away, even
    /// when an activity poll has not yet returned the matching update.
    pub fn reconcile_sessions<W: Eq>(
        &mut self,
        sessions: &SessionCatalog,
        gate: &mut NotificationGate<W>,
        workspace: &W,
    ) {
        for panel in self.0.reconcile_sessions(sessions) {
            gate.cancel_panel(workspace, &panel);
        }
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
        let news = self.0.observe(activity, sessions);
        for panel in &news.cancelled {
            gate.cancel_panel(workspace, panel);
        }
        news.notices
            .into_iter()
            .map(|notice| {
                let event = event(notice);
                gate.schedule(workspace.clone(), event.clone(), now);
                event
            })
            .collect()
    }
}

fn event(notice: AgentNotice) -> NotificationEvent {
    let AgentNotice {
        kind,
        panel,
        title,
        body,
        ask_id,
    } = notice;
    match kind {
        AgentNoticeKind::NeedsInput => NotificationEvent::AgentNeedsInput { panel, title, body },
        AgentNoticeKind::NeedsPermission => {
            NotificationEvent::AgentNeedsPermission { panel, title, body }
        }
        AgentNoticeKind::Question => NotificationEvent::AgentQuestion {
            panel,
            title,
            body,
            ask_id,
        },
    }
}

#[cfg(test)]
mod tests;
