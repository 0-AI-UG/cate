//! Undo of a closed agent terminal, and a restart of the runtime: the agent
//! that ran at the close or the stop continues its session by itself, as in
//! Electron. The terminal shows as starting meanwhile. Without a session to
//! continue it becomes an idle terminal, which opens a shell like any other.

use super::*;
use crate::workspace::{KEPT_AGENT, ReturnedAgent};
use std::time::{Duration, Instant};

/// How long the old process may take to end, and the runtime to be free.
const WAIT: Duration = Duration::from_secs(10);
const RETRY: Duration = Duration::from_millis(25);
/// How long a restarted runtime may take to read the login environment, which
/// says where the agents are.
const LOGIN_WAIT: Duration = Duration::from_secs(20);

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

/// A terminal whose agent did not continue opens a shell.
fn settle(slot: &Slot, resumed: Option<()>) {
    if resumed.is_none() {
        let mut status = slot.status.lock().unwrap_or_else(|p| p.into_inner());
        if matches!(*status, Status::Resource(_)) {
            *status = Status::Idle;
        }
    }
    slot.returning.store(false, Ordering::Release);
}

impl TerminalSessions {
    /// Brings back the agents that ran when the runtime stopped. Before the
    /// runtime serves, so that no client opens a shell in their terminals.
    pub(crate) async fn recover_agents(&self) {
        let (trust, slots) = {
            let state = self.0.lock().unwrap_or_else(|p| p.into_inner());
            let Some(trust) = state.trust.clone() else {
                return;
            };
            (
                trust,
                state
                    .continues
                    .then(|| state.sessions.values().cloned().collect::<Vec<_>>()),
            )
        };
        // Without automatic continuation the person resumes them.
        let Some(mut slots) = slots else {
            return self.recover_agent_sources(Duration::ZERO).await;
        };
        if !trust.current().trusted {
            return;
        }
        let stamped = trust.stamped_panels().await;
        slots.retain(|slot| {
            stamped.contains(&slot.id.panel)
                && matches!(
                    *slot.status.lock().unwrap_or_else(|p| p.into_inner()),
                    Status::Idle
                )
        });
        if slots.is_empty() {
            return;
        }
        for slot in &slots {
            slot.returning.store(true, Ordering::Release);
        }
        let sessions = self.clone();
        tokio::spawn(async move {
            let login = tokio::time::timeout(LOGIN_WAIT, async {
                while matches!(
                    sessions.agent_providers_after_login().await,
                    Err(TerminalSessionError::Busy)
                ) {
                    tokio::time::sleep(RETRY).await;
                }
            });
            // Without it the agents on the runtime's own PATH continue.
            let _ = login.await;
            sessions.recover_agent_sources(WAIT).await;
            for slot in slots {
                let sessions = sessions.clone();
                tokio::spawn(async move {
                    let resumed = sessions.resume_recovered(&slot).await;
                    settle(&slot, resumed);
                });
            }
        });
    }

    async fn resume_recovered(&self, slot: &Arc<Slot>) -> Option<()> {
        let trust = {
            let state = self.0.lock().unwrap_or_else(|p| p.into_inner());
            ready(&state).ok()?.clone()
        };
        let process = match &*slot.status.lock().unwrap_or_else(|p| p.into_inner()) {
            Status::Resource(process) => process.id(),
            _ => return None,
        };
        let deadline = Instant::now() + WAIT;
        let source = loop {
            match trust.finished_cursor(process).await {
                Ok(source) => break source?,
                Err(TrustError::Capacity) if Instant::now() < deadline => {
                    tokio::time::sleep(RETRY).await;
                }
                Err(_) => return None,
            }
        };
        self.resume_from(slot, source, deadline).await
    }

    /// Continues the agents of the `returned` panels, each on its own.
    pub(super) fn continue_returned(&self, returned: Vec<Arc<Slot>>) {
        for slot in returned {
            let Ok(runtime) = tokio::runtime::Handle::try_current() else {
                slot.returning.store(false, Ordering::Release);
                continue;
            };
            let sessions = self.clone();
            runtime.spawn(async move {
                let resumed = sessions.resume_returned(&slot).await;
                settle(&slot, resumed);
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

    /// Records the installs and sign-ins of this workspace whose command
    /// ended. Fails while the runtime is too busy to say.
    pub(crate) fn settle_setups(&self) -> Result<(), TerminalSessionError> {
        use crate::computer_agents::SETUP_EXITED;
        use cate_protocol::runtime_rpc::AgentSetupStatus;
        let state = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let trust = ready(&state)?;
        let Some(computer) = &state.setups else {
            return Ok(());
        };
        for (id, session) in computer.running_setups(&trust.workspace_root().to_string_lossy()) {
            let Some(process) = state
                .sessions
                .get(&session.panel)
                .filter(|slot| slot.id == session)
                .and_then(
                    |slot| match &*slot.status.lock().unwrap_or_else(|p| p.into_inner()) {
                        Status::Resource(process) => Some(process.id()),
                        _ => None,
                    },
                )
            else {
                continue;
            };
            let busy = |_| TerminalSessionError::Busy;
            if trust.cached_terminal_finished(process).map_err(busy)? != Some(true) {
                continue;
            }
            let exit = trust
                .cached_process_status(process)
                .map_err(busy)?
                .and_then(|status| status.exit)
                .ok_or(TerminalSessionError::Busy)?;
            if exit.success() {
                computer.finish_setup(id, AgentSetupStatus::Completed, None);
            } else {
                computer.finish_setup(id, AgentSetupStatus::Failed, Some(SETUP_EXITED));
            }
        }
        Ok(())
    }

    /// Waits for a setup to end, and stops its command when it was cancelled.
    pub(super) async fn follow_setup(
        self,
        session: TerminalSessionId,
        mut cancel: tokio::sync::watch::Receiver<bool>,
        mut exits: tokio::sync::watch::Receiver<(usize, u64)>,
    ) {
        loop {
            exits.borrow_and_update();
            let busy = matches!(self.settle_setups(), Err(TerminalSessionError::Busy));
            tokio::select! {
                // It changes once, when the setup is cancelled, and closes
                // when the setup ended.
                _ = cancel.changed() => break,
                changed = exits.changed() => if changed.is_err() { break; },
                () = tokio::time::sleep(RETRY), if busy => {}
            }
        }
        if *cancel.borrow() {
            self.stop_setup(&session).await;
        }
    }

    /// Ends the command of a cancelled setup without asking.
    async fn stop_setup(&self, session: &TerminalSessionId) {
        let deadline = Instant::now() + WAIT;
        while Instant::now() < deadline {
            let Ok(sessions) = self.snapshot() else {
                return;
            };
            let Some(current) = sessions.into_iter().find(|entry| &entry.id == session) else {
                return;
            };
            let request = rpc::StopRequest {
                session: current.id,
                operation: current.stop_operation + 1,
                discard: true,
            };
            if !matches!(self.stop(request), Err(TerminalSessionError::Busy)) {
                return;
            }
            tokio::time::sleep(RETRY).await;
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
        self.settle_setups()?;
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
        self.resume_from(slot, source, deadline).await
    }

    async fn resume_from(
        &self,
        slot: &Arc<Slot>,
        source: cate_protocol::terminal_screen::Cursor,
        deadline: Instant,
    ) -> Option<()> {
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
