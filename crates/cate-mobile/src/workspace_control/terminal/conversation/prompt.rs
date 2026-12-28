use cate_client::AgentPromptConnection;
use cate_protocol::{
    Message, Reply, RpcErrorCode,
    agent_rpc::{
        self as rpc, MAX_QUEUED_PROMPTS, PromptAction, PromptState, QueuedPrompt, valid_prompt_text,
    },
    external_api::TerminalResource,
};
use std::time::Duration;
use tokio::time::Instant;

const BUSY_READ_BACKOFF_MS: [u64; 5] = [100, 200, 400, 800, 1000];

pub enum MobileTerminalConversationPromptState {
    Loading,
    Ready,
    Full,
    Unavailable,
    Failed,
}

#[derive(Clone, Copy)]
pub enum MobileTerminalConversationPromptPhase {
    Pending,
    Accepted { prompt_id: u64 },
    Rejected,
    Unknown,
}

pub struct MobileTerminalConversationPromptReceipt {
    pub id: u64,
    pub phase: MobileTerminalConversationPromptPhase,
}

pub struct MobileTerminalConversationPromptSnapshot {
    pub generation: Option<u64>,
    pub queue_revision: Option<u64>,
    pub prompts: Vec<QueuedPrompt>,
    pub can_submit: bool,
    pub can_edit: bool,
    pub can_withdraw: bool,
    pub can_refresh: bool,
    pub state: MobileTerminalConversationPromptState,
    pub submission: Option<MobileTerminalConversationPromptReceipt>,
}

enum Submission {
    Pending {
        id: u64,
        revision: u64,
        action: PromptAction,
    },
    Finished(MobileTerminalConversationPromptReceipt),
}

#[derive(Default)]
pub(super) struct MobileConversationPrompt {
    connection: AgentPromptConnection,
    generation: Option<u64>,
    next: u64,
    submission: Option<Submission>,
    pending_read: Option<u64>,
    busy_reads: usize,
    read_retry: Option<Instant>,
}

impl MobileConversationPrompt {
    pub(super) fn select(&mut self, source: Option<(&TerminalResource, u64)>) {
        let generation = source.map(|(_, generation)| generation);
        let target = source.map(|(target, _)| target);
        if self.generation == generation && self.connection.target() == target {
            return;
        }
        // A new provider conversation can keep the same terminal and queue
        // revision. Retire the previous observer before selecting that resource.
        self.connection.select(None);
        self.connection.select(target.cloned());
        self.generation = generation;
        self.submission = None;
        self.pending_read = None;
        self.reset_read_retry();
    }

    pub(super) fn snapshot(&self) -> MobileTerminalConversationPromptSnapshot {
        use MobileTerminalConversationPromptState as State;
        let queue = self.connection.queue();
        let state = match self.connection.error() {
            Some(RpcErrorCode::ResourceExhausted) if self.read_retry.is_some() => State::Loading,
            Some(
                RpcErrorCode::Gone | RpcErrorCode::Unauthorized | RpcErrorCode::MethodNotFound,
            ) => State::Unavailable,
            Some(_) => State::Failed,
            None if queue.is_none() => State::Loading,
            None if queue.is_some_and(|queue| queue.prompts.len() == MAX_QUEUED_PROMPTS) => {
                State::Full
            }
            None => State::Ready,
        };
        let submission = self.submission.as_ref().map(|submission| {
            let (id, phase) = match submission {
                Submission::Pending { id, .. } => {
                    (*id, MobileTerminalConversationPromptPhase::Pending)
                }
                Submission::Finished(receipt) => (receipt.id, receipt.phase),
            };
            MobileTerminalConversationPromptReceipt { id, phase }
        });
        let can_change = matches!(state, State::Ready | State::Full) && !self.submission_locked();
        MobileTerminalConversationPromptSnapshot {
            generation: self.generation,
            queue_revision: queue.map(|queue| queue.revision),
            prompts: queue.map_or_else(Vec::new, |queue| queue.prompts.clone()),
            can_submit: matches!(state, State::Ready) && can_change,
            can_edit: can_change
                && queue.is_some_and(|queue| {
                    queue
                        .prompts
                        .iter()
                        .any(|item| item.state == PromptState::Queued)
                }),
            can_withdraw: can_change
                && queue.is_some_and(|queue| {
                    queue
                        .prompts
                        .iter()
                        .any(|item| matches!(item.state, PromptState::Queued | PromptState::Failed))
                }),
            can_refresh: self.read_retry.is_none() && self.connection.error().is_some(),
            state,
            submission,
        }
    }

