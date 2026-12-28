use cate_protocol::{
    Message, Reply, RpcErrorCode, RpcMethod,
    agent_rpc::{
        self as rpc, MAX_QUEUED_PROMPTS, PromptAction, PromptChange, PromptQueue, PromptState,
        TerminalPromptChange, TerminalPromptCursor, valid_prompt_text,
    },
    external_api::TerminalResource,
};

enum Query {
    Observe,
    Change(TerminalPromptChange),
}

/// One cancellable prompt queue lane for the selected terminal.
#[derive(Default)]
pub struct AgentPromptConnection {
    next: u64,
    target: Option<TerminalResource>,
    queue: Option<PromptQueue>,
    queued: Option<Query>,
    pending: Option<(u64, Query)>,
    cancelled: Option<u64>,
    accepted: Option<PromptChange>,
    error: Option<RpcErrorCode>,
    changed: bool,
}

impl AgentPromptConnection {
    pub fn select(&mut self, target: Option<TerminalResource>) {
        let target = target.filter(TerminalResource::valid);
        if self.target == target {
            return;
        }
        self.cancel();
        self.target = target;
        self.queue = None;
        self.accepted = None;
        self.error = None;
        self.changed = true;
    }

    pub fn target(&self) -> Option<&TerminalResource> {
        self.target.as_ref()
    }

    pub fn queue(&self) -> Option<&PromptQueue> {
        self.queue.as_ref()
    }

    pub fn error(&self) -> Option<RpcErrorCode> {
        self.error
    }

    pub fn changing(&self) -> bool {
        matches!(self.queued, Some(Query::Change(_)))
            || matches!(self.pending, Some((_, Query::Change(_))))
    }

    pub fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }

    pub fn take_accepted_change(&mut self) -> Option<PromptChange> {
        self.accepted.take()
    }

    pub fn observe(&mut self) {
        if self.target.is_some()
            && self.queued.is_none()
            && self.pending.is_none()
            && self.error.is_none()
        {
            self.queued = Some(Query::Observe);
        }
    }

    /// Refresh authoritative state after an error. Never resend a mutation.
    pub fn retry(&mut self) {
        if self.error.take().is_some() {
            self.queue = None;
            self.changed = true;
        }
        self.observe();
    }

    pub fn change(
        &mut self,
        target: &TerminalResource,
        expected_revision: u64,
        action: PromptAction,
    ) -> bool {
        if self.target() != Some(target) || self.changing() || self.error.is_some() {
            return false;
        }
        let Some(queue) = self.queue.as_ref() else {
            return false;
        };
        if queue.revision != expected_revision || !valid_action(queue, &action) {
            return false;
        }
        self.cancel();
        self.queued = Some(Query::Change(TerminalPromptChange {
            terminal: target.clone(),
            expected_revision,
            action,
        }));
        self.changed = true;
        true
    }

    pub fn take_request(&mut self) -> Option<Message> {
        if let Some(id) = self.cancelled.take() {
            return Some(Message::Cancel { id });
        }
        let query = self.queued.take()?;
        let target = self.target.as_ref()?;
        let message = self.next.checked_add(1).and_then(|id| {
            let request = match &query {
                Query::Observe => match &self.queue {
                    Some(queue) => rpc::PollTerminalPrompts::request(
                        id,
                        &TerminalPromptCursor {
                            terminal: target.clone(),
                            revision: queue.revision,
                        },
                    ),
                    None => rpc::TerminalPrompts::request(id, target),
                },
                Query::Change(change) => rpc::ChangeTerminalPrompt::request(id, change),
            };
            request.ok().map(|message| (id, message))
        });
        let Some((id, message)) = message else {
            self.fail(RpcErrorCode::Internal);
            return None;
        };
        self.next = id;
        self.pending = Some((id, query));
        Some(message)
    }

    pub fn receive(&mut self, id: u64, reply: Reply) {
        if !matches!(self.pending, Some((pending, _)) if pending == id) {
            return;
        }
        let (_, query) = self.pending.take().expect("matched prompt request");
        let value = match reply {
            Reply::Ok(value) => value,
            Reply::Error(error) => {
                self.fail(error.code);
                return;
            }
        };
        let Some(queue) = rpc::TerminalPrompts::decode_output(value)
            .ok()
            .filter(|queue| self.target() == Some(&queue.terminal))
            .map(|queue| PromptQueue {
                session: queue.terminal.session,
                revision: queue.revision,
                prompts: queue.prompts,
                text_files: queue.text_files,
                attachment_checkout: queue.attachment_checkout,
            })
            .filter(|queue| {
                valid_queue(queue)
                    && match &query {
                        Query::Observe => self.queue.as_ref().is_none_or(|current| {
                            queue.revision > current.revision || queue == current
                        }),
                        Query::Change(change) => valid_receipt(queue, change),
                    }
            })
        else {
            self.fail(RpcErrorCode::Internal);
            return;
        };
        self.changed |= self.queue.as_ref() != Some(&queue);
        self.queue = Some(queue);
        if let Query::Change(change) = query {
            self.accepted = Some(PromptChange {
                session: change.terminal.session,
                expected_revision: change.expected_revision,
                action: change.action,
            });
        }
    }

    pub fn expire(&mut self, id: u64) {
        if matches!(self.pending, Some((pending, _)) if pending == id) {
            self.cancel();
            self.fail(RpcErrorCode::DeadlineExceeded);
        }
    }

    fn cancel(&mut self) {
        self.queued = None;
        if let Some((id, _)) = self.pending.take() {
            self.cancelled = Some(id);
        }
    }

    fn fail(&mut self, code: RpcErrorCode) {
        if matches!(code, RpcErrorCode::Gone | RpcErrorCode::Unauthorized) {
            self.queue = None;
        }
        self.error = Some(code);
        self.changed = true;
    }
}

