//! What Cate wants from an agent whose Cate code runs inside its CLI: that code
//! waits here, over the endpoint, for the next prompt or interrupt, and beside
//! that for the answer to each thing it asks. A command goes only to a side
//! that waits right now, so none is taken later than meant or twice.

use cate_model::AgentAnswer;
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
    sides: BTreeMap<Side, (u64, oneshot::Sender<Next>)>,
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
            .is_some_and(|(turn, _)| *turn == self.2)
        {
            waiting.sides.remove(&self.1);
        }
    }
}

impl Links {
    fn waiting(&self) -> MutexGuard<'_, Waiting> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The next command, of what `ask` asks when given.
    pub(super) async fn next(&self, terminal: u64, ask: Option<&str>) -> Next {
        let side = (terminal, ask.unwrap_or_default().to_owned());
        let (tell, told) = oneshot::channel();
        let turn = {
            let mut waiting = self.waiting();
            waiting.turn += 1;
            let turn = waiting.turn;
            if let Some((_, before)) = waiting.sides.insert(side.clone(), (turn, tell)) {
                let _ = before.send(Next::Over);
            }
            turn
        };
        let _left = Left(self, side, turn);
        match tokio::time::timeout(WAIT, told).await {
            Ok(Ok(next)) => next,
            _ => Next::Nothing,
        }
    }

    /// Hands it to who waits right now; false when nobody does.
    pub(crate) fn hand(&self, terminal: u64, ask: Option<&str>, command: Command) -> bool {
        self.tell(terminal, ask.unwrap_or_default(), Next::Command(command))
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
        side.is_some_and(|(_, side)| side.send(next).is_ok())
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
        tokio::spawn(async move { links.next(7, ask).await })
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
