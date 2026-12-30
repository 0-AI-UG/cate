//! An agent CLI run inside the panel's agent (`claude -p` in one of its
//! commands) inherits its terminal and reports the same. What it does is
//! its own: it must not take the place of the agent it runs in.

use super::{super::hook_source, programs};
use cate_model::AgentProvider;
use rustix::process::{Pid, test_kill_process};
use std::collections::BTreeSet;

/// Sessions remembered of one agent process.
const MAX_SESSIONS: usize = 64;

#[derive(Default)]
pub(super) struct Nested {
    /// The process of the terminal's agent, once a hook proved it.
    agent: Option<u32>,
    /// What started it, when that reports for it.
    wrapper: Option<u32>,
    /// The sessions its hooks and those of agents inside it named, so that
    /// most hooks need no look at the processes.
    own: BTreeSet<String>,
    inside: BTreeSet<String>,
}

impl Nested {
    /// Whether `session` is known as an inside agent's.
    pub(super) fn has(&self, session: &str) -> bool {
        self.inside.contains(session)
    }

    /// Whether what `pid` reports for `session` comes from an agent that runs
    /// inside the terminal's own, whose child process is `owner`.
    pub(super) fn is_inside(
        &mut self,
        pid: Option<u32>,
        owner: Pid,
        provider: AgentProvider,
        session: Option<&str>,
        starts: bool,
    ) -> bool {
        let alive = |pid: u32| {
            i32::try_from(pid)
                .ok()
                .and_then(Pid::from_raw)
                .is_some_and(|pid| test_kill_process(pid).is_ok())
        };
        let registered = self.agent.filter(|pid| alive(*pid));
        if let (Some(_), Some(session), false) = (registered, session, starts) {
            if self.own.contains(session) {
                return false;
            }
            if self.inside.contains(session) {
                return true;
            }
        }
        let is = |pid: u32| {
            programs::program_name(pid).is_some_and(|name| provider.matches_process_name(&name))
        };
        let Some(pid) = pid else {
            return false;
        };
        let below = (!is(pid))
            .then(|| hook_source::first_below(pid, is))
            .flatten();
        let Some(found) = below.or_else(|| hook_source::first_above(pid, owner, is)) else {
            return false;
        };
        let above = [registered, registered.and(self.wrapper)];
        let inside = registered != Some(found)
            && (above.into_iter().flatten()).any(|above| hook_source::runs_under(found, above));
        if !inside && registered != Some(found) {
            *self = Self {
                agent: Some(found),
                wrapper: below.map(|_| pid),
                ..Self::default()
            };
        }
        if let Some(session) = session {
            let (into, out) = match inside {
                true => (&mut self.inside, &mut self.own),
                false => (&mut self.own, &mut self.inside),
            };
            out.remove(session);
            if into.len() == MAX_SESSIONS {
                into.pop_first();
            }
            into.insert(session.to_owned());
        }
        inside
    }
}
