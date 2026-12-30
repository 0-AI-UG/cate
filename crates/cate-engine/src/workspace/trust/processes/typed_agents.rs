//! Agent CLIs a person runs in a shell. From launch on each is an agent like
//! one Cate starts, wherever it runs, until it leaves the foreground: the
//! program there says which it is, and what it reports says so sooner.

use super::{AgentEntry, Entry, Inner, ProcessKind, State, programs};
use cate_model::AgentProvider;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, PoisonError, atomic::Ordering},
    thread,
    time::{Duration, Instant},
};

/// A program can replace itself after it was read, so a scan is repeated.
const SCAN_INTERVAL: Duration = Duration::from_secs(5);
/// The least time between two scans, however often the programs change.
const SCAN_GAP: Duration = Duration::from_secs(1);

/// The process group each shell runs in its foreground.
type Groups = BTreeMap<u32, u32>;
type Found = (u32, AgentProvider);

#[derive(Default)]
pub(super) struct TypedAgents {
    scan: Arc<Mutex<Scan>>,
}

#[derive(Default)]
struct Scan {
    started: Option<Instant>,
    running: bool,
    groups: Groups,
    by_shell: BTreeMap<u32, Found>,
}

fn read(group: u32) -> Option<AgentProvider> {
    let name = programs::program_name(group)?;
    AgentProvider::ALL
        .into_iter()
        .find(|provider| provider.matches_process_name(&name))
}

impl TypedAgents {
    fn refresh(&self, groups: &Groups, read: fn(u32) -> Option<AgentProvider>) {
        let mut state = self.scan.lock().unwrap_or_else(PoisonError::into_inner);
        state
            .by_shell
            .retain(|shell, (group, _)| groups.get(shell) == Some(group));
        let wait = if state.groups == *groups {
            SCAN_INTERVAL
        } else {
            SCAN_GAP
        };
        if groups.is_empty() || state.running || state.started.is_some_and(|at| at.elapsed() < wait)
        {
            return;
        }
        state.running = true;
        state.started = Some(Instant::now());
        state.groups.clone_from(groups);
        let slot = Arc::clone(&self.scan);
        let groups = groups.clone();
        let spawned = thread::Builder::new()
            .name("cate-typed-agents".into())
            .spawn(move || {
                let found = groups
                    .iter()
                    .filter_map(|(shell, group)| Some((*shell, (*group, read(*group)?))))
                    .collect();
                let mut state = slot.lock().unwrap_or_else(PoisonError::into_inner);
                state.running = false;
                state.by_shell = found;
            });
        if spawned.is_err() {
            state.running = false;
        }
    }

    fn of(&self, shell: u32, group: u32) -> Option<AgentProvider> {
        let state = self.scan.lock().unwrap_or_else(PoisonError::into_inner);
        let (running, provider) = state.by_shell.get(&shell)?;
        (*running == group).then_some(*provider)
    }
}

impl Entry {
    /// The program in the foreground of a document panel's shell.
    fn shell_program(&self) -> Option<(u32, u32)> {
        self.credential.as_ref()?.session()?;
        Some((self.status.pid, self.foreground_group()?))
    }
}

impl Inner {
    /// Opens the agents typed into shells and ends those that left.
    pub(super) fn observe_typed_agents(&self, state: &mut State) {
        let processes = &mut state.processes;
        let groups = processes
            .entries
            .values()
            .filter_map(Entry::shell_program)
            .collect();
        processes.typed_agents.refresh(&groups, read);
        let root = self._endpoint.paths().directory();
        for entry in processes.entries.values_mut() {
            if !matches!(entry.kind, ProcessKind::Shell) {
                continue;
            }
            if let Some(group) = entry.agent.as_ref().and_then(|agent| agent.typed) {
                if entry.finished || entry.foreground_group() == Some(group) {
                    continue;
                }
                // It left while its terminal goes on: nothing to resume. A
                // terminal that is being closed keeps its session.
                if entry.leased.load(Ordering::Acquire)
                    && entry
                        .child
                        .as_mut()
                        .is_some_and(|child| matches!(child.try_wait(), Ok(None)))
                {
                    entry.clear_resume_stamp(root);
                    entry.reported.store(false, Ordering::Release);
                }
                entry.agent = None;
            }
            let found = entry
                .shell_program()
                .and_then(|(shell, group)| processes.typed_agents.of(shell, group));
            if let Some(provider) = found {
                self.open_typed_agent(entry, provider);
            }
        }
    }

    /// The agent `provider` runs in the shell's foreground.
    pub(super) fn open_typed_agent(&self, entry: &mut Entry, provider: AgentProvider) {
        let (Some((_, group)), ProcessKind::Shell) = (entry.shell_program(), &entry.kind) else {
            return;
        };
        if (entry.agent.as_ref()).is_some_and(|agent| agent.typed == Some(group)) {
            return;
        }
        let Some(session) = entry
            .credential
            .as_ref()
            .and_then(super::Credential::session)
        else {
            return;
        };
        let connected = entry.reach.contains(&provider);
        let mut agent = AgentEntry::new(session, provider, connected);
        if connected {
            agent.prompts =
                super::prompts::Queue::new(self.agent_changes.clone(), Some(&entry.launch_root));
        }
        if let Some(shell) = entry.shell.as_deref() {
            agent.transcript = super::conversation::Transcript::configured(
                provider,
                &shell.launch,
                &entry.launch_root,
            );
            agent.resume_binding = shell.binding.clone();
        }
        agent.typed = Some(group);
        entry.agent = Some(agent);
        entry.reported.store(true, Ordering::Release);
        self.edit_captures.agent_started(&entry.launch_root);
        self.agent_changes.send_replace(());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scan_keeps_an_agent_only_while_it_is_in_the_foreground() {
        let agents = TypedAgents::default();
        let running = Groups::from([(7, 70)]);
        let codex = |_| Some(AgentProvider::Codex);
        agents.refresh(&running, codex);
        let deadline = Instant::now() + Duration::from_secs(5);
        while agents.of(7, 70).is_none() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(agents.of(7, 70), Some(AgentProvider::Codex));
        // Another program in the same shell is not that agent.
        assert!(agents.of(7, 71).is_none());
        agents.refresh(&Groups::new(), codex);
        assert!(agents.of(7, 70).is_none());
    }
}
