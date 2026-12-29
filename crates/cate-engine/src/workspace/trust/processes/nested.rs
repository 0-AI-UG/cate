//! An agent CLI run inside the panel's agent (`claude -p` in one of its
//! commands) inherits its terminal and posts the same hooks. What it does is
//! its own: it must not take the place of the agent it runs in (legacy
//! `notePost`).

use super::{super::HookPeer, programs};
use cate_model::AgentProvider;
use rustix::process::{Pid, test_kill_process};
use std::collections::BTreeSet;

/// Sessions remembered of one agent process.
const MAX_SESSIONS: usize = 64;

#[derive(Default)]
pub(super) struct Nested {
    /// The process of the terminal's agent, once a hook proved it.
    agent: Option<u32>,
    /// The sessions its hooks and those of agents inside it named, so that
    /// most hooks need no look at the processes.
    own: BTreeSet<String>,
    inside: BTreeSet<String>,
}

impl Nested {
    /// The process of the terminal's agent, once known.
    pub(super) fn agent(&self) -> Option<u32> {
        self.agent
    }

    /// Whether the hook `peer` posted for `session` comes from an agent that
    /// runs inside the terminal's own, whose child process is `owner`.
    pub(super) fn is_inside(
        &mut self,
        peer: HookPeer,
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
        let found = peer.first_above(owner, |pid| {
            programs::program_name(pid).is_some_and(|name| provider.matches_process_name(&name))
        });
        let Some(found) = found else {
            return false;
        };
        let inside = registered.is_some_and(|agent| {
            agent != found && super::super::hook_peer::runs_under(found, agent)
        });
        if !inside && registered != Some(found) {
            *self = Self {
                agent: Some(found),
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
