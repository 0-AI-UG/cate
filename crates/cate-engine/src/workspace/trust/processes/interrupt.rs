//! Stopping an agent's turn, or dismissing what it asks, by the person or for
//! a prompt sent now. Cate's code in the CLI does it, except where that leaves
//! a running command behind: there the person's own key goes first.

use super::{Entry, Inner, TrustHandle, TrustedProcessError, answers::refused, prompts};
use crate::{
    agent_hooks::links::{self, Command, Links},
    terminal_sessions::CallerTerminalBinding,
};
use cate_model::{Interruptible, TakesInterrupt};
use cate_protocol::{CallerToken, RpcError, RpcErrorCode as Code, external_api as api};
use std::{
    io,
    time::{Duration, Instant},
};

/// A CLI says that a turn starts before it runs it: it takes an interrupt in
/// between without ever saying that the turn ended.
const BEGAN: Duration = Duration::from_secs(1);
/// How soon after its key an interrupted turn has ended.
const KEY_TAKEN: Duration = Duration::from_secs(1);
/// How long one that was not taken stays, for who waits for it to see.
const TOLD: Duration = Duration::from_secs(1);

/// An interrupt that Cate's code in the CLI is to do.
pub(super) struct Abort {
    due: Instant,
    expires: Instant,
    /// The turn it is for.
    turns: (u64, u64),
    /// The key went to something else on the screen: only a turn is left to
    /// stop.
    after_key: bool,
}

fn rejection(code: Code, message: &str) -> RpcError {
    RpcError {
        code,
        message: message.into(),
    }
}

impl Entry {
    /// Begins it: with the key, or as [`Entry::drive_abort`] is due at once.
    fn interrupt_agent(&mut self) -> Result<(), RpcError> {
        let Some(agent) = &self.agent else {
            return Err(rejection(Code::Gone, "agent is unavailable"));
        };
        if !agent.activity.in_turn() {
            return Err(rejection(Code::Conflict, "agent has no active turn"));
        }
        if agent.abort.is_some() || agent.prompts.blocks_input() {
            return Err(rejection(
                Code::Conflict,
                "agent terminal input is already in progress",
            ));
        }
        let turns = agent.activity.turns();
        let definition = agent.activity.provider().definition();
        let after_key = definition.takes_interrupts == TakesInterrupt::AfterKey;
        let mut due = Instant::now();
        if after_key {
            self.write_interrupt_keys(definition.interrupt_keys)?;
            due += KEY_TAKEN;
        }
        let agent = self.agent.as_mut().expect("verified agent");
        agent.abort = Some(Abort {
            due,
            expires: due + links::TAKEN,
            turns,
            after_key,
        });
        Ok(())
    }

    fn write_interrupt_keys(&mut self, keys: &[u8]) -> Result<(), RpcError> {
        if !self
            .visible_screen()
            .is_some_and(super::TerminalScreen::input_ready)
        {
            return Err(rejection(Code::Gone, "agent terminal is unavailable"));
        }
        let busy = || rejection(Code::ResourceExhausted, "agent terminal input is busy");
        match self.write_input(keys) {
            Ok(count) if count == keys.len() => Ok(()),
            Ok(_) => Err(busy()),
            Err(TrustedProcessError::Io(error))
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                Err(busy())
            }
            Err(_) => Err(rejection(
                Code::Internal,
                "agent interrupt key could not be written",
            )),
        }
    }

    /// Hands a due interrupt to the CLI, as long as there is something to
    /// stop.
    pub(super) fn drive_abort(&mut self, terminal: u64, links: &Links) {
        let Some(agent) = &mut self.agent else { return };
        let Some(abort) = &agent.abort else { return };
        let now = Instant::now();
        let left = match agent.activity.interruptible() {
            Some(Interruptible::Question) => !abort.after_key,
            Some(Interruptible::Turn) => true,
            None => false,
        };
        if !left || agent.activity.turns() != abort.turns || now >= abort.expires + TOLD {
            agent.abort = None;
            return;
        }
        let session_id = agent.activity.session_id().map(str::to_owned);
        if (abort.due..abort.expires).contains(&now)
            && links.hand(terminal, None, Command::Interrupt { session_id })
        {
            agent.abort = None;
        }
    }

    /// Stops the turn, or dismisses the question, for a prompt sent now. Once
    /// for each prompt.
    pub(super) fn drive_send_now(&mut self) {
        let Some(agent) = &mut self.agent else { return };
        let now = Instant::now();
        if agent.answering
            || !agent.wants_interrupt()
            || agent
                .running_since
                .is_some_and(|since| now.duration_since(since) < BEGAN)
        {
            return;
        }
        // Busy input: the next round tries again.
        if self.interrupt_agent().is_ok()
            && let Some(agent) = &mut self.agent
        {
            agent.prompts.interrupted(now);
        }
    }
}

impl Inner {
    /// Drives what an agent was asked to do, before its next prompt.
    pub(super) fn drive_agent(&self, terminal: u64, entry: &mut Entry) {
        let links = &self.agent_hooks.links;
        entry.drive_abort(terminal, links);
        entry.drive_send_now();
        entry.drive_agent_prompt(terminal, links);
    }
}

impl TrustHandle {
    pub(crate) async fn interrupt_agent(
        &self,
        target: api::TerminalResource,
    ) -> Result<(), RpcError> {
        if !target.valid() {
            return Err(rejection(Code::InvalidRequest, "invalid agent terminal"));
        }
        let resource = target.clone();
        self.process_work(move |inner, state| {
            let result = prompts::live_agent(inner, state, &target.session, Some(target.terminal))?
                .interrupt_agent();
            inner.process_activity_changed(state);
            result
        })
        .await
        .map_err(prompts::worker_error)??;
        self.interrupt_taken(resource).await
    }

    pub(crate) async fn caller_interrupt_agent(
        &self,
        token: &CallerToken,
        observed: api::TargetCursor,
        binding: CallerTerminalBinding,
    ) -> Result<(), RpcError> {
        let resource = self
            .with_caller_agent_terminal(
                token,
                observed,
                binding,
                api::AGENT_INTERRUPT,
                |entry, resource| entry.interrupt_agent().map(|()| resource),
            )
            .await?;
        self.interrupt_taken(resource).await
    }

    /// Waits until the CLI has the interrupt. A key counts as taken: what it
    /// did is seen, and what it did not do is done later.
    async fn interrupt_taken(&self, target: api::TerminalResource) -> Result<(), RpcError> {
        loop {
            let id = super::TrustedProcessId(target.terminal);
            let waits = self
                .process_work(move |inner, state| {
                    let Some(entry) = state.processes.entries.get_mut(&id) else {
                        return Ok(false);
                    };
                    let now = Instant::now();
                    let late = |entry: &Entry| {
                        let agent = entry.agent.as_ref()?;
                        let abort = agent.abort.as_ref().filter(|abort| !abort.after_key)?;
                        Some(now >= abort.expires)
                    };
                    if late(entry) == Some(true) {
                        if let Some(agent) = &mut entry.agent {
                            agent.abort = None;
                        }
                        return Err(refused(
                            "The agent did not take the interrupt. Look at its terminal.",
                        ));
                    }
                    entry.drive_abort(id.number(), &inner.agent_hooks.links);
                    Ok(late(entry).is_some())
                })
                .await
                .map_err(prompts::worker_error)??;
            if !waits {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }
}
