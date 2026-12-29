use cate_client::AgentConversationConnection;
use cate_model::AgentStatus;
use cate_protocol::{
    Message, RpcErrorCode,
    agent_rpc::{ConversationMessage, ConversationSnapshot},
    external_api::TerminalResource,
};
mod interrupt;
use interrupt::MobileConversationInterrupt;
pub use interrupt::{
    MobileTerminalConversationInterruptPhase, MobileTerminalConversationInterruptReceipt,
};
mod prompt;
use prompt::MobileConversationPrompt;
pub use prompt::{
    MobileTerminalConversationPromptPhase, MobileTerminalConversationPromptReceipt,
    MobileTerminalConversationPromptSnapshot, MobileTerminalConversationPromptState,
};
use tokio::time::Instant;

pub enum MobileTerminalConversationState {
    Loading,
    Ready,
    Unavailable,
    Failed,
}

pub struct MobileTerminalConversationSnapshot {
    pub version: u64,
    pub generation: Option<u64>,
    pub title: Option<String>,
    pub state: MobileTerminalConversationState,
    pub messages: Option<Vec<ConversationMessage>>,
    pub older_message_count: u32,
    pub can_load_older: bool,
    pub loading_older: bool,
    pub history_limit_reached: bool,
    pub can_interrupt: bool,
    pub interrupt: Option<MobileTerminalConversationInterruptReceipt>,
}

#[derive(Default)]
pub(super) struct MobileTerminalConversation {
    connection: AgentConversationConnection,
    next: u64,
    receipt: Option<u64>,
    version: u64,
    prompt: MobileConversationPrompt,
    interrupt: MobileConversationInterrupt,
}

impl MobileTerminalConversation {
    pub(super) fn open(&mut self, target: TerminalResource) -> Option<u64> {
        if self.receipt.is_some() || !target.valid() {
            return None;
        }
        self.next = self.next.checked_add(1)?;
        self.receipt = Some(self.next);
        self.version = 0;
        self.connection.select(Some(target));
        self.record_change();
        self.receipt
    }

    pub(super) fn retire(&mut self) -> bool {
        if self.receipt.take().is_none() {
            return false;
        }
        self.connection.select(None);
        self.prompt.select(None);
        self.interrupt.observe(None, false);
        true
    }

    pub(super) fn connection_lost(&mut self) {
        self.receipt = None;
        self.connection = AgentConversationConnection::default();
        self.prompt = MobileConversationPrompt::default();
        self.interrupt = MobileConversationInterrupt::default();
    }

    pub(super) fn close(&mut self, receipt: u64) -> bool {
        self.receipt == Some(receipt) && self.retire()
    }

    pub(super) fn snapshot(
        &self,
        receipt: u64,
        after: Option<u64>,
    ) -> Option<MobileTerminalConversationSnapshot> {
        if self.receipt != Some(receipt) {
            return None;
        }
        let feed = self.connection.feed()?;
        let latest = feed.snapshot();
        let loading_older = self.connection.loading_older();
        let recent_count = latest
            .and_then(|snapshot| snapshot.page.as_ref())
            .map_or(0, |page| page.messages.len());
        let state = match self.connection.error() {
            Some(RpcErrorCode::Gone | RpcErrorCode::Unauthorized) => {
                MobileTerminalConversationState::Unavailable
            }
            Some(_) => MobileTerminalConversationState::Failed,
            None if latest.is_none() => MobileTerminalConversationState::Loading,
            None => MobileTerminalConversationState::Ready,
        };
        Some(MobileTerminalConversationSnapshot {
            version: self.version,
            generation: latest.map(|snapshot| snapshot.generation),
            title: latest.map(|snapshot| {
                snapshot
                    .provider_title
                    .clone()
                    .unwrap_or_else(|| snapshot.provider.definition().display_name.to_owned())
            }),
            state,
            messages: (after != Some(self.version)).then(|| feed.messages().cloned().collect()),
            older_message_count: (feed.messages().count() - recent_count) as u32,
            can_load_older: !loading_older && feed.older_request().is_some(),
            loading_older,
            history_limit_reached: feed.history_limit_reached(),
            can_interrupt: self.connection.error().is_none()
                && latest.is_some_and(has_active_turn)
                && self.interrupt.can_submit(),
            interrupt: self.interrupt.receipt(),
        })
    }

