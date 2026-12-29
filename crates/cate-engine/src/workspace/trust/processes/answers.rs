//! Answering what an agent asks for the person, in its terminal, as they
//! would. One path for every client and every CLI.

use super::{AgentEntry, Entry, Inner, State, TrustHandle, TrustedProcessId, prompts};
use cate_model::{AgentAnswer, AgentProvider};
use cate_protocol::{
    RpcError, RpcErrorCode as Code, agent_rpc::AnswerRequest, terminal_rpc::SessionId,
};
use std::time::{Duration, Instant};

/// By when a CLI has drawn what it asks, in milliseconds: a key before that is
/// lost.
const DRAWN_MS: u64 = 1_000;
/// How long a busy terminal has to take the key.
const KEY_MAX: Duration = Duration::from_secs(1);
/// How long the CLI has to say that it got the answer, or stopped.
const TAKEN: Duration = Duration::from_secs(10);
/// How long an interrupt has before another one goes.
const INTERRUPTED: Duration = Duration::from_secs(2);
const MAX_INTERRUPTS: usize = 5;
const LOOK: Duration = Duration::from_millis(25);

/// The clock an agent's questions count by.
pub(super) fn now_ms() -> u64 {
    u64::try_from(jiff::Timestamp::now().as_millisecond()).unwrap_or_default()
}

/// What an agent does as its process starts.
pub(super) fn new_activity(provider: AgentProvider) -> cate_model::AgentActivity {
    let mut activity = cate_model::AgentActivity::new(provider).numbering_asks_from(now_ms());
    activity.set_now(now_ms());
    activity
}

fn refused(message: &str) -> RpcError {
    RpcError {
        code: Code::Conflict,
        message: message.into(),
    }
}

/// Whether a person typed some of `bytes`. The rest is what a terminal sends
/// by itself: focus, wheel and moves of the mouse, and its answers to what a
/// program asks it.
pub(super) fn is_typed(mut bytes: &[u8]) -> bool {
    while !bytes.is_empty() {
        let Some(length) = report(bytes) else {
            return true;
        };
        bytes = &bytes[length..];
    }
    false
}

/// The length of the report `bytes` start with.
fn report(bytes: &[u8]) -> Option<usize> {
    let rest = bytes.strip_prefix(b"\x1b")?;
    let (kind, rest) = rest.split_first()?;
    match kind {
        b']' | b'P' | b'_' => {
            let end = rest
                .iter()
                .position(|byte| matches!(byte, b'\x07' | b'\x1b'))?;
            match (rest[end], rest.get(end + 1)) {
                (b'\x07', _) => Some(end + 3),
                (_, Some(b'\\')) => Some(end + 4),
                _ => None,
            }
        }
        b'[' => {
            let length = rest.iter().position(|byte| (0x40..=0x7e).contains(byte))?;
            let (said, last) = (&rest[..length], rest[length]);
            let known = match last {
                b'I' | b'O' => said.is_empty(),
                b'M' | b'm' => {
                    let fields = said.strip_prefix(b"<").unwrap_or_default();
                    let button = fields.split(|byte| *byte == b';').next();
                    button
                        .and_then(|button| std::str::from_utf8(button).ok()?.parse::<u32>().ok())
                        .is_some_and(|button| button >= 32)
                }
                b'c' | b'n' | b'R' | b't' | b'x' => true,
                b'y' => said.ends_with(b"$"),
                b'u' => said.starts_with(b"?"),
                _ => false,
            };
            known.then_some(length + 3)
        }
        _ => None,
    }
}

/// Where an answer stands between two looks.
struct Look {
    /// It still asks this.
    open: bool,
    /// The person typed into the terminal meanwhile.
    touched: bool,
    /// For how long it had to get to the screen.
    asked_ms: u64,
    /// Its turn runs, or it asks on.
    runs: bool,
}

struct Answering {
    trust: TrustHandle,
    id: TrustedProcessId,
    session: SessionId,
    ask: u64,
}

