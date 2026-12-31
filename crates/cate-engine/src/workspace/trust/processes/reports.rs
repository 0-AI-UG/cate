//! What a terminal's agent reports: its turns, questions and tool calls, and
//! the state of its panel that follows from them.

use super::{Entry, HookSource, Inner, TrustedProcessError, conversation, step_time, told_time};
use cate_model::{AgentHookEvent, AgentHookKind as Hook, AgentProvider, AgentStatus};
use cate_protocol::DocumentSnapshot;
use serde_json::Value;
use std::time::Instant;

fn session_of(payload: &Value) -> Option<&str> {
    ["session_id", "sessionId", "sessionID"]
        .into_iter()
        .find_map(|field| payload[field].as_str())
}

impl Inner {
    /// Tells of an agent that changed, and ends what its turn was editing.
    pub(super) fn settled(&self, entry: &Entry) {
        if let Some(agent) = &entry.agent
            && !agent.activity.in_turn()
        {
            self.edit_captures.end(|source| *source == agent.session);
        }
        self.agent_changes.send_replace(());
    }
}

impl Entry {
    pub(super) fn observe_hook(
        &mut self,
        inner: &Inner,
        source: HookSource,
        provider: AgentProvider,
        payload: &Value,
        told_at: Option<i64>,
        panels: Option<&DocumentSnapshot>,
    ) -> Result<(), TrustedProcessError> {
        let root = &self.launch_root;
        let (Some(agent), Some(child)) = (&mut self.agent, &self.child) else {
            return Err(TrustedProcessError::Unknown);
        };
        let now = step_time();
        let told = told_time(told_at);
        let checkout = inner._endpoint.paths().workspace();
        let event = cate_model::normalize_agent_hook(provider, payload).map(|event| {
            let at = now.as_str();
            AgentHookEvent { at, ..event }
        });
        let starts = event
            .as_ref()
            .is_some_and(|event| event.kind == Hook::SessionStart);
        // An agent run inside this one: what it edits counts, the rest is
        // about an agent of its own.
        let owner = rustix::process::Pid::from_child(child);
        let session = session_of(payload);
        if agent
            .nested
            .is_inside(source.pid, owner, provider, session, starts)
        {
            let reporter = agent.reporter(provider, root);
            inner
                .edit_captures
                .observe(&reporter, None, payload, panels);
            return Ok(());
        }
        if let Some(event) = &event {
            if let Some(state) = event.state {
                if agent.takes_state(state) {
                    inner.settled(self);
                }
                return Ok(());
            }
            // Answered, wherever: nobody waits for that any more.
            if let Some(ask) = event.ask_id
                && event.kind != Hook::PermissionWait
                && event.ask.is_none()
            {
                inner.agent_hooks.links.settled(source.terminal, ask);
            }
        }
        // A sub-agent's events say nothing about the turn, and what only says
        // how a call goes on names no session.
        let own = event.as_ref().filter(|event| event.subagent.is_none());
        let known = agent.activity.status() != AgentStatus::Unknown;
        if own.is_none() && known && provider == AgentProvider::Pi {
            agent.note_progress(payload);
        }
        if let Some(event) = &event {
            let Some(reset) = agent.activity.observe_hook(event.clone()) else {
                // The end of a call from before still completes its step.
                let same = event.session_id == agent.activity.session_id();
                if same && event.tool.is_some_and(|tool| tool.done) {
                    agent.note_hook_tools(provider, payload, &told, checkout);
                }
                return Ok(());
            };
            agent.note_running();
            if own.is_some() {
                if event.kind == Hook::SessionStart && !agent.activity.in_turn() {
                    agent.boot.session_reported(Instant::now());
                } else {
                    agent.boot.hook_reported();
                }
                // What only says what the turn does names no transcript.
                if event.kind != Hook::Activity {
                    let session = agent.activity.session_id().map(str::to_owned);
                    agent.note_folder(session.as_deref(), payload, root);
                    if let Some(transcript) = &mut agent.transcript {
                        transcript.observe(event.kind, session.as_deref(), reset, payload);
                    }
                    agent.stamp_due = true;
                }
                if reset {
                    agent.context.reset();
                    agent.prompts.introduced = false;
                    agent.steps.clear();
                    agent.progress = Default::default();
                    conversation::lock_files(&agent.files).reset();
                    agent.steps_since = step_time();
                }
                if reset || !agent.activity.in_turn() {
                    agent.abort = None;
                }
                // Any turn a prompt began took the one on its way.
                if event.kind == Hook::TurnStart && !event.automatic {
                    agent.prompts.started_turn();
                    if let Some((text, files)) = agent.prompts.take_sent() {
                        conversation::lock_files(&agent.files).sent(text, files);
                    }
                }
            }
        }
        agent.note_hook_tools(provider, payload, &told, checkout);
        if let Some(subagent) = event.as_ref().and_then(|event| event.subagent)
            && subagent.done
        {
            agent.steps.settle_subagent(subagent.id, &told);
        }
        agent.settle_steps();
        let reporter = agent.reporter(provider, root);
        inner.edit_captures.observe(&reporter, own, payload, panels);
        Ok(())
    }
}