    pub(super) fn older(&mut self, receipt: u64, observed: u64) -> bool {
        if self.receipt != Some(receipt)
            || self.version != observed
            || self.connection.loading_older()
            || self
                .connection
                .feed()
                .and_then(|feed| feed.older_request())
                .is_none()
        {
            return false;
        }
        self.connection.older();
        self.record_change();
        true
    }

    pub(super) fn retry(&mut self, receipt: u64) -> bool {
        if self.receipt != Some(receipt) || self.connection.error().is_none() {
            return false;
        }
        self.connection.retry();
        self.record_change();
        true
    }

    pub(super) fn requests(&mut self) -> Vec<Message> {
        self.connection.observe();
        let requests = std::iter::from_fn(|| self.connection.take_request()).collect();
        self.record_change();
        requests
    }

    pub(super) fn receive(&mut self, message: Message) {
        if let Message::Response { id, reply } = message {
            self.connection.receive(id, reply);
            self.record_change();
        }
    }

    pub(super) fn request_expired(&mut self, id: u64) {
        self.connection.expire(id);
        self.record_change();
    }

    fn record_change(&mut self) {
        if self.connection.take_changed() {
            self.version = self.version.saturating_add(1);
            let latest = self.connection.feed().and_then(|feed| feed.snapshot());
            self.prompt
                .select(latest.map(|snapshot| (&snapshot.terminal, snapshot.generation)));
            self.interrupt.observe(
                latest.map(|snapshot| snapshot.generation),
                self.connection.error().is_none() && latest.is_some_and(has_active_turn),
            );
        }
    }

    pub(super) fn interrupt(&mut self, receipt: u64, generation: u64, version: u64) -> Option<u64> {
        if self.receipt != Some(receipt)
            || self.version != version
            || self.connection.error().is_some()
        {
            return None;
        }
        let latest = self.connection.feed()?.snapshot()?;
        if latest.generation != generation || !has_active_turn(latest) {
            return None;
        }
        self.interrupt.submit(&latest.terminal)
    }

    pub(super) fn interrupt_requests(&mut self) -> Vec<Message> {
        self.interrupt.requests()
    }

    pub(super) fn receive_interrupt(&mut self, message: Message) {
        self.interrupt.receive(message);
    }

    pub(super) fn expire_interrupt(&mut self, id: u64) {
        self.interrupt.expire(id);
    }

    pub(super) fn prompt_snapshot(
        &self,
        receipt: u64,
    ) -> Option<MobileTerminalConversationPromptSnapshot> {
        (self.receipt == Some(receipt)).then(|| self.prompt.snapshot())
    }

    pub(super) fn submit_prompt(
        &mut self,
        receipt: u64,
        generation: u64,
        revision: u64,
        text: String,
    ) -> Option<u64> {
        if self.receipt != Some(receipt) {
            return None;
        }
        self.prompt.submit(generation, revision, text)
    }

    pub(super) fn refresh_prompt(&mut self, receipt: u64) -> bool {
        self.receipt == Some(receipt) && self.prompt.refresh()
    }

    pub(super) fn withdraw_prompt(
        &mut self,
        receipt: u64,
        generation: u64,
        revision: u64,
        prompt_id: u64,
    ) -> Option<u64> {
        if self.receipt != Some(receipt) {
            return None;
        }
        self.prompt.withdraw(generation, revision, prompt_id)
    }

    pub(super) fn edit_prompt(
        &mut self,
        receipt: u64,
        generation: u64,
        revision: u64,
        prompt_id: u64,
        text: String,
    ) -> Option<u64> {
        if self.receipt != Some(receipt) {
            return None;
        }
        self.prompt.edit(generation, revision, prompt_id, text)
    }

