//! When an agent wants the person, told from a workspace's live activity: the
//! clients show it and the runtime pushes it, so both ask here.

use crate::{
    agent_rpc::{ActivityEntry, ActivitySnapshot, AgentPermission},
    external_api::TerminalResource,
    terminal_rpc::{SessionCatalog, SessionInfo, SessionState},
};
use cate_model::{AgentStatus, EpochId, PanelId};
use std::time::Duration;

/// How long an agent must wait on the person before its thread, notification
/// and push show (Electron `AGENT_WAIT_SETTLE_MS`).
pub const AGENT_WAIT_SETTLE: Duration = Duration::from_millis(1_500);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentNoticeKind {
    NeedsInput,
    NeedsPermission,
    Question,
}

impl AgentNoticeKind {
    /// The event kind a notification and a push name.
    pub const fn event(self) -> &'static str {
        match self {
            Self::NeedsInput => "agent.needsInput",
            Self::NeedsPermission => "agent.needsPermission",
            Self::Question => "agent.question",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentNotice {
    pub kind: AgentNoticeKind,
    pub panel: PanelId,
    pub title: String,
    pub body: String,
    /// On a question a typed reply answers: its id.
    pub ask_id: Option<String>,
}

/// What a change of activity means.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct AgentNews {
    /// Panels whose waiting notice no longer holds.
    pub cancelled: Vec<PanelId>,
    pub notices: Vec<AgentNotice>,
}

/// Create a new one when the workspace connection is replaced.
pub struct AgentNotices {
    epoch: EpochId,
    revision: Option<u64>,
    observed: Vec<Observation>,
}

struct Observation {
    entry: ActivityEntry,
    completion: Option<u64>,
    /// What it asks while it works on, or offers at its prompt.
    standing: Option<AgentPermission>,
}

impl Observation {
    fn same_terminal(&self, other: &Self) -> bool {
        self.entry.session == other.entry.session
            && self.entry.terminal == other.entry.terminal
            && self.entry.provider == other.entry.provider
    }

    /// What was told of it still holds: other work beside it changes nothing.
    fn still(&self, other: &Self) -> bool {
        self.same_terminal(other)
            && match other.standing {
                // It stands while the agent goes on.
                Some(_) => self.standing == other.standing,
                None => {
                    self.entry.status == other.entry.status && self.completion == other.completion
                }
            }
    }
}

impl AgentNotices {
    pub fn new(epoch: EpochId) -> Self {
        Self {
            epoch,
            revision: None,
            observed: Vec::new(),
        }
    }

    /// What the panel's agent did when last observed.
    pub fn status(&self, panel: &PanelId) -> Option<AgentStatus> {
        self.observed
            .iter()
            .find(|current| &current.entry.session.panel == panel)
            .map(|current| current.entry.status)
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
                    && (status == AgentStatus::AwaitingApproval
                        || current.completion.is_some()
                        || current.standing.is_some())
            })
            .map(|current| TerminalResource {
                session: current.entry.session.clone(),
                terminal: current.entry.terminal,
            })
    }

    /// The panels whose exact terminal incarnation has gone away, even when an
    /// activity poll has not yet returned the matching update.
    pub fn reconcile_sessions(&mut self, sessions: &SessionCatalog) -> Vec<PanelId> {
        let mut gone = Vec::new();
        if sessions.epoch != self.epoch || !sessions.valid() {
            return gone;
        }
        self.observed.retain(|observed| {
            let entry = &observed.entry;
            let current = sessions
                .sessions
                .iter()
                .any(|session| live_terminal(session, entry));
            if !current {
                gone.push(entry.session.panel.clone());
            }
            current
        });
        gone
    }

    pub fn observe(&mut self, activity: &ActivitySnapshot, sessions: &SessionCatalog) -> AgentNews {
        let mut news = AgentNews::default();
        if sessions.epoch != self.epoch || !sessions.valid() {
            return news;
        }
        news.cancelled = self.reconcile_sessions(sessions);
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
                let standing = activity
                    .permissions
                    .iter()
                    .find(|asked| {
                        asked.standing
                            && asked.terminal.terminal == entry.terminal
                            && asked.terminal.session == entry.session
                    })
                    .cloned();
                Some(Observation {
                    entry: entry.clone(),
                    completion,
                    standing,
                })
            })
            .collect();
        for previous in &self.observed {
            if !observed.iter().any(|current| current.still(previous)) {
                news.cancelled.push(previous.entry.session.panel.clone());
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
                let notice = |kind, title: &str, body, ask_id| {
                    Some(AgentNotice {
                        kind,
                        panel: entry.session.panel.clone(),
                        title: format!("{name} {title}"),
                        body,
                        ask_id,
                    })
                };
                let told = |asked: &AgentPermission| {
                    let (kind, title) = match asked.question {
                        true => (AgentNoticeKind::Question, "has a question"),
                        false => (AgentNoticeKind::NeedsPermission, "needs permission"),
                    };
                    notice(kind, title, asked.detail.clone(), asked.ask_id.clone())
                };
                let notice = match entry.status {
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
                        match asked {
                            Some(asked) => told(asked),
                            None => notice(
                                AgentNoticeKind::NeedsPermission,
                                "needs permission",
                                "Waiting for your approval.".into(),
                                None,
                            ),
                        }
                    }
                    // The runtime names a completion only once nothing the
                    // agent started still runs.
                    AgentStatus::Idle
                        if current.completion.is_some()
                            && current.completion
                                > previous.and_then(|previous| previous.completion) =>
                    {
                        current.standing.as_ref().map_or_else(
                            || {
                                notice(
                                    AgentNoticeKind::NeedsInput,
                                    "needs input",
                                    format!("{name} is waiting for your response."),
                                    None,
                                )
                            },
                            told,
                        )
                    }
                    _ if previous.and_then(|previous| previous.standing.as_ref())
                        != current.standing.as_ref() =>
                    {
                        // What it offers waits for the end of all it started.
                        let asked = current.standing.as_ref();
                        asked.filter(|asked| asked.question).and_then(told)
                    }
                    _ => None,
                };
                news.notices.extend(notice);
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