impl Answering {
    /// None when the terminal or its agent is gone.
    async fn with<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut Entry) -> T + Send + 'static,
    ) -> Option<T> {
        let (id, session) = (self.id, self.session.clone());
        let work = move |_: &Inner, state: &mut State| {
            let entry = state.processes.entries.get_mut(&id)?;
            let agent = entry.agent.as_ref()?;
            (entry.child.is_some() && agent.session == session).then(|| work(entry))
        };
        self.trust.process_work(work).await.ok()?
    }

    async fn look(&self) -> Look {
        let ask = self.ask;
        self.with(move |entry| {
            let agent = entry.agent.as_mut().expect("looked up with its agent");
            agent.activity.set_now(now_ms());
            Look {
                open: agent.activity.open_ask() == Some(ask),
                touched: agent.activity.ask().map(|ask| ask.id) != Some(ask),
                asked_ms: agent.activity.asked_for(),
                runs: agent.activity.interruptible().is_some(),
            }
        })
        .await
        .unwrap_or(Look {
            open: false,
            touched: false,
            asked_ms: 0,
            runs: false,
        })
    }

    /// Whether it came to hold within `limit`.
    async fn until(&self, limit: Duration, holds: impl Fn(&Look) -> bool) -> bool {
        let end = Instant::now() + limit;
        loop {
            if holds(&self.look().await) {
                return true;
            }
            if Instant::now() >= end {
                return false;
            }
            tokio::time::sleep(LOOK).await;
        }
    }

    /// Types `key` while the question is open; false when the terminal takes
    /// nothing.
    async fn press(&self, key: &'static [u8]) -> bool {
        let ask = self.ask;
        let end = Instant::now() + KEY_MAX;
        while Instant::now() < end {
            let pressed = self
                .with(move |entry| {
                    let agent = entry.agent.as_mut().expect("looked up with its agent");
                    if agent.activity.open_ask() != Some(ask) {
                        return true;
                    }
                    agent.writing_answer = true;
                    let written = entry.write_input(key);
                    if let Some(agent) = &mut entry.agent {
                        agent.writing_answer = false;
                    }
                    matches!(written, Ok(count) if count == key.len())
                })
                .await;
            match pressed {
                Some(false) => tokio::time::sleep(LOOK).await,
                Some(true) => return true,
                None => return false,
            }
        }
        false
    }

    /// Ok once the agent has the answer, and with a denial once its turn is
    /// over.
    async fn give(&self, answer: AgentAnswer, works_on: bool) -> Result<(), RpcError> {
        self.until(TAKEN, |look| !look.open || look.asked_ms >= DRAWN_MS)
            .await;
        let look = self.look().await;
        if !look.open || look.touched {
            return Err(refused("It is being answered in its terminal."));
        }
        // The same in every CLI.
        let key: &[u8] = match answer {
            AgentAnswer::Allow => b"\r",
            AgentAnswer::Deny => b"\x1b",
        };
        if !self.press(key).await || !self.until(TAKEN, |look| !look.open).await {
            return Err(refused(
                "The agent did not take the answer. Look at its terminal.",
            ));
        }
        if answer == AgentAnswer::Allow {
            return Ok(());
        }
        // Its next call may ask by now: then that is denied, and the turn
        // after it.
        for _ in 0..MAX_INTERRUPTS {
            if !works_on || !self.look().await.runs {
                break;
            }
            let _ = self.with(|entry| entry.interrupt_agent().is_ok()).await;
            self.until(INTERRUPTED, |look| !look.runs).await;
        }
        if self.until(TAKEN, |look| !look.runs).await {
            Ok(())
        } else {
            Err(refused(
                "It was denied, but the agent works on. Look at its terminal.",
            ))
        }
    }

    async fn run(self, answer: AgentAnswer, works_on: bool) -> Result<(), RpcError> {
        let result = self.give(answer, works_on).await;
        let ask = self.ask;
        let (id, session) = (self.id, self.session.clone());
        let done = move |inner: &Inner, state: &mut State| {
            let entry = state.processes.entries.get_mut(&id);
            if let Some(agent) = entry.and_then(|entry| entry.agent.as_mut())
                && agent.session == session
            {
                agent.answering = false;
                // Not taken: what is picked in the terminal is not known here.
                if agent.activity.open_ask() == Some(ask) {
                    agent.activity.typed();
                }
            }
            inner.process_activity_changed(state);
            inner.agent_changes.send_replace(());
        };
        let _ = self.trust.process_work(done).await;
        result
    }
}

impl AgentEntry {
    /// What it asks now that a client can answer.
    pub(super) fn ask(&self) -> Option<cate_model::AgentAsk> {
        (!self.answering).then(|| self.activity.ask()).flatten()
    }
}

impl TrustHandle {
    pub(crate) async fn answer_agent(&self, request: AnswerRequest) -> Result<(), RpcError> {
        if !request.terminal.valid() {
            return Err(RpcError {
                code: Code::InvalidRequest,
                message: "invalid agent terminal".into(),
            });
        }
        let (ask, answer) = (request.ask, request.answer);
        let trust = self.clone();
        let (answering, works_on) = self
            .process_work(move |inner, state| {
                let terminal = request.terminal;
                let entry =
                    prompts::live_agent(inner, state, &terminal.session, Some(terminal.terminal))?;
                let agent = entry.agent.as_mut().expect("verified agent session");
                if agent.ask().is_none_or(|open| open.id != ask) {
                    return Err(refused(
                        "The agent does not ask this any more, or it is being answered in its terminal.",
                    ));
                }
                let definition = agent.activity.provider().definition();
                agent.answering = true;
                inner.agent_changes.send_replace(());
                let answering = Answering {
                    trust,
                    id: TrustedProcessId(terminal.terminal),
                    session: terminal.session,
                    ask,
                };
                Ok::<_, RpcError>((answering, definition.continues_after_denial))
            })
            .await
            .map_err(prompts::worker_error)??;
        // A client that goes away leaves no answer half typed.
        let (tell, told) = tokio::sync::oneshot::channel();
        self.spawn_until_stopped(async move {
            let _ = tell.send(answering.run(answer, works_on).await);
        });
        told.await
            .unwrap_or_else(|_| Err(refused("agent terminal is unavailable")))
    }
}

#[cfg(test)]
mod tests {
    use super::is_typed;

    #[test]
    fn what_a_terminal_sends_by_itself_is_not_typed() {
        for sent in [
            "\x1b[I",
            "\x1b[O",
            "\x1b[<35;10;5M",
            "\x1b[<65;10;5M",
            "\x1b[?1;2c",
            "\x1b]11;rgb:0000/0000/0000\x1b\\",
            "\x1b[I\x1b[O",
        ] {
            assert!(!is_typed(sent.as_bytes()), "{sent:?}");
        }
        for typed in [
            "a",
            "\r",
            "\x1b",
            "\x1b[B",
            "\x1b[<0;10;5M",
            "\x1b[I\r",
            "\x1b\x1b",
        ] {
            assert!(is_typed(typed.as_bytes()), "{typed:?}");
        }
    }
}