    pub(super) fn prompt_requests(&mut self) -> Vec<Message> {
        self.prompt.requests()
    }

    pub(super) fn prompt_receive(&mut self, message: Message, now: Instant) {
        self.prompt.receive(message, now);
    }

    pub(super) fn prompt_expired(&mut self, id: u64) {
        self.prompt.expire(id);
    }

    pub(super) fn prompt_retry_at(&mut self, now: Instant) -> Option<Instant> {
        self.prompt.retry_at(now)
    }
}

fn has_active_turn(snapshot: &ConversationSnapshot) -> bool {
    matches!(
        snapshot.state,
        AgentStatus::Running | AgentStatus::AwaitingApproval
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::{AgentProvider, AgentStatus, EpochId, PanelId};
    use cate_protocol::{RpcMethod, agent_rpc as rpc, terminal_rpc::SessionId};

    mod phase2_mobile_chat_timeline;
    mod phase2_mobile_conversation_paging;
    mod phase2_mobile_markdown_math;

    fn poll(conversation: &mut MobileTerminalConversation) -> (u64, rpc::ConversationPoll) {
        let requests: [Message; 1] = conversation.requests().try_into().unwrap();
        let [Message::Request { id, method, params }] = requests else {
            panic!("expected one conversation poll");
        };
        assert_eq!(method, rpc::POLL_CONVERSATION);
        (id, rpc::PollConversation::decode_params(params).unwrap())
    }

    fn message(text: &str) -> ConversationMessage {
        ConversationMessage {
            role: rpc::ConversationRole::Assistant,
            text: text.to_owned(),
            timestamp: None,
            truncated: false,
            files: Vec::new(),
        }
    }

    fn agent_target() -> TerminalResource {
        TerminalResource {
            session: SessionId {
                epoch: EpochId::new("conversation").unwrap(),
                panel: PanelId::new("assistant").unwrap(),
                generation: 2,
            },
            terminal: 7,
        }
    }

    fn publish_activity(
        conversation: &mut MobileTerminalConversation,
        target: &TerminalResource,
        revision: u64,
        generation: u64,
        state: AgentStatus,
    ) {
        let (id, _) = poll(conversation);
        conversation.receive(Message::Response {
            id,
            reply: rpc::PollConversation::reply(&rpc::ConversationUpdate::Snapshot {
                revision,
                snapshot: rpc::ConversationSnapshot {
                    ask: None,
                    background: Default::default(),
                    terminal: target.clone(),
                    provider: AgentProvider::Codex,
                    state,
                    activity: None,
                    subagents: Vec::new(),
                    generation,
                    provider_title: None,
                    page: None,
                    steps: Vec::new(),
                    steps_since: None,
                },
            })
            .unwrap(),
        });
    }

    fn interrupt_request(
        conversation: &mut MobileTerminalConversation,
        target: &TerminalResource,
    ) -> u64 {
        let requests: [Message; 1] = conversation.interrupt_requests().try_into().unwrap();
        let [Message::Request { id, method, params }] = requests else {
            panic!("expected one interrupt request");
        };
        assert_eq!(method, rpc::INTERRUPT);
        assert_eq!(&rpc::Interrupt::decode_params(params).unwrap(), target);
        id
    }

    #[test]
    fn interrupt_binds_the_current_conversation_and_confirms_only_its_exact_request() {
        use MobileTerminalConversationInterruptPhase::{Accepted, Pending};
        let terminal = agent_target();
        let mut conversation = MobileTerminalConversation::default();
        let view = conversation.open(terminal.clone()).unwrap();
        assert!(conversation.interrupt(view, 3, 1).is_none());

        publish_activity(&mut conversation, &terminal, 1, 3, AgentStatus::Running);
        let seen = conversation.snapshot(view, None).unwrap();
        assert!(seen.can_interrupt);
        assert!(conversation.interrupt(view + 1, 3, seen.version).is_none());
        assert!(conversation.interrupt(view, 2, seen.version).is_none());
        assert!(conversation.interrupt(view, 3, seen.version - 1).is_none());
        let id = conversation.interrupt(view, 3, seen.version).unwrap();
        assert!(conversation.interrupt(view, 3, seen.version).is_none());
        let pending = conversation.snapshot(view, Some(seen.version)).unwrap();
        assert!(pending.messages.is_none() && !pending.can_interrupt);
        assert!(
            matches!(pending.interrupt, Some(receipt) if receipt.id == id && matches!(receipt.phase, Pending))
        );

        let wire = interrupt_request(&mut conversation, &terminal);
        let ack = |id| Message::Response {
            id,
            reply: rpc::Interrupt::reply(&()).unwrap(),
        };
        conversation.receive_interrupt(ack(wire + 1));
        assert!(matches!(
            conversation
                .snapshot(view, None)
                .unwrap()
                .interrupt
                .unwrap()
                .phase,
            Pending
        ));
        publish_activity(&mut conversation, &terminal, 2, 3, AgentStatus::Idle);
        conversation.receive_interrupt(ack(wire));
        let settled = conversation.snapshot(view, None).unwrap();
        assert!(!settled.can_interrupt);
        assert!(
            matches!(settled.interrupt, Some(receipt) if receipt.id == id && matches!(receipt.phase, Accepted))
        );
        assert!(conversation.interrupt(view, 3, settled.version).is_none());
    }

    #[test]
    fn scoped_interrupt_rejects_stale_work_and_never_replays_unknown_or_busy_results() {
        use MobileTerminalConversationInterruptPhase::{Rejected, Unknown};
        use cate_protocol::{Reply, RpcError};

        let terminal = agent_target();
        let mut conversation = MobileTerminalConversation::default();
        let view = conversation.open(terminal.clone()).unwrap();
        publish_activity(
            &mut conversation,
            &terminal,
            1,
            3,
            AgentStatus::AwaitingApproval,
        );
        let seen = conversation.snapshot(view, None).unwrap();
        assert!(conversation.interrupt(view, 3, seen.version).is_some());
        publish_activity(&mut conversation, &terminal, 2, 3, AgentStatus::Idle);
        assert!(conversation.interrupt_requests().is_empty());
        assert!(matches!(
            conversation
                .snapshot(view, None)
                .unwrap()
                .interrupt
                .unwrap()
                .phase,
            Rejected
        ));

        publish_activity(&mut conversation, &terminal, 3, 3, AgentStatus::Running);
        let seen = conversation.snapshot(view, None).unwrap();
        conversation.interrupt(view, 3, seen.version).unwrap();
        let wire = interrupt_request(&mut conversation, &terminal);
        conversation.expire_interrupt(wire);
        assert_eq!(
            conversation.interrupt_requests(),
            [Message::Cancel { id: wire }]
        );
        conversation.receive_interrupt(Message::Response {
            id: wire,
            reply: rpc::Interrupt::reply(&()).unwrap(),
        });
        let uncertain = conversation.snapshot(view, None).unwrap();
        assert!(!uncertain.can_interrupt);
        assert!(matches!(uncertain.interrupt.unwrap().phase, Unknown));
        assert!(conversation.interrupt(view, 3, uncertain.version).is_none());
        assert!(conversation.interrupt_requests().is_empty());

        publish_activity(&mut conversation, &terminal, 4, 4, AgentStatus::Running);
        let next = conversation.snapshot(view, None).unwrap();
        assert!(next.can_interrupt && next.interrupt.is_none());
        assert!(conversation.interrupt(view, 3, next.version).is_none());
        conversation.interrupt(view, 4, next.version).unwrap();
        let busy = interrupt_request(&mut conversation, &terminal);
        conversation.receive_interrupt(Message::Response {
            id: busy,
            reply: Reply::Error(RpcError {
                code: RpcErrorCode::ResourceExhausted,
                message: "fixture".into(),
            }),
        });
        assert!(matches!(
            conversation
                .snapshot(view, None)
                .unwrap()
                .interrupt
                .unwrap()
                .phase,
            Rejected
        ));
        assert!(conversation.interrupt_requests().is_empty());

        conversation.interrupt(view, 4, next.version).unwrap();
        let retired = interrupt_request(&mut conversation, &terminal);
        assert!(conversation.close(view));
        assert_eq!(
            conversation.interrupt_requests(),
            [Message::Cancel { id: retired }]
        );
        conversation.receive_interrupt(Message::Response {
            id: retired,
            reply: rpc::Interrupt::reply(&()).unwrap(),
        });
        assert!(conversation.snapshot(view, None).is_none());
        assert!(conversation.interrupt_requests().is_empty());
    }

    #[test]
    fn conversation_pages_are_versioned_and_retired_receipts_cannot_publish() {
        let target = agent_target();
        let cursor = rpc::ConversationCursor {
            generation: 3,
            file_id: "a".repeat(64),
            before: 100,
            authentication: [0; 32],
            traversal: None,
        };
        let page = rpc::ConversationPage {
            activity: None,
            steps: Vec::new(),
            terminal: target.clone(),
            provider: AgentProvider::Codex,
            provider_session: "session".into(),
            state: AgentStatus::Running,
            generation: 3,
            messages: vec![message("Recent")],
            older: Some(cursor.clone()),
        };
        let latest = rpc::ConversationUpdate::Snapshot {
            revision: 1,
            snapshot: rpc::ConversationSnapshot {
                ask: None,
                background: Default::default(),
                terminal: target.clone(),
                provider: page.provider,
                state: page.state,
                activity: None,
                subagents: Vec::new(),
                generation: page.generation,
                provider_title: Some("Fixture conversation".into()),
                page: Some(page.clone()),
                steps: Vec::new(),
                steps_since: None,
            },
        };

        let mut conversation = MobileTerminalConversation::default();
        let receipt = conversation.open(target.clone()).unwrap();
        assert!(matches!(
            conversation.snapshot(receipt, None).unwrap().state,
            MobileTerminalConversationState::Loading
        ));
        let (id, request) = poll(&mut conversation);
        assert_eq!(request.terminal, target);
        assert_eq!(request.after, None);
        conversation.receive(Message::Response {
            id,
            reply: rpc::PollConversation::reply(&latest).unwrap(),
        });
        let newest = conversation.snapshot(receipt, None).unwrap();
        assert_eq!(newest.generation, Some(3));
        assert_eq!(newest.title.as_deref(), Some("Fixture conversation"));
        assert_eq!(newest.older_message_count, 0);
        assert!(newest.can_load_older);
        assert!(
            conversation
                .snapshot(receipt, Some(newest.version))
                .unwrap()
                .messages
                .is_none()
        );

        let (live_poll, request) = poll(&mut conversation);
        assert_eq!(request.after, Some(1));
        assert!(!conversation.older(receipt, newest.version - 1));
        assert!(conversation.older(receipt, newest.version));
        assert!(!conversation.older(receipt, newest.version));
        assert!(conversation.snapshot(receipt, None).unwrap().loading_older);
        let requests: [Message; 2] = conversation.requests().try_into().unwrap();
        let [
            Message::Cancel { id: cancelled },
            Message::Request {
                id: older,
                method,
                params,
            },
        ] = requests
        else {
            panic!("expected the live poll to cancel before the older page request");
        };
        assert_eq!(cancelled, live_poll);
        assert_eq!(method, rpc::CONVERSATION);
        let request = rpc::Conversation::decode_params(params).unwrap();
        assert_eq!(request.terminal, target);
        assert_eq!(request.older_than, Some(cursor));
        conversation.receive(Message::Response {
            id: older,
            reply: rpc::Conversation::reply(&rpc::ConversationPage {
                messages: vec![message("Older")],
                older: None,
                ..page
            })
            .unwrap(),
        });
        let combined = conversation
            .snapshot(receipt, Some(newest.version))
            .unwrap();
        assert_eq!(combined.older_message_count, 1);
        assert!(!combined.can_load_older);
        assert_eq!(
            combined
                .messages
                .unwrap()
                .into_iter()
                .map(|item| item.text)
                .collect::<Vec<_>>(),
            ["Older", "Recent"]
        );

        let (retired, _) = poll(&mut conversation);
        assert!(conversation.close(receipt));
        let replacement = conversation.open(target).unwrap();
        assert_ne!(receipt, replacement);
        conversation.receive(Message::Response {
            id: retired,
            reply: rpc::PollConversation::reply(&latest).unwrap(),
        });
        assert!(conversation.snapshot(receipt, None).is_none());
        assert!(!conversation.close(receipt));
        let fresh = conversation.snapshot(replacement, None).unwrap();
        assert!(matches!(
            fresh.state,
            MobileTerminalConversationState::Loading
        ));
        assert!(fresh.messages.unwrap().is_empty());
        conversation.connection_lost();
        assert!(conversation.snapshot(replacement, None).is_none());
        assert!(conversation.requests().is_empty());
    }

    #[test]
    fn legacy_short_conversation_shows_all_messages_without_pagination() {
        let mut conversation = MobileTerminalConversation::default();
        let view = conversation.open(agent_target()).unwrap();
        publish_page(
            &mut conversation,
            1,
            conversation_page(1, ["one", "two", "three", "four"].map(message).into(), None),
        );
        let snapshot = conversation.snapshot(view, None).unwrap();
        assert!(matches!(
            snapshot.state,
            MobileTerminalConversationState::Ready
        ));
        assert_eq!(texts(&snapshot), ["one", "two", "three", "four"]);
        assert!(!snapshot.can_load_older);
        assert!(!conversation.older(view, snapshot.version));
        assert!(
            conversation
                .snapshot(view, Some(snapshot.version))
                .unwrap()
                .messages
                .is_none()
        );
    }

    #[test]
    fn legacy_conversation_browses_the_recent_window_then_each_earlier_page_once() {
        paginated_recent_conversation();
    }

    #[test]
    fn legacy_conversation_shrink_reopens_the_recent_page_without_the_old_history() {
        let (mut conversation, view) = paginated_recent_conversation();
        let paginated = conversation.snapshot(view, None).unwrap();
        assert!(paginated.older_message_count > 0);
        publish_page(
            &mut conversation,
            3,
            conversation_page(1, ["one", "two", "three"].map(message).into(), None),
        );
        let shortened = conversation
            .snapshot(view, Some(paginated.version))
            .unwrap();
        assert_eq!(shortened.generation, paginated.generation);
        assert_eq!(texts(&shortened), ["one", "two", "three"]);
        assert_eq!(shortened.older_message_count, 0);
        assert!(!shortened.can_load_older);
    }

    #[test]
    #[ignore = "gap: live conversation rollover discards previously paginated messages"]
    fn legacy_live_rollover_preserves_history_opened_by_the_view() {
        let (mut conversation, view) = paginated_recent_conversation();
        let before = conversation.snapshot(view, None).unwrap();
        let limit = rpc::MAX_CONVERSATION_MESSAGES;
        publish_patch(
            &mut conversation,
            2,
            rpc::ConversationDelta {
                ask: None,
                background: Default::default(),
                terminal: agent_target(),
                generation: 1,
                state: AgentStatus::Idle,
                activity: None,
                subagents: None,
                drop_front: 1,
                retain: (limit - 1) as u16,
                append: numbered_messages(2 * limit, 2 * limit + 1),
                older: Some(older_cursor(1, limit as u64 + 1)),
                steps: None,
            },
        );
        let updated = conversation.snapshot(view, Some(before.version)).unwrap();
        assert_eq!(
            texts(&updated),
            (0..=2 * limit)
                .map(|index| index.to_string())
                .collect::<Vec<_>>(),
            "live output must preserve history the reader already opened"
        );
    }

    fn paginated_recent_conversation() -> (MobileTerminalConversation, u64) {
        let mut conversation = MobileTerminalConversation::default();
        let view = conversation.open(agent_target()).unwrap();
        let limit = rpc::MAX_CONVERSATION_MESSAGES;
        publish_page(&mut conversation, 1, conversation_page(1, vec![], None));
        let empty = conversation.snapshot(view, None).unwrap();
        assert!(matches!(
            empty.state,
            MobileTerminalConversationState::Ready
        ));
        assert!(texts(&empty).is_empty());
        assert!(!empty.can_load_older);

        publish_patch(
            &mut conversation,
            1,
            rpc::ConversationDelta {
                ask: None,
                background: Default::default(),
                terminal: agent_target(),
                generation: 1,
                state: AgentStatus::Idle,
                activity: None,
                subagents: None,
                drop_front: 0,
                retain: 0,
                append: numbered_messages(limit, 2 * limit),
                older: Some(older_cursor(1, limit as u64)),
                steps: None,
            },
        );
        let mut snapshot = conversation.snapshot(view, Some(empty.version)).unwrap();
        assert_eq!(
            texts(&snapshot),
            (limit..2 * limit)
                .map(|index| index.to_string())
                .collect::<Vec<_>>()
        );
        assert_eq!(snapshot.older_message_count, 0);
        for (start, end) in [(limit / 2, limit), (0, limit / 2)] {
            assert!(snapshot.can_load_older);
            load_page(
                &mut conversation,
                view,
                snapshot.version,
                older_cursor(1, end as u64),
                conversation_page(
                    1,
                    numbered_messages(start, end),
                    (start != 0).then(|| older_cursor(1, start as u64)),
                ),
            );
            snapshot = conversation.snapshot(view, Some(snapshot.version)).unwrap();
            assert_eq!(
                texts(&snapshot),
                (start..2 * limit)
                    .map(|index| index.to_string())
                    .collect::<Vec<_>>()
            );
        }
        assert_eq!(snapshot.older_message_count, limit as u32);
        assert!(!snapshot.can_load_older);
        assert!(!conversation.older(view, snapshot.version));
        assert!(
            conversation
                .snapshot(view, Some(snapshot.version))
                .unwrap()
                .messages
                .is_none()
        );
        (conversation, view)
    }

    #[test]
    fn legacy_conversation_replacement_clears_pagination_and_notifies_even_when_empty() {
        let mut conversation = MobileTerminalConversation::default();
        let view = conversation.open(agent_target()).unwrap();
        let mut observed = conversation.snapshot(view, None).unwrap().version;
        for (generation, content) in [(1, "Recent"), (2, "Replacement")] {
            let cursor = older_cursor(generation, 100);
            publish_page(
                &mut conversation,
                generation,
                conversation_page(generation, vec![message(content)], Some(cursor.clone())),
            );
            let recent = conversation.snapshot(view, Some(observed)).unwrap();
            assert_eq!(recent.generation, Some(generation));
            assert_eq!(recent.older_message_count, 0);
            assert!(recent.can_load_older);
            assert_eq!(texts(&recent), [content]);

            load_page(
                &mut conversation,
                view,
                recent.version,
                cursor,
                conversation_page(generation, vec![message("Older")], None),
            );
            let paginated = conversation.snapshot(view, Some(recent.version)).unwrap();
            assert_eq!(paginated.older_message_count, 1);
            assert_eq!(texts(&paginated), ["Older", content]);
            observed = paginated.version;
        }

        for generation in [3, 4] {
            publish_page(
                &mut conversation,
                generation,
                conversation_page(generation, vec![], None),
            );
            let empty = conversation.snapshot(view, Some(observed)).unwrap();
            assert_eq!(empty.generation, Some(generation));
            assert!(matches!(
                empty.state,
                MobileTerminalConversationState::Ready
            ));
            assert!(texts(&empty).is_empty());
            assert_eq!(empty.older_message_count, 0);
            assert!(!empty.can_load_older);
            assert!(!empty.can_interrupt);
            assert_ne!(observed, empty.version);
            observed = empty.version;
        }
        publish_patch(
            &mut conversation,
            4,
            rpc::ConversationDelta {
                ask: None,
                background: Default::default(),
                terminal: agent_target(),
                generation: 4,
                state: AgentStatus::Idle,
                activity: None,
                subagents: None,
                drop_front: 0,
                retain: 0,
                append: vec![message("First after clear")],
                older: None,
                steps: None,
            },
        );
        let updated = conversation.snapshot(view, Some(observed)).unwrap();
        assert_eq!(texts(&updated), ["First after clear"]);
    }

    fn texts(snapshot: &MobileTerminalConversationSnapshot) -> Vec<&str> {
        snapshot
            .messages
            .as_ref()
            .unwrap()
            .iter()
            .map(|message| message.text.as_str())
            .collect()
    }

    fn numbered_messages(start: usize, end: usize) -> Vec<ConversationMessage> {
        (start..end)
            .map(|index| message(&index.to_string()))
            .collect()
    }

    fn older_cursor(generation: u64, before: u64) -> rpc::ConversationCursor {
        rpc::ConversationCursor {
            generation,
            file_id: "a".repeat(64),
            before,
            authentication: [0; 32],
            traversal: None,
        }
    }

    fn conversation_page(
        generation: u64,
        messages: Vec<ConversationMessage>,
        older: Option<rpc::ConversationCursor>,
    ) -> rpc::ConversationPage {
        rpc::ConversationPage {
            activity: None,
            steps: Vec::new(),
            terminal: agent_target(),
            provider: AgentProvider::Codex,
            provider_session: format!("session-{generation}"),
            state: AgentStatus::Idle,
            generation,
            messages,
            older,
        }
    }

    fn publish_patch(
        conversation: &mut MobileTerminalConversation,
        after: u64,
        delta: rpc::ConversationDelta,
    ) {
        let (id, request) = poll(conversation);
        assert_eq!(request.after, Some(after));
        conversation.receive(Message::Response {
            id,
            reply: rpc::PollConversation::reply(&rpc::ConversationUpdate::Patch {
                after,
                revision: after + 1,
                delta,
            })
            .unwrap(),
        });
    }

    fn load_page(
        conversation: &mut MobileTerminalConversation,
        view: u64,
        version: u64,
        cursor: rpc::ConversationCursor,
        page: rpc::ConversationPage,
    ) {
        assert!(conversation.older(view, version));
        let [Message::Request { id, method, params }] =
            <[Message; 1]>::try_from(conversation.requests()).unwrap()
        else {
            panic!("expected an older-page request");
        };
        assert_eq!(method, rpc::CONVERSATION);
        assert_eq!(
            rpc::Conversation::decode_params(params).unwrap().older_than,
            Some(cursor)
        );
        assert!(!conversation.older(view, version));
        conversation.receive(Message::Response {
            id,
            reply: rpc::Conversation::reply(&page).unwrap(),
        });
    }

    fn publish_page(
        conversation: &mut MobileTerminalConversation,
        revision: u64,
        page: rpc::ConversationPage,
    ) {
        let (id, _) = poll(conversation);
        conversation.receive(Message::Response {
            id,
            reply: rpc::PollConversation::reply(&rpc::ConversationUpdate::Snapshot {
                revision,
                snapshot: rpc::ConversationSnapshot {
                    ask: None,
                    background: Default::default(),
                    terminal: page.terminal.clone(),
                    provider: page.provider,
                    state: page.state,
                    activity: None,
                    subagents: Vec::new(),
                    generation: page.generation,
                    provider_title: None,
                    page: Some(page),
                    steps: Vec::new(),
                    steps_since: None,
                },
            })
            .unwrap(),
        });
    }
}
