use cate_model::PanelId;
use cate_protocol::notification_rpc::WorkspaceWarning;
use std::{mem::discriminant, time::Duration};

const DEBOUNCE: Duration = Duration::from_millis(300);
/// How long an agent must wait on the person before its thread and its
/// notification show (Electron `AGENT_WAIT_SETTLE_MS`).
pub const AGENT_WAIT_SETTLE: Duration = Duration::from_millis(1_500);
/// In Electron the runtime lets the wait settle and the client then debounces.
const AGENT_DELAY: Duration = AGENT_WAIT_SETTLE.saturating_add(DEBOUNCE);

mod agent_activity;
pub use agent_activity::AgentNotificationActivity;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotificationEvent {
    AgentNeedsInput {
        panel: PanelId,
        title: String,
        body: String,
    },
    AgentNeedsPermission {
        panel: PanelId,
        title: String,
        body: String,
    },
    WorkspaceWarning(WorkspaceWarning),
}

impl NotificationEvent {
    fn panel(&self) -> Option<&PanelId> {
        match self {
            Self::AgentNeedsInput { panel, .. } | Self::AgentNeedsPermission { panel, .. } => {
                Some(panel)
            }
            Self::WorkspaceWarning(_) => None,
        }
    }

    fn replaces(&self, previous: &Self) -> bool {
        match (self, previous) {
            (Self::WorkspaceWarning(current), Self::WorkspaceWarning(previous)) => {
                discriminant(current) == discriminant(previous)
            }
            _ => self
                .panel()
                .is_some_and(|panel| previous.panel() == Some(panel)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotificationSettings {
    pub enabled: bool,
    pub only_when_unfocused: bool,
}

impl Default for NotificationSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            only_when_unfocused: true,
        }
    }
}

struct Pending<W> {
    workspace: W,
    event: NotificationEvent,
    deadline: Duration,
}

/// Client-owned debounce and delivery policy. The shell supplies workspace
/// identities, time from a single monotonic origin, and current display state.
pub struct NotificationGate<W> {
    pending: Vec<Pending<W>>,
    disposed: bool,
}

impl<W> Default for NotificationGate<W> {
    fn default() -> Self {
        Self {
            pending: Vec::new(),
            disposed: false,
        }
    }
}

impl<W: Eq> NotificationGate<W> {
    /// Replace the workspace's pending event for this panel or warning kind.
    pub fn schedule(&mut self, workspace: W, event: NotificationEvent, now: Duration) {
        if self.disposed {
            return;
        }
        self.pending
            .retain(|entry| entry.workspace != workspace || !event.replaces(&entry.event));
        let delay = if event.panel().is_some() {
            AGENT_DELAY
        } else {
            DEBOUNCE
        };
        self.pending.push(Pending {
            workspace,
            event,
            deadline: now.saturating_add(delay),
        });
    }

    /// Cancel a pending request when this agent resumes or its panel closes.
    pub fn cancel_panel(&mut self, workspace: &W, panel: &PanelId) {
        self.pending
            .retain(|entry| &entry.workspace != workspace || entry.event.panel() != Some(panel));
    }

    pub fn clear_workspace(&mut self, workspace: &W) {
        self.pending.retain(|entry| &entry.workspace != workspace);
    }

    pub fn next_deadline(&self) -> Option<Duration> {
        self.pending.iter().map(|entry| entry.deadline).min()
    }

    /// Consume elapsed events once, using settings and focus at delivery time.
    pub fn take_due(
        &mut self,
        now: Duration,
        settings: NotificationSettings,
        focused: bool,
    ) -> Vec<(W, NotificationEvent)> {
        let allowed = settings.enabled && !(settings.only_when_unfocused && focused);
        self.pending
            .extract_if(.., |entry| entry.deadline <= now)
            .filter(|_| allowed)
            .map(|entry| (entry.workspace, entry.event))
            .collect()
    }

    /// Discard all pending events and close this gate to late callbacks.
    pub fn dispose(&mut self) {
        self.pending.clear();
        self.disposed = true;
    }
}

#[cfg(test)]
mod tests;