    fn submission_locked(&self) -> bool {
        matches!(
            self.submission,
            Some(
                Submission::Pending { .. }
                    | Submission::Finished(MobileTerminalConversationPromptReceipt {
                        phase: MobileTerminalConversationPromptPhase::Unknown,
                        ..
                    })
            )
        )
    }

    pub(super) fn submit(&mut self, generation: u64, revision: u64, text: String) -> Option<u64> {
        if !valid_prompt_text(&text) {
            return None;
        }
        self.change(
            generation,
            revision,
            PromptAction::Enqueue { text, now: false },
        )
    }

    pub(super) fn withdraw(
        &mut self,
        generation: u64,
        revision: u64,
        prompt_id: u64,
    ) -> Option<u64> {
        self.change(
            generation,
            revision,
            PromptAction::Withdraw { id: prompt_id },
        )
    }

    pub(super) fn edit(
        &mut self,
        generation: u64,
        revision: u64,
        prompt_id: u64,
        text: String,
    ) -> Option<u64> {
        self.change(
            generation,
            revision,
            PromptAction::Edit {
                id: prompt_id,
                text,
            },
        )
    }

    fn change(&mut self, generation: u64, revision: u64, action: PromptAction) -> Option<u64> {
        if self.generation != Some(generation) || self.submission_locked() {
            return None;
        }
        let id = self.next.checked_add(1)?;
        let target = self.connection.target()?.clone();
        if !self.connection.change(&target, revision, action.clone()) {
            return None;
        }
        self.next = id;
        self.submission = Some(Submission::Pending {
            id,
            revision,
            action,
        });
        self.pending_read = None;
        Some(id)
    }

    pub(super) fn refresh(&mut self) -> bool {
        if self.connection.error().is_none() || self.read_retry.is_some() {
            return false;
        }
        self.reset_read_retry();
        self.connection.retry();
        true
    }

    pub(super) fn retry_at(&mut self, now: Instant) -> Option<Instant> {
        if self.read_retry.is_some_and(|at| now >= at) {
            self.read_retry = None;
            self.connection.retry();
        }
        self.read_retry
    }

    fn reset_read_retry(&mut self) {
        self.busy_reads = 0;
        self.read_retry = None;
    }

    pub(super) fn requests(&mut self) -> Vec<Message> {
        self.connection.observe();
        let requests: Vec<_> = std::iter::from_fn(|| self.connection.take_request()).collect();
        for message in &requests {
            if let Message::Request { id, method, .. } = message
                && matches!(
                    method.as_str(),
                    rpc::TERMINAL_PROMPTS | rpc::POLL_TERMINAL_PROMPTS
                )
            {
                self.pending_read = Some(*id);
            }
        }
        self.record_result();
        requests
    }

    pub(super) fn receive(&mut self, message: Message, now: Instant) {
        if let Message::Response { id, reply } = message {
            let read = self.pending_read == Some(id);
            let busy = matches!(&reply, Reply::Error(error) if error.code == RpcErrorCode::ResourceExhausted);
            self.connection.receive(id, reply);
            if read {
                self.pending_read = None;
                if busy && self.connection.error() == Some(RpcErrorCode::ResourceExhausted) {
                    if let Some(delay) = BUSY_READ_BACKOFF_MS.get(self.busy_reads) {
                        self.busy_reads += 1;
                        self.read_retry = Some(now + Duration::from_millis(*delay));
                    }
                } else {
                    self.reset_read_retry();
                }
            }
            self.record_result();
        }
    }

    pub(super) fn expire(&mut self, id: u64) {
        self.connection.expire(id);
        if self.pending_read == Some(id) {
            self.pending_read = None;
            self.reset_read_retry();
        }
        self.record_result();
    }