fn valid_action(queue: &PromptQueue, action: &PromptAction) -> bool {
    match action {
        PromptAction::Enqueue { text, .. } => {
            queue.prompts.len() < MAX_QUEUED_PROMPTS && valid_prompt_text(text)
        }
        PromptAction::EnqueueWithFiles { text, files, .. } => {
            queue.text_files
                && queue.prompts.len() < MAX_QUEUED_PROMPTS
                && valid_prompt_text(rpc::prompt_text_with_files(text))
                && cate_protocol::agent_rpc::valid_prompt_files(files)
        }
        PromptAction::Edit { id, text } => {
            valid_prompt_text(text)
                && queue
                    .prompts
                    .iter()
                    .any(|prompt| prompt.id == *id && prompt.state == PromptState::Queued)
        }
        PromptAction::Withdraw { id } => queue.prompts.iter().any(|prompt| {
            prompt.id == *id && matches!(prompt.state, PromptState::Queued | PromptState::Failed)
        }),
    }
}

fn valid_queue(queue: &PromptQueue) -> bool {
    queue
        .attachment_checkout
        .as_ref()
        .is_none_or(|path| queue.text_files && rpc::valid_prompt_attachment_checkout(path))
        && queue.prompts.len() <= MAX_QUEUED_PROMPTS
        && queue.prompts.iter().enumerate().all(|(at, prompt)| {
            queue.prompts[..at]
                .iter()
                .all(|other| other.id != prompt.id)
        })
        && queue.prompts.iter().all(|prompt| {
            prompt.id != 0
                && prompt.id <= queue.revision
                && valid_prompt_text(&prompt.text)
                && usize::from(prompt.files) <= cate_protocol::agent_rpc::MAX_PROMPT_FILES
                && (prompt.files == 0 || queue.text_files)
        })
}

