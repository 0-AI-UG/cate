//! Agents a person runs in a shell that left its checkout (`cd elsewhere &&
//! codex`). Cate installs its hooks only in the checkout, so such an agent
//! reports no turn and could confirm no prompt: it is shown as outside the
//! workspace and nothing is typed into it.

use super::{AgentEntry, Entry, Processes, boot, programs, prompts, step_time};
use cate_model::AgentProvider;
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

/// A program can replace itself after it was read, so a scan is repeated.
const SCAN_INTERVAL: Duration = Duration::from_secs(5);
/// The least time between two scans, however often the programs change.
const SCAN_GAP: Duration = Duration::from_secs(1);

/// The process group each shell runs in its foreground.
type Groups = BTreeMap<u32, u32>;

#[derive(Clone)]
struct Found {
    group: u32,
    provider: AgentProvider,
    /// The shell's directory. It waits for the agent and cannot leave it.
    cwd: PathBuf,
}

#[derive(Default)]
pub(super) struct OutsideAgents {
    scan: Arc<Mutex<Scan>>,
}

#[derive(Default)]
struct Scan {
    started: Option<Instant>,
    running: bool,
    groups: Groups,
    by_shell: BTreeMap<u32, Found>,
}

fn read(shell: u32, group: u32) -> Option<Found> {
    let name = programs::program_name(group)?;
    let provider = AgentProvider::ALL
        .into_iter()
        .find(|provider| provider.matches_process_name(&name))?;
    let cwd = super::links::working_directory(shell)?;
    Some(Found {
        group,
        provider,
        cwd,
    })
}

impl OutsideAgents {
    fn refresh(&self, groups: &Groups, read: fn(u32, u32) -> Option<Found>) {
        let mut state = self.scan.lock().unwrap_or_else(|p| p.into_inner());
        state
            .by_shell
            .retain(|shell, found| groups.get(shell) == Some(&found.group));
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
            .name("cate-outside-agents".into())
            .spawn(move || {
                let found = groups
                    .iter()
                    .filter_map(|(shell, group)| Some((*shell, read(*shell, *group)?)))
                    .collect();
                let mut state = slot.lock().unwrap_or_else(|p| p.into_inner());
                state.running = false;
                state.by_shell = found;
            });
        if spawned.is_err() {
            state.running = false;
        }
    }

    fn of(&self, shell: u32, group: u32) -> Option<Found> {
        self.scan
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .by_shell
            .get(&shell)
            .filter(|found| found.group == group)
            .cloned()
    }
}

impl Entry {
    /// The program in the foreground of a document panel's shell.
    fn shell_program(&self) -> Option<(u32, u32)> {
        self.credential.as_ref()?.session()?;
        Some((self.status.pid, self.foreground_group()?))
    }
}

impl Processes {
    /// Opens and ends the agents outside their checkout. An agent in it is
    /// known by its hooks alone, and ends when it leaves the foreground.
    pub(super) fn observe_outside_agents(&mut self, root: &std::path::Path) {
        let groups = self
            .entries
            .values()
            .filter_map(Entry::shell_program)
            .collect();
        self.outside_agents.refresh(&groups, read);
        for entry in self.entries.values_mut() {
            if !matches!(entry.kind, super::ProcessKind::Shell) {
                continue;
            }
            if let Some(group) = entry.agent.as_ref().and_then(|agent| agent.typed) {
                if !entry.finished && entry.foreground_group() != Some(group) {
                    // It left while its terminal goes on: nothing to resume.
                    // A terminal that is being closed keeps its session.
                    if entry.leased.load(std::sync::atomic::Ordering::Acquire)
                        && entry
                            .child
                            .as_mut()
                            .is_some_and(|child| matches!(child.try_wait(), Ok(None)))
                    {
                        entry.clear_resume_stamp(root);
                        entry
                            .reported
                            .store(false, std::sync::atomic::Ordering::Release);
                    }
                    entry.agent = None;
                }
                continue;
            }
            let outside = entry
                .shell_program()
                .and_then(|(shell, group)| self.outside_agents.of(shell, group))
                .filter(|found| !found.cwd.starts_with(&entry.launch_root))
                .map(|found| found.provider);
            let open = entry.agent.as_ref().map(|agent| agent.activity.provider());
            if outside == open {
                continue;
            }
            let session = entry
                .credential
                .as_ref()
                .and_then(super::Credential::session);
            entry.agent = outside.zip(session).map(|(provider, session)| AgentEntry {
                session,
                activity: super::answers::new_activity(provider),
                prompts: prompts::Queue::default(),
                context: Default::default(),
                boot: boot::Boot::outside(provider),
                receivable: (false, None),
                confirm_interrupt: None,
                running_since: None,
                transcript: None,
                resume_binding: None,
                stamped: None,
                stamp_due: false,
                steps: Default::default(),
                steps_since: step_time(),
                progress: Default::default(),
                workers: Default::default(),
                killed: Default::default(),
                answering: false,
                writing_answer: false,
                codex_hooks: None,
                moved: None,
                typed: None,
                folder_of: None,
                files: Default::default(),
                nested: Default::default(),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scan_keeps_an_agent_only_while_it_is_in_the_foreground() {
        fn codex(_: u32, group: u32) -> Option<Found> {
            Some(Found {
                group,
                provider: AgentProvider::Codex,
                cwd: "/elsewhere".into(),
            })
        }
        let agents = OutsideAgents::default();
        let running = Groups::from([(7, 70)]);
        agents.refresh(&running, codex);
        let deadline = Instant::now() + Duration::from_secs(5);
        while agents.of(7, 70).is_none() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(agents.of(7, 70).unwrap().cwd, PathBuf::from("/elsewhere"));
        // Another program in the same shell is not that agent.
        assert!(agents.of(7, 71).is_none());
        agents.refresh(&Groups::new(), codex);
        assert!(agents.of(7, 70).is_none());
    }
}
