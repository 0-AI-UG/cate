//! Agents that wait for the person, from the runtime's live activity. Legacy
//! mobile answered a permission in the panel the agent runs in, one tap away;
//! this owner tells the app which panels those are. A new attachment or epoch
//! reads afresh, then follows `agent.pollActivity`.

use cate_model::{AgentStatus, EpochId, PanelId};
use cate_protocol::{
    Message, Reply, RpcMethod,
    agent_rpc::{Activity, ActivityCursor, ActivityEntry, ActivitySnapshot, PollActivity},
};
use std::{io, time::Duration};
use tokio::time::Instant;

const RETRY_DELAY: Duration = Duration::from_secs(1);

/// An agent waiting in one panel's terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MobileAgentAttention {
    pub panel: PanelId,
    pub agent: &'static str,
    /// It asks to approve a tool; otherwise it finished its turn.
    pub needs_permission: bool,
}

#[derive(Default)]
pub(super) struct MobileAttention {
    epoch: Option<EpochId>,
    cursor: Option<ActivityCursor>,
    entries: Vec<ActivityEntry>,
    completed: Vec<u64>,
    pending: Option<u64>,
    cancel: Option<u64>,
    next: u64,
    retry_at: Option<Instant>,
}

impl MobileAttention {
    /// Follows the ready workspace's epoch; forgets everything otherwise.
    pub(super) fn watch(&mut self, epoch: Option<EpochId>) {
        if self.epoch == epoch {
            return;
        }
        let cancel = self.pending.or(self.cancel);
        *self = Self {
            epoch,
            cancel,
            next: self.next,
            ..Self::default()
        };
    }

    pub(super) fn waiting(&self) -> Vec<MobileAgentAttention> {
        if self.cursor.is_none() {
            return Vec::new();
        }
        self.entries
            .iter()
            .filter_map(|entry| {
                let needs_permission = entry.status == AgentStatus::AwaitingApproval;
                let finished =
                    entry.status == AgentStatus::Idle && self.completed.contains(&entry.terminal);
                (needs_permission || finished).then(|| MobileAgentAttention {
                    panel: entry.session.panel.clone(),
                    agent: entry.provider.definition().display_name,
                    needs_permission,
                })
            })
            .collect()
    }

    pub(super) fn take_request(&mut self, now: Instant) -> io::Result<Option<Message>> {
        if let Some(id) = self.cancel.take() {
            return Ok(Some(Message::Cancel { id }));
        }
        if self.epoch.is_none()
            || self.pending.is_some()
            || self.retry_at.is_some_and(|at| at > now)
        {
            return Ok(None);
        }
        self.retry_at = None;
        let id = self
            .next
            .checked_add(1)
            .ok_or_else(|| io::Error::other("mobile attention request IDs exhausted"))?;
        let message = match &self.cursor {
            Some(cursor) => PollActivity::request(id, cursor),
            None => Activity::request(id, &()),
        }
        .map_err(io::Error::other)?;
        self.next = id;
        self.pending = Some(id);
        Ok(Some(message))
    }

    pub(super) fn receive(&mut self, message: Message, now: Instant) {
        let Message::Response { id, reply } = message else {
            return;
        };
        if self.pending != Some(id) {
            return;
        }
        self.pending = None;
        let snapshot = match reply {
            // Both methods answer the same snapshot shape.
            Reply::Ok(value) => Activity::decode_output(value).ok(),
            Reply::Error(_) => None,
        };
        match snapshot.filter(|snapshot| self.current(snapshot)) {
            Some(snapshot) => {
                self.completed = snapshot
                    .turn_completions
                    .iter()
                    .map(|completion| completion.terminal.terminal)
                    .collect();
                self.entries = snapshot.entries;
                self.cursor = Some(snapshot.cursor);
            }
            None => self.retry(now),
        }
    }

    fn current(&self, snapshot: &ActivitySnapshot) -> bool {
        snapshot.valid()
            && self.epoch.as_ref() == Some(&snapshot.cursor.epoch)
            && self
                .cursor
                .as_ref()
                .is_none_or(|cursor| cursor.revision <= snapshot.cursor.revision)
    }

    fn retry(&mut self, now: Instant) {
        self.cursor = None;
        self.entries.clear();
        self.completed.clear();
        self.retry_at = Some(now + RETRY_DELAY);
    }

    pub(super) fn expire(&mut self, id: u64, now: Instant) {
        if self.pending == Some(id) {
            self.pending = None;
            self.retry(now);
        }
    }

