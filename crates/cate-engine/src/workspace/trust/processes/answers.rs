//! Answering what an agent asks for the person. The answer goes to Cate's code
//! in the CLI, which waits for it: one path for every client and every CLI.

use super::{AgentEntry, Entry, Inner, State, TrustHandle, TrustedProcessId, prompts};
use crate::agent_hooks::links::Command;
use cate_model::AgentAnswer;
use cate_protocol::{
    RpcError, RpcErrorCode as Code, agent_rpc::AnswerRequest, terminal_rpc::SessionId,
};
use std::time::{Duration, Instant};

/// How long the CLI has to say that it got the answer, or stopped.
const TAKEN: Duration = Duration::from_secs(10);
const LOOK: Duration = Duration::from_millis(25);
const NOT_TAKEN: &str = "The agent did not take the answer. Look at its terminal.";

pub(super) fn refused(message: &str) -> RpcError {
    RpcError {
        code: Code::Conflict,
        message: message.into(),
    }
}

/// Where an answer stands between two looks.
#[derive(Default)]
struct Look {
    /// It still asks this.
    open: bool,
    /// Its turn runs, or it asks on.
    runs: bool,
}

struct Answering {
    trust: TrustHandle,
    id: TrustedProcessId,
    session: SessionId,
    ask: String,
}

impl Answering {
    /// None when the terminal or its agent is gone.
    async fn with<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Inner, &mut AgentEntry) -> T + Send + 'static,
    ) -> Option<T> {
        let (id, session) = (self.id, self.session.clone());
        let work = move |inner: &Inner, state: &mut State| {
            let entry = state.processes.entries.get_mut(&id)?;
            let live = entry.child.is_some();
            let agent = entry.agent.as_mut()?;
            (live && agent.session == session).then(|| work(inner, agent))
        };
        self.trust.process_work(work).await.ok()?
    }

    async fn look(&self) -> Look {
        let ask = self.ask.clone();
        self.with(move |_, agent| Look {
            open: agent.activity.open_ask() == Some(&ask),
            runs: agent.activity.interruptible().is_some(),
        })
        .await
        .unwrap_or_default()
    }

    /// Whether it came to hold within the time the CLI has.
    async fn until(&self, holds: impl Fn(&Look) -> bool) -> bool {
        let end = Instant::now() + TAKEN;
        while !holds(&self.look().await) {
            if Instant::now() >= end {
                return false;
            }
            tokio::time::sleep(LOOK).await;
        }
        true
    }

    /// Ok once the agent has the answer, and with a denial once its turn is
    /// over.
    async fn give(&self, answer: AgentAnswer) -> Result<(), RpcError> {
        let denied = answer == AgentAnswer::Deny;
        let links = &self.trust.inner.agent_hooks.links;
        let command = Command::Answer { answer };
        if !links.give(self.id.number(), Some(&self.ask), command).await
            || !self.until(|look| !look.open).await
        {
            return Err(refused(NOT_TAKEN));
        }
        if denied && !self.until(|look| !look.runs).await {
            return Err(refused(
                "It was denied, but the agent works on. Look at its terminal.",
            ));
        }
        Ok(())
    }

    async fn run(self, answer: AgentAnswer) -> Result<(), RpcError> {
        let result = self.give(answer).await;
        let _ = self
            .with(|inner, agent| {
                agent.answering = false;
                inner.agent_changes.send_replace(());
            })
            .await;
        result
    }
}

impl AgentEntry {
    /// What it asks now that a client can answer.
    pub(super) fn ask(&self) -> Option<cate_model::AgentAsk> {
        (!self.answering).then(|| self.activity.ask()).flatten()
    }
}

impl Entry {
    /// Closes the menu the terminal shows over an offer: it would stay, and
    /// could be answered again there.
    fn close_menu(&mut self) {
        let menu = self.agent.as_ref().and_then(AgentEntry::open_menu);
        if let Some(key) = menu {
            let _ = self.write_input(key);
        }
    }
}

impl TrustHandle {
    pub(crate) async fn answer_agent(&self, request: AnswerRequest) -> Result<(), RpcError> {
        if !request.valid() {
            return Err(RpcError {
                code: Code::InvalidRequest,
                message: "invalid answer".into(),
            });
        }
        let (ask, answer, terminal) = (request.ask, request.answer, request.terminal);
        let given = answer.clone();
        let trust = self.clone();
        let answering = self
            .process_work(move |inner, state| {
                let entry =
                    prompts::live_agent(inner, state, &terminal.session, Some(terminal.terminal))?;
                let agent = entry.agent.as_mut().expect("verified agent session");
                let open = agent.ask().filter(|open| open.id == ask).ok_or_else(|| {
                    refused("The agent does not ask this any more, or it is being answered in its terminal.")
                })?;
                if !open.content.answered_by(&given) {
                    return Err(refused("This is no answer to what the agent asks."));
                }
                agent.answering = true;
                entry.close_menu();
                inner.agent_changes.send_replace(());
                Ok::<_, RpcError>(Answering {
                    trust,
                    id: TrustedProcessId(terminal.terminal),
                    session: terminal.session,
                    ask,
                })
            })
            .await
            .map_err(prompts::worker_error)??;
        // A client that goes away leaves no answer half given.
        let (tell, told) = tokio::sync::oneshot::channel();
        self.spawn_until_stopped(async move {
            let _ = tell.send(answering.run(answer).await);
        });
        told.await
            .unwrap_or_else(|_| Err(refused("agent terminal is unavailable")))
    }
}
