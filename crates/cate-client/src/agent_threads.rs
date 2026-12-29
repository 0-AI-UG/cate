//! The threads every shell lists (Electron `services/agents/client/threads.ts`):
//! the agents that wait on the person, because their turn is over or they ask
//! something. Working agents are no threads, and a panel without an agent never
//! is one. Agents whose status does not reach Cate are none either: one warning
//! counts them all.

use crate::{AGENT_WAIT_SETTLE, AgentNotificationSnapshot};
use cate_model::{AgentProvider, AgentStatus, Document, PanelId, agent_title};
use cate_protocol::agent_rpc::{ActivityEntry, AgentHooksIssue};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

/// What a panel's agent means for the person (Electron `agentPhase`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentPhase {
    /// At work, or at its prompt while a command or an agent it started runs
    /// on.
    Running,
    /// It waits at its prompt, its turn over or none started yet, and nothing
    /// it started still runs.
    Attention,
    /// It asks a question or a permission.
    Blocked,
    /// It is there but its hooks cannot report.
    Unknown,
    /// It exited.
    Finished,
}

pub fn agent_phase(entry: &ActivityEntry, hooks: Option<AgentHooksIssue>) -> AgentPhase {
    match entry.shown_status() {
        AgentStatus::Exited => AgentPhase::Finished,
        _ if hooks.is_some() => AgentPhase::Unknown,
        AgentStatus::Running => AgentPhase::Running,
        AgentStatus::AwaitingApproval => AgentPhase::Blocked,
        AgentStatus::Idle | AgentStatus::Unknown => AgentPhase::Attention,
    }
}

/// An agent that waits on the person.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Thread {
    pub panel: PanelId,
    pub title: String,
    pub provider: AgentProvider,
    /// It asks something and stays listed until it is answered.
    pub asks: bool,
}

/// A workspace's threads in panel order, and how many of its agents report
/// no status.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkspaceThreads {
    pub threads: Vec<Thread>,
    pub unreported: usize,
}

/// What a workspace's threads are read from.
pub struct ThreadSources<'a> {
    pub document: &'a Document,
    pub activity: Option<&'a AgentNotificationSnapshot>,
}

/// One workspace's threads as a client watches them. An agent's wait shows
/// only once it lasted [`AGENT_WAIT_SETTLE`], so a wait that a queued prompt
/// ends at once never flickers.
#[derive(Default)]
pub struct ThreadWatch {
    /// When each waiting agent panel may show; `None` before the first
    /// activity of a connection, whose waits are not new.
    waits: Option<BTreeMap<PanelId, Duration>>,
    /// Threads the person dismissed: they stay away until their agent works or
    /// asks something again. Only this client knows them.
    dismissed: BTreeSet<PanelId>,
}

impl ThreadWatch {
    /// The threads at `now`, and when the next held wait is due.
    pub fn read(
        &mut self,
        sources: &ThreadSources<'_>,
        now: Duration,
    ) -> (WorkspaceThreads, Option<Duration>) {
        let held = self.waits.take();
        let mut waits = BTreeMap::new();
        let mut read = WorkspaceThreads::default();
        for (id, panel) in &sources.document.panels {
            let Some((activity, entry)) = sources
                .activity
                .and_then(|activity| Some((activity, panel_agent_entry(activity, id)?)))
            else {
                continue;
            };
            let hooks = activity.activity.hooks_issue(entry);
            if hooks.is_some() {
                read.unreported += 1;
                self.dismissed.remove(id);
                continue;
            }
            match agent_phase(entry, hooks) {
                AgentPhase::Attention => {}
                AgentPhase::Blocked => {
                    self.dismissed.remove(id);
                }
                AgentPhase::Running | AgentPhase::Finished | AgentPhase::Unknown => {
                    self.dismissed.remove(id);
                    continue;
                }
            }
            let due = held.as_ref().map_or(now, |held| {
                held.get(id)
                    .copied()
                    .unwrap_or_else(|| now.saturating_add(AGENT_WAIT_SETTLE))
            });
            waits.insert(id.clone(), due);
            if due <= now && !self.dismissed.contains(id) {
                let title = agent_title(&panel.title, Some(entry.provider));
                read.threads.push(Thread {
                    panel: id.clone(),
                    title: title.to_owned(),
                    provider: entry.provider,
                    asks: entry.status == AgentStatus::AwaitingApproval,
                });
            }
        }
        let next = waits.values().copied().filter(|due| *due > now).min();
        self.waits = sources.activity.is_some().then_some(waits);
        (read, next)
    }

    /// Takes a thread off `read`, unless its agent asks something.
    pub fn dismiss(&mut self, read: &mut WorkspaceThreads, panel: &PanelId) {
        if let Some(index) = read
            .threads
            .iter()
            .position(|thread| thread.panel == *panel && !thread.asks)
        {
            read.threads.remove(index);
            self.dismissed.insert(panel.clone());
        }
    }
}

/// The agent in the current terminal of `panel`.
pub fn panel_agent_entry<'a>(
    activity: &'a AgentNotificationSnapshot,
    panel: &PanelId,
) -> Option<&'a ActivityEntry> {
    activity.activity.entries.iter().find(|entry| {
        &entry.session.panel == panel
            && activity.sessions.sessions.iter().any(|session| {
                session.id == entry.session && session.terminal == Some(entry.terminal)
            })
    })
}
