//! What an agent takes along when its terminal changes checkout (Electron
//! `TerminalAgents.movable` and `move`).

use super::{Processes, TerminalOptions, TrustedProcessId};
use crate::workspace::trust::{TrustError, TrustHandle};
use cate_foundation::NativePtySize;
use cate_model::AgentProvider;
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

/// A running agent Cate started, as its terminal sees it.
pub(crate) struct MovingAgent {
    pub provider: AgentProvider,
    /// At its prompt: moving it interrupts nothing.
    pub ready: bool,
    pub conversation: Option<MovingConversation>,
    pub size: NativePtySize,
    pub options: TerminalOptions,
    /// Where its conversation ran last: what a prompt after the move names.
    pub from: PathBuf,
}

pub(crate) struct MovingConversation {
    pub session: String,
    pub args: Vec<OsString>,
}

/// Told with the first prompt after a move: the conversation is full of paths
/// in the old checkout.
pub(super) fn note(from: &Path, to: &Path) -> String {
    let (from, to) = (from.display(), to.display());
    format!(
        "This session was moved to another checkout of the repository. It worked in {from} and \
         now works in {to}. Read and edit files only under {to}; earlier paths under {from} \
         refer to the old checkout, whose uncommitted changes are not here."
    )
}

impl TrustHandle {
    /// The agent running in this terminal, or none where a program of
    /// another kind runs there.
    pub(crate) fn moving_agent(
        &self,
        id: TrustedProcessId,
    ) -> Result<Option<MovingAgent>, TrustError> {
        let mut state = self
            .inner
            .state
            .try_lock()
            .map_err(|_| TrustError::Capacity)?;
        let Processes { entries, .. } = &mut state.processes;
        let Some(entry) = entries.get_mut(&id).filter(|entry| !entry.finished) else {
            return Ok(None);
        };
        if entry.session_agent().is_none() {
            return Ok(None);
        }
        let (Some(agent), Some(screen)) = (entry.agent.as_mut(), entry.screen.as_ref()) else {
            return Ok(None);
        };
        let provider = agent.activity.provider();
        let ready = agent.can_receive_prompt();
        let conversation = agent
            .transcript
            .as_mut()
            .and_then(|transcript| transcript.running_evidence())
            .and_then(|evidence| {
                Some(MovingConversation {
                    args: evidence.moved_args(provider)?,
                    session: evidence.session().to_owned(),
                })
            });
        // A move no prompt has told of yet keeps where it started.
        let from = match &agent.moved {
            Some((from, _)) => from.clone(),
            None => entry.launch_root.clone(),
        };
        Ok(Some(MovingAgent {
            provider,
            ready,
            conversation,
            size: screen.continuation_size(),
            options: screen.continuation_options().clone(),
            from,
        }))
    }

    /// Has the next prompt of this agent name the checkouts its conversation
    /// moved between. Moved back before a prompt, there is nothing to tell.
    pub(crate) async fn note_move(&self, id: TrustedProcessId, from: PathBuf) {
        let _ = self
            .process_work_with_capacity(true, move |_, state| {
                let Some(entry) = state.processes.entries.get_mut(&id) else {
                    return;
                };
                let to = entry.launch_root.clone();
                if let Some(agent) = &mut entry.agent {
                    agent.moved = (from != to).then_some((from, to));
                }
            })
            .await;
    }
}
