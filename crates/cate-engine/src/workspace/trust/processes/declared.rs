//! What an agent CLI declares of itself to its terminal. Its events can miss
//! the end of a turn, of a question or its answer; the declared state then
//! stands, once the two have disagreed for a while.

use super::{AgentEntry, Entry};
use cate_model::{AgentDeclaredState, AgentProvider};
use std::time::{Duration, Instant};

/// An event on its way gets this long.
const PATIENCE: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(super) struct Declared {
    state: Option<AgentDeclaredState>,
    /// Since when it and the events disagree.
    apart: Option<Instant>,
}

impl Declared {
    fn note(&mut self, state: AgentDeclaredState) {
        use AgentDeclaredState::{Done, Error, Idle};
        // The first word on how a turn ended: Codex goes from done to idle on
        // a key.
        if state == Idle && matches!(self.state, Some(Done | Error)) {
            return;
        }
        *self = Self {
            state: Some(state),
            apart: None,
        };
    }
}

impl AgentEntry {
    /// Takes the state the CLI is in for what its events left out; whether
    /// that changed anything.
    pub(super) fn takes_state(&mut self, state: AgentDeclaredState) -> bool {
        let Some(missed) = self.activity.contradicts(state) else {
            return false;
        };
        if self.activity.observe_hook(missed).is_none() {
            return false;
        }
        self.note_running();
        self.settle_steps();
        if !self.activity.in_turn() {
            self.abort = None;
        }
        true
    }
}

impl Entry {
    /// Whether the agent's declared state changed what is known of it.
    pub(super) fn drive_declared(&mut self, now: Instant) -> bool {
        let Some(screen) = &mut self.screen else {
            return false;
        };
        let said = screen.take_program_status();
        let Some(agent) = &mut self.agent else {
            return false;
        };
        let own = agent.activity.provider();
        for (app, state) in said {
            // Another program in the terminal says nothing about the agent.
            if AgentProvider::ALL
                .into_iter()
                .find(|one| one.as_str() == app)
                == Some(own)
            {
                agent.declared.note(state);
            }
        }
        let Some(state) = agent.declared.state else {
            return false;
        };
        if agent.activity.contradicts(state).is_none() {
            agent.declared.apart = None;
            return false;
        }
        let apart = *agent.declared.apart.get_or_insert(now);
        if now.duration_since(apart) < PATIENCE {
            return false;
        }
        agent.declared.apart = None;
        agent.takes_state(state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_after_the_end_of_a_turn_says_nothing_new() {
        let mut declared = Declared::default();
        declared.note(AgentDeclaredState::Error);
        declared.note(AgentDeclaredState::Idle);
        assert_eq!(declared.state, Some(AgentDeclaredState::Error));
        declared.note(AgentDeclaredState::Working);
        declared.note(AgentDeclaredState::Idle);
        assert_eq!(declared.state, Some(AgentDeclaredState::Idle));
    }
}