fn valid_receipt(queue: &PromptQueue, change: &TerminalPromptChange) -> bool {
    if change.expected_revision.checked_add(1) != Some(queue.revision) {
        return false;
    }
    let item = |id| queue.prompts.iter().find(|prompt| prompt.id == id);
    match &change.action {
        PromptAction::Enqueue { text, now } => item(queue.revision).is_some_and(|prompt| {
            prompt.state == PromptState::Queued
                && &prompt.text == text
                && prompt.files == 0
                && prompt.now == *now
        }),
        PromptAction::EnqueueWithFiles { text, files, now } => {
            item(queue.revision).is_some_and(|prompt| {
                prompt.state == PromptState::Queued
                    && prompt.text == rpc::prompt_text_with_files(text)
                    && usize::from(prompt.files) == files.len()
                    && prompt.now == *now
            })
        }
        PromptAction::Edit { id, text } => item(*id)
            .is_some_and(|prompt| prompt.state == PromptState::Queued && &prompt.text == text),
        PromptAction::Withdraw { id } => item(*id).is_none(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::{EpochId, PanelId};
    use cate_protocol::{
        agent_rpc::{QueuedPrompt, TerminalPromptQueue},
        terminal_rpc::SessionId,
    };

    fn terminal(id: u64) -> TerminalResource {
        TerminalResource {
            session: SessionId {
                epoch: EpochId::new("epoch").unwrap(),
                panel: PanelId::new("agent").unwrap(),
                generation: 1,
            },
            terminal: id,
        }
    }

    fn reply(target: TerminalResource, revision: u64, text: Option<&str>) -> Reply {
        rpc::TerminalPrompts::reply(&TerminalPromptQueue {
            terminal: target,
            revision,
            text_files: false,
            attachment_checkout: None,
            prompts: text
                .into_iter()
                .map(|text| QueuedPrompt {
                    id: revision,
                    text: text.into(),
                    state: PromptState::Queued,
                    files: 0,
                    paths: Vec::new(),
                    now: false,
                })
                .collect(),
        })
        .unwrap()
    }

    #[test]
    fn rejects_a_reply_for_a_replacement_terminal_in_the_same_session() {
        let mut connection = AgentPromptConnection::default();
        connection.select(Some(terminal(1)));
        connection.observe();
        assert!(matches!(
            connection.take_request(),
            Some(Message::Request { id: 1, .. })
        ));
        connection.receive(1, reply(terminal(2), 1, Some("different process")));
        assert!(connection.queue().is_none());
        assert_eq!(connection.error(), Some(RpcErrorCode::Internal));
    }

    #[test]
    fn change_retires_the_poll_and_only_reports_an_exact_confirmed_receipt() {
        let mut connection = AgentPromptConnection::default();
        let target = terminal(1);
        connection.select(Some(target.clone()));
        connection.observe();
        assert!(matches!(
            connection.take_request(),
            Some(Message::Request { id: 1, .. })
        ));
        connection.receive(1, reply(target.clone(), 0, None));
        connection.observe();
        assert!(
            matches!(connection.take_request(), Some(Message::Request { id: 2, method, .. }) if method == rpc::POLL_TERMINAL_PROMPTS)
        );
        let action = PromptAction::Enqueue {
            now: false,
            text: "hello".into(),
        };
        assert!(!connection.change(&terminal(2), 0, action.clone()));
        assert!(!connection.change(&target, 1, action.clone()));
        assert!(connection.change(&target, 0, action.clone()));
        assert!(matches!(
            connection.take_request(),
            Some(Message::Cancel { id: 2 })
        ));
        assert!(
            matches!(connection.take_request(), Some(Message::Request { id: 3, method, .. }) if method == rpc::CHANGE_TERMINAL_PROMPT)
        );
        connection.receive(2, reply(target.clone(), 1, Some("late observation")));
        assert!(connection.take_accepted_change().is_none());
        connection.receive(3, reply(target.clone(), 1, Some("hello")));
        assert_eq!(connection.queue().unwrap().prompts[0].text, "hello");
        assert!(connection.take_accepted_change().is_some_and(|change| {
            change.session == target.session
                && change.expected_revision == 0
                && change.action == action
        }));

        assert!(connection.change(&target, 1, PromptAction::Withdraw { id: 1 }));
        assert!(matches!(
            connection.take_request(),
            Some(Message::Request { id: 4, .. })
        ));
        connection.expire(4);
        connection.receive(4, reply(target, 2, None));
        assert!(connection.take_accepted_change().is_none());
        assert_eq!(connection.error(), Some(RpcErrorCode::DeadlineExceeded));
        connection.retry();
        assert!(matches!(
            connection.take_request(),
            Some(Message::Cancel { id: 4 })
        ));
        assert!(
            matches!(connection.take_request(), Some(Message::Request { id: 5, method, .. }) if method == rpc::TERMINAL_PROMPTS)
        );
    }
}
