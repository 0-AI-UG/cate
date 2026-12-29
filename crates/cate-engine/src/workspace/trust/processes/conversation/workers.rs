//! The agents an agent at its prompt started that still work, from the CLI's
//! own session store: the one source every CLI has. Looked at when its turn
//! ends, and on until none works.

use super::{super::AgentEntry, ReadPlan, TrustHandle, shown_plan, subagents};
use cate_model::{AgentBackgroundKind, AgentBackgroundWork, AgentStatus, AgentSubagent};
use cate_protocol::external_api as api;
use std::{
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

const AGAIN: Duration = Duration::from_secs(1);

#[derive(Default)]
pub(in crate::workspace::trust::processes) struct Workers {
    working: Vec<AgentBackgroundWork>,
    /// The turn's end they were last looked at for.
    looked: Option<(u64, u64)>,
    looking: bool,
    due: Option<Instant>,
}

impl Workers {
    fn due(&self, turns: (u64, u64), now: Instant) -> bool {
        !self.looking
            && (self.looked != Some(turns)
                || !self.working.is_empty() && self.due.is_none_or(|due| due <= now))
    }
}

/// The agents of `subagents` that work, as background work.
pub(super) fn working(subagents: &[AgentSubagent]) -> Vec<AgentBackgroundWork> {
    subagents
        .iter()
        .filter(|subagent| !subagent.finished)
        .map(|subagent| AgentBackgroundWork {
            id: subagent.id.clone(),
            kind: AgentBackgroundKind::Agent,
            title: subagent.title.clone(),
            started_at: subagent.started_at.clone(),
        })
        .filter(AgentBackgroundWork::valid)
        .collect()
}

impl AgentEntry {
    /// It is at its prompt, and something it started runs on.
    pub(in crate::workspace::trust::processes) fn works_beside(&self) -> bool {
        self.activity.status() == AgentStatus::Idle
            && (!self.workers.working.is_empty() || !self.activity.background_commands().is_empty())
    }

    /// The turn that ended, once nothing it started runs anymore.
    pub(in crate::workspace::trust::processes) fn completion(&self) -> Option<u64> {
        let completed = self.activity.waiting_completion()?;
        let looked = self.workers.looked == Some(self.activity.turns()) || !self.has_store();
        (looked && !self.works_beside()).then_some(completed)
    }

    fn has_store(&self) -> bool {
        self.transcript
            .as_ref()
            .is_some_and(|transcript| transcript.source.is_some())
    }
}

impl TrustHandle {
    /// Looks at the agents of every agent whose turn is over, each when due.
    pub(in crate::workspace::trust::processes) fn look_at_workers(
        &self,
        state: &mut super::super::State,
    ) {
        let now = Instant::now();
        for (id, entry) in &mut state.processes.entries {
            let id = *id;
            if entry.child.is_none() || entry.stop.load(Ordering::Acquire) {
                continue;
            }
            let Some(agent) = &mut entry.agent else {
                continue;
            };
            if agent.activity.turn_runs() {
                agent.workers.working.clear();
                agent.workers.looked = None;
                continue;
            }
            let turns = agent.activity.turns();
            if agent.activity.turn_ordinal() == 0
                || !agent.has_store()
                || !agent.workers.due(turns, now)
            {
                continue;
            }
            let target = api::TerminalResource {
                session: agent.session.clone(),
                terminal: id.number(),
            };
            let progress = agent.progress.clone();
            let Ok((read, _)) = shown_plan(entry, target) else {
                continue;
            };
            let Some(agent) = &mut entry.agent else {
                continue;
            };
            agent.workers.looking = true;
            let handle = self.clone();
            self.spawn_until_stopped(async move {
                let found = handle.read_workers(read, progress).await;
                let tell = move |inner: &super::super::Inner, state: &mut super::super::State| {
                    let entry = state.processes.entries.get_mut(&id);
                    let Some(agent) = entry.and_then(|entry| entry.agent.as_mut()) else {
                        return;
                    };
                    agent.workers.looking = false;
                    if agent.activity.turn_runs() || agent.activity.turns() != turns {
                        return;
                    }
                    // A store that cannot be read right now says nothing new.
                    if let Some(found) = found {
                        agent.workers.working = working(&agent.subagents_now(found));
                    }
                    agent.workers.looked = Some(turns);
                    agent.workers.due = Some(Instant::now() + AGAIN);
                    inner.process_activity_changed(state);
                };
                let _ = handle.process_work_with_capacity(true, tell).await;
            });
        }
    }

    async fn read_workers(
        &self,
        read: ReadPlan,
        progress: super::PiProgress,
    ) -> Option<Vec<AgentSubagent>> {
        let readers = self.inner.conversation_readers.clone();
        let permit = readers.acquire_owned().await.ok()?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            subagents::list(&read, &progress).ok()
        })
        .await
        .ok()?
    }
}
