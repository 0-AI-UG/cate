use cate_model::PanelId;
use cate_protocol::notification_rpc::{SentMessage, WorkspaceWarning};
use std::{mem::discriminant, time::Duration};

const DEBOUNCE: Duration = Duration::from_millis(300);
pub use cate_protocol::agent_notices::AGENT_WAIT_SETTLE;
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
    AgentQuestion {
        panel: PanelId,
        title: String,
        body: String,
        /// Set when a typed reply answers it.
        ask_id: Option<String>,
    },
    WorkspaceWarning(WorkspaceWarning),
    /// Sent with `cate notify`: it stands beside all others and takes no reply.
    MessageSent(SentMessage),
}

impl NotificationEvent {
    /// The panel that wants the person until its agent works again.
    pub fn waiting_panel(&self) -> Option<&PanelId> {
        match self {
            Self::AgentNeedsInput { panel, .. }
            | Self::AgentNeedsPermission { panel, .. }
            | Self::AgentQuestion { panel, .. } => Some(panel),
            Self::WorkspaceWarning(_) | Self::MessageSent(_) => None,
        }
    }

    /// Names what it is about among a workspace's events: a newer event of the
    /// same name replaces the older, on screen and on a device. None for a
    /// warning about no panel.
    pub fn subject(&self) -> Option<String> {
        match self {
            Self::MessageSent(sent) => Some(sent.subject()),
            _ => self.waiting_panel().map(|panel| panel.as_str().to_owned()),
        }
    }

    fn replaces(&self, previous: &Self) -> bool {
        match (self, previous) {
            (Self::WorkspaceWarning(current), Self::WorkspaceWarning(previous)) => {
                discriminant(current) == discriminant(previous)
            }
            _ => self
                .subject()
                .is_some_and(|subject| previous.subject() == Some(subject)),
        }
    }
}

/// Which of a connection's sent messages were read. A new connection starts
/// with a new one.
#[derive(Debug, Default)]
pub struct SentMessages(Option<Vec<String>>);

impl SentMessages {
    /// Those of `kept` that are new. What was sent before the first reading
    /// is not told.
    pub fn news(&mut self, kept: &[SentMessage]) -> Vec<NotificationEvent> {
        let news = self.0.as_ref().map_or_else(Vec::new, |read| {
            kept.iter()
                .filter(|sent| !read.contains(&sent.id))
                .map(|sent| NotificationEvent::MessageSent(sent.clone()))
                .collect()
        });
        self.0 = Some(kept.iter().map(|sent| sent.id.clone()).collect());
        news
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
    /// Replace the workspace's pending event of this subject or warning kind.
    pub fn schedule(&mut self, workspace: W, event: NotificationEvent, now: Duration) {
        if self.disposed {
            return;
        }
        self.pending
            .retain(|entry| entry.workspace != workspace || !event.replaces(&entry.event));
        let delay = if event.waiting_panel().is_some() {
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
        self.pending.retain(|entry| {
            &entry.workspace != workspace || entry.event.waiting_panel() != Some(panel)
        });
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