    pub(super) fn retry_at(&self, now: Instant) -> Option<Instant> {
        self.retry_at.filter(|at| *at > now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::AgentProvider;
    use cate_protocol::{
        RpcError, RpcErrorCode,
        agent_rpc::{ACTIVITY, AgentTurnCompletion, POLL_ACTIVITY},
        external_api::TerminalResource,
        terminal_rpc::SessionId,
    };

    fn epoch() -> EpochId {
        EpochId::new("attention-epoch").unwrap()
    }

    fn entry(panel: &str, terminal: u64, status: AgentStatus) -> ActivityEntry {
        ActivityEntry {
            session: SessionId {
                epoch: epoch(),
                panel: PanelId::new(panel).unwrap(),
                generation: 1,
            },
            terminal,
            provider: AgentProvider::ClaudeCode,
            status,
        }
    }

    fn request(attention: &mut MobileAttention, now: Instant) -> (u64, String) {
        match attention.take_request(now).unwrap() {
            Some(Message::Request { id, method, .. }) => (id, method),
            other => panic!("expected an activity request, got {other:?}"),
        }
    }

    #[test]
    fn lists_agents_awaiting_approval_or_a_finished_turn_and_follows_the_poll() {
        let now = Instant::now();
        let mut attention = MobileAttention::default();
        assert!(attention.take_request(now).unwrap().is_none());
        attention.watch(Some(epoch()));
        let (id, method) = request(&mut attention, now);
        assert_eq!(method, ACTIVITY);
        assert!(attention.take_request(now).unwrap().is_none());
        let working = entry("working", 1, AgentStatus::Running);
        let asking = entry("asking", 2, AgentStatus::AwaitingApproval);
        let done = entry("done", 3, AgentStatus::Idle);
        let snapshot = ActivitySnapshot {
            cursor: ActivityCursor {
                epoch: epoch(),
                revision: 4,
            },
            entries: vec![working.clone(), asking, done.clone()],
            turn_completions: vec![AgentTurnCompletion {
                terminal: TerminalResource {
                    session: done.session.clone(),
                    terminal: 3,
                },
                sequence: 1,
            }],
            permissions: Vec::new(),
            hooks_issues: Vec::new(),
            contexts: Vec::new(),
        };
        attention.receive(
            Message::Response {
                id,
                reply: Activity::reply(&snapshot).unwrap(),
            },
            now,
        );
        assert_eq!(
            attention.waiting(),
            vec![
                MobileAgentAttention {
                    panel: PanelId::new("asking").unwrap(),
                    agent: "Claude Code",
                    needs_permission: true,
                },
                MobileAgentAttention {
                    panel: PanelId::new("done").unwrap(),
                    agent: "Claude Code",
                    needs_permission: false,
                },
            ]
        );

        let Some(Message::Request { id, method, params }) = attention.take_request(now).unwrap()
        else {
            panic!("expected the activity poll");
        };
        assert_eq!(method, POLL_ACTIVITY);
        assert_eq!(
            PollActivity::decode_params(params).unwrap(),
            snapshot.cursor
        );
        let answered = ActivitySnapshot {
            cursor: ActivityCursor {
                epoch: epoch(),
                revision: 5,
            },
            entries: vec![working, entry("asking", 2, AgentStatus::Running)],
            turn_completions: Vec::new(),
            permissions: Vec::new(),
            hooks_issues: Vec::new(),
            contexts: Vec::new(),
        };
        attention.receive(
            Message::Response {
                id,
                reply: PollActivity::reply(&answered).unwrap(),
            },
            now,
        );
        assert!(attention.waiting().is_empty());
    }

    #[test]
    fn a_refused_read_or_another_epoch_clears_the_list_and_retries_from_a_fresh_read() {
        let now = Instant::now();
        let mut attention = MobileAttention::default();
        attention.watch(Some(epoch()));
        let (id, _) = request(&mut attention, now);
        let foreign = ActivitySnapshot {
            cursor: ActivityCursor {
                epoch: EpochId::new("other-epoch").unwrap(),
                revision: 1,
            },
            entries: Vec::new(),
            turn_completions: Vec::new(),
            permissions: Vec::new(),
            hooks_issues: Vec::new(),
            contexts: Vec::new(),
        };
        attention.receive(
            Message::Response {
                id,
                reply: Activity::reply(&foreign).unwrap(),
            },
            now,
        );
        assert!(attention.take_request(now).unwrap().is_none());
        let later = now + RETRY_DELAY;
        let (id, method) = request(&mut attention, later);
        assert_eq!(method, ACTIVITY);
        attention.receive(
            Message::Response {
                id,
                reply: Reply::Error(RpcError {
                    code: RpcErrorCode::Internal,
                    message: "fixture".into(),
                }),
            },
            later,
        );
        assert!(attention.waiting().is_empty());

        let (id, _) = request(&mut attention, later + RETRY_DELAY);
        attention.watch(None);
        assert_eq!(
            attention.take_request(later + RETRY_DELAY).unwrap(),
            Some(Message::Cancel { id })
        );
        assert!(
            attention
                .take_request(later + RETRY_DELAY)
                .unwrap()
                .is_none()
        );
    }
}
