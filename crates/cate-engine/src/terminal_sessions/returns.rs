//! Undo of a closed agent terminal: the agent that ran at the close continues
//! its session by itself, as in Electron. The terminal shows as starting
//! meanwhile. Without a session to continue it becomes an idle terminal, which
//! opens a shell like any other.

use super::*;
use crate::workspace::{KEPT_AGENT, ReturnedAgent};
use std::time::{Duration, Instant};

/// How long the old process may take to end, and the runtime to be free.
const WAIT: Duration = Duration::from_secs(10);
const RETRY: Duration = Duration::from_millis(25);

/// Remembers that `panel` was closed with an agent in it.
pub(super) fn closed(state: &mut State, panel: &PanelId) {
    state
        .closed_agents
        .retain(|_, closed| closed.elapsed() < KEPT_AGENT);
    state.closed_agents.insert(panel.clone(), Instant::now());
}

/// A new panel that only has a closed one's name does not count.
pub(super) fn undoes_a_close(mutation: &cate_protocol::DocumentMutation) -> bool {
    use cate_model::Operation;
    mutation.batch.operations.iter().any(|operation| {
        matches!(
            operation,
            Operation::CompareStatelessClosure { reopen: true, .. }
                | Operation::CompareTerminalClosure { reopen: true, .. }
        )
    })
}

/// Whether `panel`, which is new in the document, was closed with an agent.
pub(super) fn expected(state: &State, panel: &PanelId) -> bool {
    state
        .closed_agents
        .get(panel)
        .is_some_and(|closed| closed.elapsed() < KEPT_AGENT)
}

impl TerminalSessions {
    /// Continues the agents of the `returned` panels, each on its own.
    pub(super) fn continue_returned(&self, returned: Vec<Arc<Slot>>) {
        for slot in returned {
            let Ok(runtime) = tokio::runtime::Handle::try_current() else {
                slot.returning.store(false, Ordering::Release);
                continue;
            };
            let sessions = self.clone();
            runtime.spawn(async move {
                if sessions.resume_returned(&slot).await.is_none() {
                    let mut status = slot.status.lock().unwrap_or_else(|p| p.into_inner());
                    if matches!(*status, Status::Resource(_)) {
                        *status = Status::Idle;
                    }
                }
                slot.returning.store(false, Ordering::Release);
            });
        }
    }

    /// Opens a shell in place of every command and agent that ends, for as
    /// long as the runtime runs (Electron `followStatus`).
    pub(crate) async fn drive_continuations(&self) {
        let trust = {
            let state = self.0.lock().unwrap_or_else(|p| p.into_inner());
            state.trust.clone().filter(|_| state.continues)
        };
        let Some(trust) = trust else {
            return std::future::pending().await;
        };
        let mut exits = trust.process_exits();
        loop {
            exits.borrow_and_update();
            let again = self.continue_finished().await.is_err();
            tokio::select! {
                changed = exits.changed() => if changed.is_err() {
                    return std::future::pending().await;
                },
                () = tokio::time::sleep(RETRY), if again => {}
            }
        }
    }

    /// Fails while the runtime is busy with something else.
    async fn continue_finished(&self) -> Result<(), TerminalSessionError> {
        let trust = {
            let state = self.0.lock().unwrap_or_else(|p| p.into_inner());
            match ready(&state) {
                Ok(trust) => trust.clone(),
                Err(_) => return Ok(()),
            }
        };
        if !trust.current().trusted {
            return Ok(());
        }
        let mut busy = false;
        for session in self.snapshot()? {
            let slot = {
                let state = self.0.lock().unwrap_or_else(|p| p.into_inner());
                state.sessions.get(&session.id.panel).cloned()
            };
            let Some(slot) = slot.filter(|slot| {
                session.can_continue
                    && slot.id == session.id
                    && !slot.setup.load(Ordering::Acquire)
                    && !continuation::refused(slot)
            }) else {
                continue;
            };
            let Some(process) = (match &*slot.status.lock().unwrap_or_else(|p| p.into_inner()) {
                Status::Resource(process) => Some(process.id()),
                _ => None,
            }) else {
                continue;
            };
            let source = match trust.finished_cursor(process).await {
                Ok(Some(source)) => source,
                Ok(None) => continue,
                Err(_) => {
                    busy = true;
                    continue;
                }
            };
            let Some(operation) = session.continue_operation.checked_add(1) else {
                continue;
            };
            let request = rpc::ContinueShellRequest {
                session: session.id,
                operation,
                source,
            };
            busy |= matches!(
                self.continue_shell(request).await,
                Err(TerminalSessionError::Busy)
            );
        }
        if busy {
            Err(TerminalSessionError::Busy)
        } else {
            Ok(())
        }
    }

    /// `None` leaves no process in the terminal.
    async fn resume_returned(&self, slot: &Arc<Slot>) -> Option<()> {
        let deadline = Instant::now() + WAIT;
        let source = loop {
            if let Some(ready) = self.returned_source(slot).await? {
                break ready;
            }
            if Instant::now() >= deadline {
                return None;
            }
            tokio::time::sleep(RETRY).await;
        };
        loop {
            let request = rpc::ContinueShellRequest {
                session: slot.id.clone(),
                operation: continuation::head(slot).checked_add(1)?,
                source: source.clone(),
            };
            match self.resume_agent_from(request).await {
                Ok(rpc::LaunchOutcome::Started { .. }) => return Some(()),
                Err(TerminalSessionError::Busy) if Instant::now() < deadline => {
                    tokio::time::sleep(RETRY).await;
                }
                _ => return None,
            }
        }
    }

    /// The finished terminal to resume from, `Some(None)` to ask again, or
    /// `None` when there is nothing to continue.
    async fn returned_source(
        &self,
        slot: &Arc<Slot>,
    ) -> Option<Option<cate_protocol::terminal_screen::Cursor>> {
        let (trust, profiles) = {
            let state = self.0.lock().unwrap_or_else(|p| p.into_inner());
            let trust = ready(&state).ok()?.clone();
            let Some(profiles) = state.agent_profiles().cloned() else {
                return Some(None);
            };
            (trust, profiles)
        };
        let worktree = match self.bind_launch_worktree(slot).await {
            Ok(worktree) => worktree,
            Err(TerminalSessionError::Busy) => return Some(None),
            Err(_) => return None,
        };
        let caller = self.durable_caller(slot, true).await;
        match trust.return_closed_agent(profiles, caller, worktree).await {
            Ok(ReturnedAgent::Ready(process, cursor)) => {
                let mut status = slot.status.lock().unwrap_or_else(|p| p.into_inner());
                if !slot.open.load(Ordering::Acquire) || slot.stop_requested.load(Ordering::Acquire)
                {
                    return None;
                }
                *status = Status::Resource(process);
                Some(Some(cursor))
            }
            Ok(ReturnedAgent::Ending) | Err(TrustError::Capacity) => Some(None),
            Ok(ReturnedAgent::Gone) | Err(_) => None,
        }
    }
}
