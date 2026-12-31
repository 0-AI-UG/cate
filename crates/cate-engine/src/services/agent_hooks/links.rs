//! What Cate wants from an agent whose Cate code runs inside its CLI: that code
//! waits here, over the endpoint, for the next prompt or interrupt, and beside
//! that for the answer to each thing it asks. A command goes only to a side
//! that waits right now, so none is taken later than meant or twice.

use cate_model::AgentAnswer;
use rustix::{
    io::Errno,
    process::{Pid, test_kill_process},
};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    sync::{Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};
use tokio::sync::oneshot;

/// How long one side waits at a time: below what any HTTP client gives up at.
const WAIT: Duration = Duration::from_secs(25);
/// An agent that is there comes back for the next command long before.
pub(crate) const TAKEN: Duration = Duration::from_secs(3);
const LOOK: Duration = Duration::from_millis(25);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "lowercase",
    rename_all_fields = "camelCase"
)]
pub(crate) enum Command {
    /// For the conversation `session_id`, as Cate shows it.
    Prompt {
        text: String,
        session_id: String,
    },
    Interrupt {
        #[serde(skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
    },
    Answer {
        answer: AgentAnswer,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Next {
    Command(Command),
    /// Another waits in its place.
    Over,
    Nothing,
}

/// A terminal and what is asked there; nothing asked: prompts and interrupts.
type Side = (u64, String);

#[derive(Default)]
struct Waiting {
    turn: u64,
    sides: BTreeMap<Side, Waits>,
}

struct Waits {
    turn: u64,
    tell: oneshot::Sender<Next>,
    /// The CLI's process, when it says so.
    pid: Option<u32>,
}

/// Whether the process still runs, also one that is not ours.
fn runs(pid: u32) -> bool {
    let pid = i32::try_from(pid).ok().filter(|pid| *pid > 1);
    pid.and_then(Pid::from_raw)
        .is_some_and(|pid| test_kill_process(pid) != Err(Errno::SRCH))
}

#[derive(Default)]
pub(crate) struct Links(Mutex<Waiting>);

/// Nobody waits any more, also when the CLI hung up.
struct Left<'a>(&'a Links, Side, u64);

impl Drop for Left<'_> {
    fn drop(&mut self) {
        let mut waiting = self.0.waiting();
        if waiting
            .sides
            .get(&self.1)
            .is_some_and(|waits| waits.turn == self.2)
        {
            waiting.sides.remove(&self.1);
        }
    }
}

impl Links {
    fn waiting(&self) -> MutexGuard<'_, Waiting> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The next command, of what `ask` asks when given, for the CLI `pid`.
    pub(super) async fn next(&self, terminal: u64, ask: Option<&str>, pid: Option<u32>) -> Next {
        let side = (terminal, ask.unwrap_or_default().to_owned());
        let (tell, told) = oneshot::channel();
        let turn = {
            let mut waiting = self.waiting();
            waiting.turn += 1;
            let turn = waiting.turn;
            let waits = Waits { turn, tell, pid };
            if let Some(before) = waiting.sides.insert(side.clone(), waits) {
                let _ = before.tell.send(Next::Over);
            }
            turn
        };
        let _left = Left(self, side, turn);
        match tokio::time::timeout(WAIT, told).await {
            Ok(Ok(next)) => next,
            _ => Next::Nothing,
        }
    }

    /// Hands it to who waits right now; false when nobody does. A CLI that quit
    /// may seem to wait a moment longer, and would take the command with it.
    pub(crate) fn hand(&self, terminal: u64, ask: Option<&str>, command: Command) -> bool {
        let ask = ask.unwrap_or_default();
        let side = (terminal, ask.to_owned());
        let pid = self.waiting().sides.get(&side).and_then(|side| side.pid);
        pid.is_none_or(runs) && self.tell(terminal, ask, Next::Command(command))
    }

    /// Hands it over once the agent comes for it; false when it did not.
    pub(crate) async fn give(&self, terminal: u64, ask: Option<&str>, command: Command) -> bool {
        let end = Instant::now() + TAKEN;
        while !self.hand(terminal, ask, command.clone()) {
            if Instant::now() >= end {
                return false;
            }
            tokio::time::sleep(LOOK).await;
        }
        true
    }

    fn tell(&self, terminal: u64, ask: &str, next: Next) -> bool {
        let side = self.waiting().sides.remove(&(terminal, ask.to_owned()));
        side.is_some_and(|side| side.tell.send(next).is_ok())
    }

    /// Nothing is asked under this id any more.
    pub(crate) fn settled(&self, terminal: u64, ask: &str) {
        self.tell(terminal, ask, Next::Nothing);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn wait(links: &Arc<Links>, ask: Option<&'static str>) -> tokio::task::JoinHandle<Next> {
        let links = links.clone();
        tokio::spawn(async move { links.next(7, ask, None).await })
    }

    #[tokio::test]
    async fn a_command_goes_to_who_waits_for_it_and_only_once() {
        let links = Arc::new(Links::default());
        let stop = || Command::Interrupt { session_id: None };
        assert!(!links.hand(7, None, stop()));
        let (main, asked) = (wait(&links, None), wait(&links, Some("ask")));
        let answer = Command::Answer {
            answer: AgentAnswer::Deny,
        };
        assert!(links.give(7, Some("ask"), answer.clone()).await);
        assert_eq!(asked.await.unwrap(), Next::Command(answer));
        assert!(links.give(7, None, stop()).await);
        assert_eq!(main.await.unwrap(), Next::Command(stop()));
        assert!(!links.hand(7, None, stop()));
    }

    #[tokio::test]
    async fn a_cli_that_quit_takes_no_command_along() {
        let links = Arc::new(Links::default());
        let stop = || Command::Interrupt { session_id: None };
        let mut gone = std::process::Command::new("true").spawn().unwrap();
        gone.wait().unwrap();
        for (pid, handed) in [(gone.id(), false), (std::process::id(), true)] {
            let waits = links.clone();
            let waits = tokio::spawn(async move { waits.next(7, None, Some(pid)).await });
            while links.waiting().sides.is_empty() {
                tokio::task::yield_now().await;
            }
            assert_eq!(links.hand(7, None, stop()), handed);
            links.settled(7, "");
            let next = if handed {
                Next::Command(stop())
            } else {
                Next::Nothing
            };
            assert_eq!(waits.await.unwrap(), next);
        }
    }

    #[tokio::test]
    async fn another_that_waits_ends_the_first_and_what_is_settled_ends_too() {
        let links = Arc::new(Links::default());
        let first = wait(&links, Some("ask"));
        while links.waiting().sides.is_empty() {
            tokio::task::yield_now().await;
        }
        let second = wait(&links, Some("ask"));
        assert_eq!(first.await.unwrap(), Next::Over);
        links.settled(7, "ask");
        assert_eq!(second.await.unwrap(), Next::Nothing);
    }

    #[test]
    fn commands_are_said_as_the_clis_read_them() {
        let said = |command: &Command| serde_json::to_value(command).unwrap();
        assert_eq!(
            said(&Command::Prompt {
                text: "go".into(),
                session_id: "s".into()
            }),
            serde_json::json!({"kind": "prompt", "text": "go", "sessionId": "s"})
        );
        assert_eq!(
            said(&Command::Answer {
                answer: AgentAnswer::Allow { always: true }
            }),
            serde_json::json!({"kind": "answer", "answer": {"kind": "allow", "always": true}})
        );
        assert_eq!(
            said(&Command::Interrupt { session_id: None }),
            serde_json::json!({"kind": "interrupt"})
        );
    }
}