    fn record_result(&mut self) {
        use MobileTerminalConversationPromptPhase as Phase;
        let accepted = self.connection.take_accepted_change();
        let Some(Submission::Pending {
            id,
            revision,
            action,
        }) = &self.submission
        else {
            return;
        };
        let phase = if let Some(accepted) = accepted {
            let prompt_id = match action {
                PromptAction::Enqueue { .. } => revision.checked_add(1),
                PromptAction::Edit { id, .. } | PromptAction::Withdraw { id } => Some(*id),
                _ => None,
            };
            prompt_id
                .filter(|_| accepted.expected_revision == *revision && &accepted.action == action)
                .map_or(Phase::Unknown, |prompt_id| Phase::Accepted { prompt_id })
        } else if let Some(error) = self.connection.error() {
            match error {
                RpcErrorCode::InvalidRequest
                | RpcErrorCode::MethodNotFound
                | RpcErrorCode::Unauthorized
                | RpcErrorCode::Gone
                | RpcErrorCode::Conflict
                | RpcErrorCode::ResourceExhausted => Phase::Rejected,
                _ => Phase::Unknown,
            }
        } else {
            return;
        };
        self.submission = Some(Submission::Finished(
            MobileTerminalConversationPromptReceipt { id: *id, phase },
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::{EpochId, PanelId};
    use cate_protocol::{
        RpcError, RpcMethod,
        agent_rpc::{
            self as rpc, MAX_PROMPT_BYTES, PromptState, QueuedPrompt, TerminalPromptQueue,
        },
        terminal_rpc::SessionId,
    };

    mod phase2_mobile_agent_prompt_errors;

    fn target() -> TerminalResource {
        TerminalResource {
            session: SessionId {
                epoch: EpochId::new("mobile-prompt").unwrap(),
                panel: PanelId::new("agent").unwrap(),
                generation: 2,
            },
            terminal: 7,
        }
    }

    fn requests(prompt: &mut MobileConversationPrompt) -> (u64, String, serde_json::Value) {
        let requests: [Message; 1] = prompt
            .requests()
            .into_iter()
            .filter(|message| matches!(message, Message::Request { .. }))
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        let [Message::Request { id, method, params }] = requests else {
            panic!("expected one prompt queue request");
        };
        (id, method, params)
    }

    fn read_queue(prompt: &mut MobileConversationPrompt, queue: &TerminalPromptQueue) {
        let (id, method, params) = requests(prompt);
        assert_eq!(method, rpc::TERMINAL_PROMPTS);
        assert_eq!(
            rpc::TerminalPrompts::decode_params(params).unwrap(),
            queue.terminal
        );
        prompt.receive(
            Message::Response {
                id,
                reply: rpc::TerminalPrompts::reply(queue).unwrap(),
            },
            Instant::now(),
        );
    }

    fn empty_queue(target: &TerminalResource, revision: u64) -> TerminalPromptQueue {
        TerminalPromptQueue {
            terminal: target.clone(),
            revision,
            prompts: Vec::new(),
            text_files: false,
            attachment_checkout: None,
        }
    }

    fn busy(id: u64) -> Message {
        Message::Response {
            id,
            reply: Reply::Error(RpcError {
                code: RpcErrorCode::ResourceExhausted,
                message: "fixture worker busy".into(),
            }),
        }
    }

    #[test]
    fn full_prompt_queue_withdraws_only_the_confirmed_item_at_the_observed_revision() {
        use MobileTerminalConversationPromptPhase::{Accepted, Pending};
        let terminal = target();
        let mut prompt = MobileConversationPrompt::default();
        prompt.select(Some((&terminal, 7)));
        let mut queue = empty_queue(&terminal, MAX_QUEUED_PROMPTS as u64);
        queue.prompts = (1..=queue.revision)
            .map(|id| QueuedPrompt {
                id,
                text: format!("Prompt {id}"),
                state: match id {
                    1 => PromptState::Sending,
                    2 => PromptState::Failed,
                    _ => PromptState::Queued,
                },
                files: 0,
                paths: Vec::new(),
                now: false,
            })
            .collect();
        read_queue(&mut prompt, &queue);
        let original = prompt.snapshot();
        assert!(original.prompts == queue.prompts);
        assert!(!original.can_submit && original.can_withdraw);
        assert!(prompt.withdraw(6, queue.revision, 2).is_none());
        assert!(prompt.withdraw(7, queue.revision - 1, 2).is_none());
        assert!(prompt.withdraw(7, queue.revision, 1).is_none());
        let receipt = prompt.withdraw(7, queue.revision, 2).unwrap();
        assert!(prompt.withdraw(7, queue.revision, 3).is_none());
        let pending = prompt.snapshot();
        assert!(pending.prompts == queue.prompts && !pending.can_withdraw);
        assert!(matches!(pending.submission.unwrap().phase, Pending));
        let (wire, method, params) = requests(&mut prompt);
        assert_eq!(method, rpc::CHANGE_TERMINAL_PROMPT);
        let change = rpc::ChangeTerminalPrompt::decode_params(params).unwrap();
        assert_eq!(change.terminal, terminal);
        assert_eq!(change.expected_revision, queue.revision);
        assert!(matches!(change.action, PromptAction::Withdraw { id: 2 }));
        queue.revision += 1;
        queue.prompts.remove(1);
        prompt.receive(
            Message::Response {
                id: wire,
                reply: rpc::ChangeTerminalPrompt::reply(&queue).unwrap(),
            },
            Instant::now(),
        );
        let confirmed = prompt.snapshot();
        assert!(confirmed.prompts == queue.prompts);
        assert!(confirmed.can_submit && confirmed.can_withdraw);
        let acknowledged = confirmed.submission.unwrap();
        assert_eq!(acknowledged.id, receipt);
        assert!(matches!(acknowledged.phase, Accepted { prompt_id: 2 }));
    }

    #[test]
    fn editing_a_queued_prompt_requires_its_observation_and_keeps_its_identity() {
        use MobileTerminalConversationPromptPhase::{Accepted, Pending};
        let terminal = target();
        let mut prompt = MobileConversationPrompt::default();
        prompt.select(Some((&terminal, 7)));
        let mut queue = empty_queue(&terminal, 8);
        queue.text_files = true;
        queue.prompts = [
            PromptState::Queued,
            PromptState::Sending,
            PromptState::Failed,
        ]
        .into_iter()
        .enumerate()
        .map(|(index, state)| QueuedPrompt {
            id: index as u64 + 1,
            text: format!("Prompt {index}"),
            state,
            files: 1,
            paths: Vec::new(),
            now: false,
        })
        .collect();
        read_queue(&mut prompt, &queue);
        let edited = "  Edited café\nretain exact bytes\t ".to_string();
        assert!(prompt.snapshot().can_edit);
        assert!(prompt.edit(6, 8, 1, edited.clone()).is_none());
        assert!(prompt.edit(7, 7, 1, edited.clone()).is_none());
        assert!(prompt.edit(7, 8, 1, "  ".into()).is_none());
        assert!(prompt.edit(7, 8, 2, edited.clone()).is_none());
        assert!(prompt.edit(7, 8, 3, edited.clone()).is_none());
        let receipt = prompt.edit(7, 8, 1, edited.clone()).unwrap();
        let pending = prompt.snapshot();
        assert!(!pending.can_edit && pending.prompts == queue.prompts);
        assert!(matches!(pending.submission.unwrap().phase, Pending));
        assert!(prompt.withdraw(7, 8, 1).is_none());
        let (wire, method, params) = requests(&mut prompt);
        assert_eq!(method, rpc::CHANGE_TERMINAL_PROMPT);
        let change = rpc::ChangeTerminalPrompt::decode_params(params).unwrap();
        assert_eq!(change.terminal, terminal);
        assert_eq!(change.expected_revision, 8);
        assert!(
            change.action
                == PromptAction::Edit {
                    id: 1,
                    text: edited.clone()
                }
        );
        queue.revision = 9;
        queue.prompts[0].text = edited;
        prompt.receive(
            Message::Response {
                id: wire,
                reply: rpc::ChangeTerminalPrompt::reply(&queue).unwrap(),
            },
            Instant::now(),
        );
        let confirmed = prompt.snapshot();
        assert!(confirmed.prompts == queue.prompts);
        let acknowledged = confirmed.submission.unwrap();
        assert_eq!(acknowledged.id, receipt);
        assert!(matches!(acknowledged.phase, Accepted { prompt_id: 1 }));
    }

    #[test]
    fn backs_off_busy_prompt_reads_and_polls_without_replaying_mutations() {
        use MobileTerminalConversationPromptPhase::Rejected;
        use MobileTerminalConversationPromptState::Loading;
        let terminal = target();
        let mut prompt = MobileConversationPrompt::default();
        let now = Instant::now();
        prompt.select(Some((&terminal, 9)));
        let (initial, method, _) = requests(&mut prompt);
        assert_eq!(method, rpc::TERMINAL_PROMPTS);
        prompt.receive(busy(initial), now);
        let wake = now + Duration::from_millis(100);
        assert!(matches!(prompt.snapshot().state, Loading));
        assert!(!prompt.snapshot().can_refresh);
        assert_eq!(prompt.retry_at(now), Some(wake));
        assert!(prompt.requests().is_empty());
        prompt.receive(busy(initial), now + Duration::from_millis(50));
        assert_eq!(prompt.retry_at(now), Some(wake));
        assert_eq!(prompt.retry_at(wake), None);
        read_queue(&mut prompt, &empty_queue(&terminal, 3));

        let (poll, method, _) = requests(&mut prompt);
        assert_eq!(method, rpc::POLL_TERMINAL_PROMPTS);
        prompt.receive(busy(poll), wake);
        assert_eq!(
            prompt.retry_at(wake),
            Some(wake + Duration::from_millis(100))
        );
        prompt.retry_at(wake + Duration::from_millis(100));
        read_queue(&mut prompt, &empty_queue(&terminal, 3));

        let submission = prompt.submit(9, 3, "Only once".into()).unwrap();
        let (mutation, method, _) = requests(&mut prompt);
        assert_eq!(method, rpc::CHANGE_TERMINAL_PROMPT);
        prompt.receive(busy(mutation), wake);
        assert_eq!(prompt.retry_at(wake), None);
        assert!(prompt.requests().is_empty());
        assert!(matches!(prompt.snapshot().submission,
            Some(receipt) if receipt.id == submission && matches!(receipt.phase, Rejected)
        ));
    }

    #[test]
    fn stops_busy_prompt_read_backoff_on_exhaustion_or_generation_change() {
        use MobileTerminalConversationPromptState::Failed;
        let terminal = target();
        let mut prompt = MobileConversationPrompt::default();
        let mut now = Instant::now();
        prompt.select(Some((&terminal, 9)));
        for delay in BUSY_READ_BACKOFF_MS {
            let (wire, method, _) = requests(&mut prompt);
            assert_eq!(method, rpc::TERMINAL_PROMPTS);
            prompt.receive(busy(wire), now);
            let wake = now + Duration::from_millis(delay);
            assert_eq!(prompt.retry_at(now), Some(wake));
            now = wake;
            prompt.retry_at(now);
        }
        let (last, _, _) = requests(&mut prompt);
        prompt.receive(busy(last), now);
        assert_eq!(prompt.retry_at(now), None);
        assert!(matches!(prompt.snapshot().state, Failed));
        assert!(prompt.snapshot().can_refresh);
        assert!(prompt.refresh());
        let (wire, _, _) = requests(&mut prompt);
        prompt.receive(busy(wire), now);
        assert!(prompt.retry_at(now).is_some());
        prompt.select(Some((&terminal, 10)));
        assert_eq!(prompt.retry_at(now), None);
        read_queue(&mut prompt, &empty_queue(&terminal, 4));
        assert!(prompt.snapshot().can_submit);
    }

    #[test]
    fn prompt_submission_acknowledges_only_the_exact_queued_text_and_revision() {
        use MobileTerminalConversationPromptPhase::{Accepted, Pending, Rejected};
        let terminal = target();
        let mut prompt = MobileConversationPrompt::default();
        assert!(prompt.submit(3, 9, "Early".into()).is_none());
        prompt.select(Some((&terminal, 3)));
        read_queue(&mut prompt, &empty_queue(&terminal, 9));
        assert!(prompt.snapshot().can_submit);
        assert!(prompt.submit(2, 9, "Stale generation".into()).is_none());
        assert!(prompt.submit(3, 8, "Stale queue".into()).is_none());
        assert!(prompt.submit(3, 9, " \t\n".into()).is_none());
        assert!(
            prompt
                .submit(3, 9, "a".repeat(MAX_PROMPT_BYTES + 1))
                .is_none()
        );
        assert!(prompt.submit(3, 9, "control\x1b".into()).is_none());
        let text = "  café\nλ  ";
        let id = prompt.submit(3, 9, text.into()).unwrap();
        assert!(prompt.submit(3, 9, text.into()).is_none());
        assert!(
            matches!(prompt.snapshot().submission, Some(receipt) if receipt.id == id && matches!(receipt.phase, Pending))
        );
        let (wire, method, params) = requests(&mut prompt);
        assert_eq!(method, rpc::CHANGE_TERMINAL_PROMPT);
        let change = rpc::ChangeTerminalPrompt::decode_params(params).unwrap();
        assert_eq!(change.terminal, terminal);
        assert_eq!(change.expected_revision, 9);
        assert!(
            matches!(change.action, PromptAction::Enqueue { text: sent, now: false } if sent == text)
        );
        let mut queued = empty_queue(&terminal, 10);
        queued.prompts.push(QueuedPrompt {
            id: 10,
            text: text.into(),
            state: PromptState::Queued,
            files: 0,
            paths: Vec::new(),
            now: false,
        });
        prompt.receive(
            Message::Response {
                id: wire,
                reply: rpc::ChangeTerminalPrompt::reply(&queued).unwrap(),
            },
            Instant::now(),
        );
        assert!(matches!(prompt.snapshot().submission,
            Some(receipt) if receipt.id == id && matches!(receipt.phase, Accepted { prompt_id: 10 })
        ));
        assert!(prompt.submit(3, 9, text.into()).is_none());
        let id = prompt.submit(3, 10, "Next".into()).unwrap();
        let (wire, _, _) = requests(&mut prompt);
        prompt.receive(
            Message::Response {
                id: wire,
                reply: Reply::Error(RpcError {
                    code: RpcErrorCode::Conflict,
                    message: "fixture".into(),
                }),
            },
            Instant::now(),
        );
        assert!(
            matches!(prompt.snapshot().submission, Some(receipt) if receipt.id == id && matches!(receipt.phase, Rejected))
        );
        assert!(!prompt.snapshot().can_submit);
        assert!(prompt.refresh());
        read_queue(&mut prompt, &queued);
        assert!(prompt.snapshot().can_submit);
    }

    #[test]
    fn unknown_prompt_is_never_replayed_and_generation_retires_its_receipt() {
        use MobileTerminalConversationPromptPhase::Unknown;
        let terminal = target();
        let mut prompt = MobileConversationPrompt::default();
        prompt.select(Some((&terminal, 8)));
        read_queue(&mut prompt, &empty_queue(&terminal, 9));
        let id = prompt.submit(8, 9, "Possibly queued".into()).unwrap();
        let (wire, _, _) = requests(&mut prompt);
        prompt.expire(wire);
        assert!(
            matches!(prompt.snapshot().submission, Some(receipt) if receipt.id == id && matches!(receipt.phase, Unknown))
        );
        assert!(prompt.refresh());
        read_queue(&mut prompt, &empty_queue(&terminal, 10));
        assert!(!prompt.snapshot().can_submit);
        assert!(prompt.submit(8, 10, "Possibly queued".into()).is_none());

        let (old_poll, method, _) = requests(&mut prompt);
        assert_eq!(method, rpc::POLL_TERMINAL_PROMPTS);
        prompt.select(Some((&terminal, 9)));
        prompt.receive(
            Message::Response {
                id: old_poll,
                reply: rpc::PollTerminalPrompts::reply(&empty_queue(&terminal, 11)).unwrap(),
            },
            Instant::now(),
        );
        let fresh = prompt.snapshot();
        assert_eq!(fresh.generation, Some(9));
        assert!(fresh.submission.is_none() && fresh.queue_revision.is_none());
        read_queue(&mut prompt, &empty_queue(&terminal, 10));
        assert!(prompt.submit(8, 10, "Old generation".into()).is_none());
        assert!(prompt.submit(9, 10, "New generation".into()).is_some());
        prompt.select(None);
        assert!(prompt.snapshot().submission.is_none());
        assert!(prompt.requests().is_empty());
    }
}
