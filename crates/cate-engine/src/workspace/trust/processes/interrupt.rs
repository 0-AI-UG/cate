use super::{Entry, TrustHandle, TrustedProcessError, conversation::Unreported, prompts};
use crate::terminal_sessions::CallerTerminalBinding;
use cate_protocol::{CallerToken, RpcError, RpcErrorCode as Code, external_api as api};
use std::{
    io,
    time::{Duration, Instant},
};

const CONFIRMATION_GAP: Duration = Duration::from_millis(500);
/// A CLI says that a turn starts before it runs it: Claude takes an interrupt
/// in between without ever saying that the turn ended.
const BEGAN: Duration = Duration::from_secs(1);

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
    pub(super) fn interrupt_agent(&mut self) -> Result<(), RpcError> {
        let Some(agent) = &self.agent else {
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
        let provider = agent.activity.provider();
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
    /// a pending approval, which Claude Code and Codex do not hook.
    pub(super) fn note_agent_input(&mut self, written: &[u8]) {
        let Some(agent) = &mut self.agent else {
            return;
        };
        agent.activity.set_now(super::answers::now_ms());
        if !agent.writing_answer && super::answers::is_typed(written) {
            agent.activity.typed();
        }
        if written.contains(&b'\r') {
            agent.activity.input_submitted();
            agent.note_running();
        }
        // Esc and Ctrl-C alone, as a terminal or the kitty keyboard protocol
        // sends them.
        if matches!(written, b"\x1b" | b"\x03" | b"\x1b[27u" | b"\x1b[99;5u") {
            agent.activity.input_cancelled();
            agent.note_running();
        }
    }

    /// Transcript work for the process driver: a pending Claude Code resume
    /// proof, and ending a turn whose provider recorded a user interrupt
    /// without a hook. Returns whether agent state changed.
    pub(super) fn drive_transcript(&mut self) -> bool {
        let Some(agent) = &mut self.agent else {
            return false;
        };
        let Some(transcript) = &mut agent.transcript else {
            return false;
        };
        let proven = transcript.resume_pending() && transcript.retry_resume();
        agent.stamp_due |= proven;
        let ended = transcript.ended_calls();
        let mut changed = proven;
        for used in &ended {
            // A sub-agent's call was never among the turn's.
            if used.subagent.is_none()
                && let Some(call) = &used.call_id
            {
                agent.activity.call_ended(call);
                changed = true;
            }
        }
        changed |= agent.note_tools(ended, &super::step_time(), &[]);
        let Some(transcript) = &mut agent.transcript else {
            return changed;
        };
        if !agent.activity.in_turn() {
            transcript.stop_interrupt_watch();
            return transcript.queued_began() && agent.begin_queued() || changed;
        }
        if !transcript.watches_interrupt() {
            return changed;
        }
        let Some(end) = transcript.unreported_end() else {
            return changed;
        };
        transcript.stop_interrupt_watch();
        let provider = agent.activity.provider();
        let session = agent.activity.session_id().map(str::to_owned);
        let mut ending = cate_model::AgentHookEvent::bare(
            provider,
            cate_model::AgentHookKind::TurnEnd,
            session.as_deref(),
        );
        match &end {
            Unreported::Interrupted => ending.interrupted = true,
            Unreported::Failed(message) => ending.error = Some(message),
            Unreported::Finished => {}
        }
        let ended = agent
            .activity
            .observe_hook(ending, cate_model::AgentApprovalMode::Unknown);
        if ended.is_none() || agent.activity.in_turn() {
            return changed;
        }
        // The next turn begins anew, so its first second is left alone too.
        agent.note_running();
        agent.confirm_interrupt = None;
        agent.settle_steps();
        true
    }

    /// Stops the turn, or dismisses the question, for a prompt sent now, with
    /// the keys that interrupt and no others: nothing that could answer.
    pub(super) fn drive_send_now(&mut self) {
        let Some(agent) = &mut self.agent else { return };
        let now = Instant::now();
        if agent.answering || agent.can_receive_prompt() || !agent.prompts.interrupt_due(now) {
            return;
        }
        let Some(stops) = agent.activity.interruptible() else {
            agent.prompts.nothing_to_interrupt();
            return;
        };
        if agent
            .running_since
            .is_some_and(|since| now.duration_since(since) < BEGAN)
        {
            return;
        }
        // Busy input: the next round tries again.
        if self.interrupt_agent().is_ok() {
            let question = stops == cate_model::Interruptible::Question;
            if let Some(agent) = &mut self.agent {
                agent.prompts.interrupted(question, now);
            }
        }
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

impl super::AgentEntry {
    /// The CLI went on with a prompt from its own queue; no hook says so.
    fn begin_queued(&mut self) -> bool {
        let session = self.activity.session_id().map(str::to_owned);
        let start = cate_model::AgentHookEvent::bare(
            self.activity.provider(),
            cate_model::AgentHookKind::TurnStart,
            session.as_deref(),
        );
        let began = self
            .activity
            .observe_hook(start, cate_model::AgentApprovalMode::Unknown);
        if began.is_none() || !self.activity.in_turn() {
            return false;
        }
        self.note_running();
        if let Some(transcript) = &mut self.transcript {
            transcript.watch_interrupt(None, true);
        }
        true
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
