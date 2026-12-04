use super::{Entry, ProcessKind, TrustHandle, TrustedProcessError, prompts};
use crate::terminal_sessions::CallerTerminalBinding;
use cate_model::AgentProvider;
use cate_protocol::{CallerToken, RpcError, RpcErrorCode as Code, external_api as api};
use std::{
    io,
    time::{Duration, Instant},
};

const CONFIRMATION_GAP: Duration = Duration::from_millis(500);

pub(super) struct Confirmation {
    key: u8,
    due: Instant,
    expires: Instant,
}

fn rejection(code: Code, message: &str) -> RpcError {
    RpcError {
        code,
        message: message.into(),
    }
}

impl Entry {
    fn interrupt_agent(&mut self) -> Result<(), RpcError> {
        let (ProcessKind::Agent(provider), Some(agent)) = (self.kind, &self.agent) else {
            return Err(rejection(Code::Gone, "agent is unavailable"));
        };
        if !agent.activity.in_turn() {
            return Err(rejection(Code::Conflict, "agent has no active turn"));
        }
        if agent.confirm_interrupt.is_some() || agent.prompts.blocks_input() {
            return Err(rejection(
                Code::Conflict,
                "agent terminal input is already in progress",
            ));
        }
        let [first, rest @ ..] = provider.definition().interrupt_keys else {
            return Err(rejection(
                Code::Internal,
                "agent interrupt keys are unavailable",
            ));
        };
        if !self.write_interrupt_key(*first)? {
            return Err(rejection(
                Code::ResourceExhausted,
                "agent terminal input is busy",
            ));
        }
        if let Some(key) = rest.first() {
            let due = Instant::now() + CONFIRMATION_GAP;
            self.agent
                .as_mut()
                .expect("verified agent")
                .confirm_interrupt = Some(Confirmation {
                key: *key,
                due,
                expires: due + Duration::from_secs(2),
            });
        }
        Ok(())
    }

    fn write_interrupt_key(&mut self, key: u8) -> Result<bool, RpcError> {
        if !self
            .visible_screen()
            .is_some_and(super::TerminalScreen::input_ready)
        {
            return Err(rejection(Code::Gone, "agent terminal is unavailable"));
        }
        match self.write_input(&[key]) {
            Ok(n) => Ok(n == 1),
            Err(TrustedProcessError::Io(error))
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                Ok(false)
            }
            Err(_) => Err(rejection(
                Code::Internal,
                "agent interrupt key could not be written",
            )),
        }
    }

    /// Applies the turn edges that PTY input itself proves. Enter can answer
    /// a pending approval, which Claude Code, Codex and Grok do not hook.
    /// Kiro reports neither a hook nor a transcript marker when Ctrl-C
    /// interrupts its turn, so the Ctrl-C edge ends that turn.
    pub(super) fn note_agent_input(&mut self, written: &[u8]) {
        let (ProcessKind::Agent(provider), Some(agent)) = (self.kind, &mut self.agent) else {
            return;
        };
        if written.contains(&b'\r') {
            agent.activity.input_submitted();
        }
        if provider == AgentProvider::Kiro && written.contains(&0x03) && agent.activity.in_turn() {
            let session = agent.activity.session_id().map(str::to_owned);
            agent.activity.observe_hook(
                cate_model::AgentHookEvent {
                    provider,
                    kind: cate_model::AgentHookKind::TurnEnd,
                    session_id: session.as_deref(),
                    turn_id: None,
                    conversation_reset: false,
                    reopens_cleared_session: false,
                    interrupted: true,
                    permission: None,
                },
                cate_model::AgentApprovalMode::Unknown,
            );
            if !agent.activity.in_turn() {
                agent.confirm_interrupt = None;
                agent.prompts.finish_turn();
            }
        }
    }

    /// Transcript work for the process driver: a pending Claude Code resume
    /// proof, and ending a turn whose provider recorded a user interrupt
    /// without a hook. Returns whether agent state changed.
    pub(super) fn drive_transcript(&mut self) -> bool {
        let (ProcessKind::Agent(provider), Some(agent)) = (self.kind, &mut self.agent) else {
            return false;
        };
        let Some(transcript) = &mut agent.transcript else {
            return false;
        };
        let proven = transcript.resume_pending() && transcript.retry_resume();
        if !transcript.watches_interrupt() {
            return proven;
        }
        if !agent.activity.in_turn() {
            transcript.stop_interrupt_watch();
            return proven;
        }
        if !transcript.interrupted() {
            return proven;
        }
        transcript.stop_interrupt_watch();
        let session = agent.activity.session_id().map(str::to_owned);
        let ended = agent.activity.observe_hook(
            cate_model::AgentHookEvent {
                provider,
                kind: cate_model::AgentHookKind::TurnEnd,
                session_id: session.as_deref(),
                turn_id: None,
                conversation_reset: false,
                reopens_cleared_session: false,
                interrupted: true,
                permission: None,
            },
            cate_model::AgentApprovalMode::Unknown,
        );
        if ended.is_none() || agent.activity.in_turn() {
            return proven;
        }
        agent.confirm_interrupt = None;
        agent.prompts.finish_turn();
        true
    }

    pub(super) fn drive_interrupt(&mut self) {
        let Some(agent) = &mut self.agent else { return };
        let Some(confirmation) = agent.confirm_interrupt.take() else {
            return;
        };
        let now = Instant::now();
        if !agent.activity.in_turn() || now >= confirmation.expires {
            return;
        }
        if now < confirmation.due || self.write_interrupt_key(confirmation.key) == Ok(false) {
            self.agent
                .as_mut()
                .expect("verified agent")
                .confirm_interrupt = Some(confirmation);
        }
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
        self.process_work(move |inner, state| {
            let result = prompts::live_agent(inner, state, &target.session, Some(target.terminal))?
                .interrupt_agent();
            inner.process_activity_changed(state);
            result
        })
        .await
        .map_err(prompts::worker_error)?
    }

    pub(crate) async fn caller_interrupt_agent(
        &self,
        token: &CallerToken,
        observed: api::TargetCursor,
        binding: CallerTerminalBinding,
    ) -> Result<(), RpcError> {
        self.with_caller_agent_terminal(
            token,
            observed,
            binding,
            api::AGENT_INTERRUPT,
            |entry, _| entry.interrupt_agent(),
        )
        .await
    }
}
