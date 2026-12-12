//! The agents that still ran when their panel was closed, so that Undo can
//! continue their sessions (Electron keeps the resume stamp of a removed
//! panel). Kept in memory for a day, as Electron keeps the rest of a removed
//! panel. An agent that had ended before the close is not kept.

use super::{CallerScope, Processes, TrustedProcess, conversation, profile_spec, resume, resumes};
use crate::workspace::trust::{TrustError, TrustHandle};
use cate_model::{AgentProvider, PanelId};
use cate_protocol::terminal_screen::Cursor;
use std::{
    collections::BTreeMap,
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

pub(crate) const KEPT: Duration = Duration::from_secs(24 * 60 * 60);
const MAX_KEPT: usize = super::MAX_MANAGED_TERMINALS;

struct ClosedAgent {
    provider: AgentProvider,
    stamp: resume::Stamp,
    closed: Instant,
}

#[derive(Default)]
pub(super) struct ClosedAgents(BTreeMap<PanelId, ClosedAgent>);

impl ClosedAgents {
    pub(super) fn keep(&mut self, provider: AgentProvider, stamp: resume::Stamp) {
        self.0.retain(|_, agent| agent.closed.elapsed() < KEPT);
        if self.0.len() >= MAX_KEPT
            && let Some(oldest) = self
                .0
                .iter()
                .min_by_key(|(_, agent)| agent.closed)
                .map(|(panel, _)| panel.clone())
        {
            self.0.remove(&oldest);
        }
        let closed = Instant::now();
        self.0.insert(
            stamp.panel().clone(),
            ClosedAgent {
                provider,
                stamp,
                closed,
            },
        );
    }

    /// The agent of `panel` was closed without evidence of its own: one that
    /// was resumed and did nothing since still has the session it resumed.
    fn closed_again(&mut self, panel: &PanelId, transcript: Option<&conversation::Transcript>) {
        let Some(agent) = self.0.get_mut(panel) else {
            return;
        };
        if transcript.is_some_and(|now| now.left_session(&agent.stamp.transcript)) {
            self.0.remove(panel);
        } else {
            agent.closed = Instant::now();
        }
    }

    /// Its agent ended by itself, or something else starts in the panel.
    pub(super) fn forget(&mut self, panel: &PanelId) {
        self.0.remove(panel);
    }
}

impl Processes {
    /// Keeps each agent whose panel went while it ran, before it is stopped.
    pub(super) fn keep_closed_agents(&mut self) {
        for entry in self.entries.values_mut() {
            if entry.leased.load(Ordering::Acquire)
                || entry.child.is_none()
                || std::mem::replace(&mut entry.kept, true)
            {
                continue;
            }
            if let Some((provider, stamp)) = entry.resume_stamp() {
                self.closed_agents.keep(provider, stamp);
            } else if let Some(agent) = &entry.agent {
                let transcript = agent.transcript.as_ref();
                self.closed_agents
                    .closed_again(&agent.session.panel, transcript);
            }
        }
    }
}

/// What became of the agent of a panel that Undo brought back.
pub(crate) enum ReturnedAgent {
    /// The old process has not ended yet.
    Ending,
    /// There is no session to continue here.
    Gone,
    /// A finished terminal that resumes the session from this screen.
    Ready(TrustedProcess, Cursor),
}

impl TrustHandle {
    /// Brings back the agent that ran in the caller's panel when it was closed.
    pub(crate) async fn return_closed_agent(
        &self,
        profiles: BTreeMap<AgentProvider, crate::AgentLaunchProfile>,
        caller: CallerScope,
        worktree: Option<crate::WorktreeBindingReservation>,
    ) -> Result<ReturnedAgent, TrustError> {
        self.process_work(move |inner, state| {
            if !inner.verify(state).is_ok_and(|current| current.trusted)
                || inner.verify_process_root(state).is_err()
                || !caller.open.load(Ordering::Acquire)
            {
                return ReturnedAgent::Gone;
            }
            state.processes.keep_closed_agents();
            let panel = &caller.session.panel;
            if state.processes.entries.values().any(|entry| {
                entry.child.is_some()
                    && !entry.leased.load(Ordering::Acquire)
                    && entry
                        .agent
                        .as_ref()
                        .is_some_and(|agent| &agent.session.panel == panel)
            }) {
                return ReturnedAgent::Ending;
            }
            let Some(kept) = state.processes.closed_agents.0.remove(panel) else {
                return ReturnedAgent::Gone;
            };
            let profile = profiles.get(&kept.provider).cloned();
            let (Some(profile), true, true) = (
                profile,
                kept.closed.elapsed() < KEPT,
                resumes(state, kept.provider),
            ) else {
                return ReturnedAgent::Gone;
            };
            let recovered = inner.recover_agent(
                state,
                (kept.provider, &profile_spec(profile)),
                &kept.stamp,
                caller,
                worktree.as_ref(),
                |current| current.same_place(&kept.stamp.binding),
            );
            let returned = recovered.and_then(|(session, process)| {
                let epoch = inner._endpoint.epoch().clone();
                let entry = &state.processes.entries[&process.id()];
                let cursor = entry
                    .screen
                    .as_ref()?
                    .info(epoch, process.id().number())
                    .cursor;
                // Until it runs again, another close keeps the session.
                state.processes.closed_agents.0.insert(session.panel, kept);
                Some(ReturnedAgent::Ready(process, cursor))
            });
            inner.process_activity_changed(state);
            returned.unwrap_or(ReturnedAgent::Gone)
        })
        .await
    }
}
