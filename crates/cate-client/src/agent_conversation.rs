use cate_protocol::{
    Message, Reply, RpcErrorCode, RpcMethod, agent_rpc as rpc, external_api::TerminalResource,
};
use std::{collections::VecDeque, fmt};

const MAX_OLDER_PAGES: usize = 16;

enum Query {
    Latest,
    Older(rpc::ConversationRequest),
}

/// One cancellable conversation request lane on a workspace connection.
#[derive(Default)]
pub struct AgentConversationConnection {
    next: u64,
    feed: Option<AgentConversationFeed>,
    queued: Option<Query>,
    pending: Option<(u64, Query)>,
    cancelled: Option<u64>,
    error: Option<RpcErrorCode>,
    changed: bool,
}

impl AgentConversationConnection {
    pub fn select(&mut self, target: Option<TerminalResource>) {
        if self.target() == target.as_ref() {
            return;
        }
        self.cancel();
        self.feed = target.map(AgentConversationFeed::new);
        self.error = None;
        self.changed = true;
    }

    pub fn target(&self) -> Option<&TerminalResource> {
        self.feed.as_ref().map(|feed| &feed.terminal)
    }

    pub fn feed(&self) -> Option<&AgentConversationFeed> {
        self.feed.as_ref()
    }

    pub fn error(&self) -> Option<RpcErrorCode> {
        self.error
    }

    pub fn loading_older(&self) -> bool {
        matches!(self.queued, Some(Query::Older(_)))
            || matches!(self.pending, Some((_, Query::Older(_))))
    }

    pub fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }

    pub fn observe(&mut self) {
        if self.feed.is_some()
            && self.queued.is_none()
            && self.pending.is_none()
            && self.error.is_none()
        {
            self.queued = Some(Query::Latest);
        }
    }

    pub fn retry(&mut self) {
        self.changed |= self.error.take().is_some();
        self.observe();
    }

    pub fn older(&mut self) {
        if self.loading_older() {
            return;
        }
        if let Some(request) = self
            .feed
            .as_ref()
            .and_then(AgentConversationFeed::older_request)
        {
            self.cancel();
            self.queued = Some(Query::Older(request));
            self.error = None;
            self.changed = true;
        }
    }

    pub fn take_request(&mut self) -> Option<Message> {
        if let Some(id) = self.cancelled.take() {
            return Some(Message::Cancel { id });
        }
        let query = self.queued.take()?;
        let feed = self.feed.as_ref()?;
        let result = self.next.checked_add(1).and_then(|id| {
            let message = match &query {
                Query::Latest => rpc::PollConversation::request(id, &feed.request()),
                Query::Older(request) => rpc::Conversation::request(id, request),
            };
            message.ok().map(|message| (id, message))
        });
        let Some((id, message)) = result else {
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
        let (_, query) = self.pending.take().expect("matched conversation request");
        let Some(feed) = self.feed.as_mut() else {
            return;
        };
        let value = match reply {
            Reply::Ok(value) => value,
            Reply::Error(error) => {
                self.fail(error.code);
                return;
            }
        };
        let change = match query {
            Query::Latest => rpc::PollConversation::decode_output(value)
                .map_err(|_| InvalidConversationUpdate)
                .and_then(|update| feed.apply(update)),
            Query::Older(request) => rpc::Conversation::decode_output(value)
                .map_err(|_| InvalidConversationUpdate)
                .and_then(|page| feed.apply_older(&request, page))
                .map(|_| true),
        };
        match change {
            Ok(changed) => self.changed |= changed,
            Err(_) => self.fail(RpcErrorCode::Internal),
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
            self.feed = self.target().cloned().map(AgentConversationFeed::new);
        }
        self.error = Some(code);
        self.changed = true;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidConversationUpdate;

impl fmt::Display for InvalidConversationUpdate {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("invalid agent conversation update")
    }
}
impl std::error::Error for InvalidConversationUpdate {}

/// Live and explicitly loaded conversation pages for one exact terminal resource.
pub struct AgentConversationFeed {
    terminal: TerminalResource,
    current: Option<(u64, rpc::ConversationSnapshot)>,
    older: VecDeque<OlderPage>,
}

struct OlderPage {
    messages: Vec<rpc::ConversationMessage>,
    next: Option<rpc::ConversationCursor>,
}

impl AgentConversationFeed {
    pub fn new(terminal: TerminalResource) -> Self {
        Self {
            terminal,
            current: None,
            older: VecDeque::new(),
        }
    }

    pub fn request(&self) -> rpc::ConversationPoll {
        rpc::ConversationPoll {
            terminal: self.terminal.clone(),
            after: self.current.as_ref().map(|(revision, _)| *revision),
        }
    }

    /// Tool calls the agent's hooks reported, oldest first.
    pub fn steps(&self) -> &[cate_model::AgentStep] {
        self.current
            .as_ref()
            .map_or(&[], |(_, snapshot)| snapshot.steps.as_slice())
    }

    pub fn snapshot(&self) -> Option<&rpc::ConversationSnapshot> {
        self.current.as_ref().map(|(_, snapshot)| snapshot)
    }

    /// The loaded history and recent page, in conversation order.
    pub fn messages(&self) -> impl DoubleEndedIterator<Item = &rpc::ConversationMessage> {
        self.older.iter().flat_map(|page| &page.messages).chain(
            self.snapshot()
                .and_then(|snapshot| snapshot.page.as_ref())
                .into_iter()
                .flat_map(|page| &page.messages),
        )
    }

    pub fn history_limit_reached(&self) -> bool {
        self.older.len() == MAX_OLDER_PAGES && self.older_cursor().is_some()
    }

    pub fn older_request(&self) -> Option<rpc::ConversationRequest> {
        if self.older.len() == MAX_OLDER_PAGES {
            return None;
        }
        Some(rpc::ConversationRequest {
            terminal: self.terminal.clone(),
            older_than: Some(self.older_cursor()?.clone()),
        })
    }

    /// Apply the response only if its request still extends the loaded history.
    pub fn apply_older(
        &mut self,
        request: &rpc::ConversationRequest,
        page: rpc::ConversationPage,
    ) -> Result<bool, InvalidConversationUpdate> {
        let (Some(recent), Some(previous)) = (self.recent(), self.older_cursor()) else {
            return Ok(false);
        };
        if self.older.len() == MAX_OLDER_PAGES
            || request.terminal != self.terminal
            || request.older_than.as_ref() != Some(previous)
        {
            return Ok(false);
        }
        if page.terminal != self.terminal
            || page.provider != recent.provider
            || page.provider_session != recent.provider_session
            || page.generation != recent.generation
            || !valid_messages(page.messages.iter())
            || !valid_older(page.older.as_ref(), recent.generation)
            || page.older.as_ref().is_some_and(|next| {
                next.file_id != previous.file_id
                    || next.before > previous.before
                    || recent.older.as_ref() == Some(next)
                    || self
                        .older
                        .iter()
                        .any(|page| page.next.as_ref() == Some(next))
            })
        {
            return Err(InvalidConversationUpdate);
        }
        self.older.push_front(OlderPage {
            messages: page.messages,
            next: page.older,
        });
        Ok(true)
    }

    fn recent(&self) -> Option<&rpc::ConversationPage> {
        self.snapshot()?.page.as_ref()
    }

    fn older_cursor(&self) -> Option<&rpc::ConversationCursor> {
        match self.older.front() {
            Some(page) => page.next.as_ref(),
            None => self.recent()?.older.as_ref(),
        }
    }

    pub fn apply(
        &mut self,
        update: rpc::ConversationUpdate,
    ) -> Result<bool, InvalidConversationUpdate> {
        match update {
            rpc::ConversationUpdate::Snapshot { revision, snapshot } => {
                if revision == 0
                    || snapshot.terminal != self.terminal
                    || snapshot.generation == 0
                    || snapshot
                        .provider_title
                        .as_deref()
                        .is_some_and(|title| !cate_model::valid_agent_title(title))
                    || !valid_steps(&snapshot.steps)
                    || !valid_activity(snapshot.activity.as_ref())
                    || !valid_ask(snapshot.ask.as_ref())
                    || !valid_subagents(&snapshot.subagents)
                    || !valid_background(&snapshot.background)
                    || snapshot.page.as_ref().is_some_and(|page| {
                        page.terminal != snapshot.terminal
                            || page.provider != snapshot.provider
                            || page.state != snapshot.state
                            || page.generation != snapshot.generation
                            || !valid_messages(page.messages.iter())
                            || !valid_older(page.older.as_ref(), page.generation)
                    })
                {
                    return Err(InvalidConversationUpdate);
                }
                let title_only = self.current.as_ref().is_some_and(|(current, previous)| {
                    revision > *current
                        && previous.provider_title != snapshot.provider_title
                        && previous.provider == snapshot.provider
                        && previous.generation == snapshot.generation
                        && previous.state == snapshot.state
                        && previous.page == snapshot.page
                });
                if !title_only {
                    self.older.clear();
                }
                self.current = Some((revision, snapshot));
                Ok(true)
            }
            rpc::ConversationUpdate::Patch {
                after,
                revision,
                delta,
            } => {
                let (current, snapshot) = self.current.as_mut().ok_or(InvalidConversationUpdate)?;
                let page = snapshot.page.as_mut().ok_or(InvalidConversationUpdate)?;
                let drop_front = usize::from(delta.drop_front);
                let retain = usize::from(delta.retain);
                if after != *current
                    || after.checked_add(1) != Some(revision)
                    || delta.terminal != self.terminal
                    || delta.generation != snapshot.generation
                    || drop_front + retain > page.messages.len()
                    || !valid_messages(
                        page.messages[drop_front..drop_front + retain]
                            .iter()
                            .chain(&delta.append),
                    )
                    || !valid_older(delta.older.as_ref(), delta.generation)
                    || !valid_activity(delta.activity.as_ref())
                    || !valid_ask(delta.ask.as_ref())
                    || delta
                        .subagents
                        .as_ref()
                        .is_some_and(|subagents| !valid_subagents(subagents))
                    || delta
                        .background
                        .as_ref()
                        .is_some_and(|background| !valid_background(background))
                    || delta
                        .steps
                        .as_ref()
                        .is_some_and(|steps| !valid_steps(steps))
                {
                    return Err(InvalidConversationUpdate);
                }
                // A moved page boundary may represent an edit, a removed
                // message or a rolling latest window. Re-read the exact seam.
                if drop_front > 0 || page.older != delta.older {
                    self.older.clear();
                }
                page.messages.truncate(drop_front + retain);
                page.messages.drain(..drop_front);
                page.messages.extend(delta.append);
                page.older = delta.older;
                page.state = delta.state;
                snapshot.state = delta.state;
                snapshot.activity = delta.activity;
                snapshot.ask = delta.ask;
                if let Some(subagents) = delta.subagents {
                    snapshot.subagents = subagents;
                }
                if let Some(background) = delta.background {
                    snapshot.background = background;
                }
                if let Some(steps) = delta.steps {
                    snapshot.steps = steps;
                }
                *current = revision;
                Ok(true)
            }
            rpc::ConversationUpdate::Unchanged { revision }
                if self
                    .current
                    .as_ref()
                    .is_some_and(|(current, _)| *current == revision) =>
            {
                Ok(false)
            }
            rpc::ConversationUpdate::Unchanged { .. } => Err(InvalidConversationUpdate),
        }
    }
}

/// Live conversation watches a client keeps beside its chat pane.
pub const MAX_THREAD_WATCHES: usize = 4;

/// The sidebar's thread activity: one live conversation watch per visible
/// running agent thread, at most [`MAX_THREAD_WATCHES`]. Each watch
/// long-polls its own feed; a retired watch cancels its poll. A watch the
/// runtime refuses (for example an older runtime's single conversation feed)
/// stops and shows nothing until it is selected again.
#[derive(Default)]
pub struct AgentThreadWatches {
    next: u64,
    watches: Vec<ThreadWatch>,
    cancelled: Vec<u64>,
    changed: bool,
}

struct ThreadWatch {
    feed: AgentConversationFeed,
    pending: Option<u64>,
    stopped: bool,
}

impl AgentThreadWatches {
    /// Watch the first [`MAX_THREAD_WATCHES`] of `targets`; others retire.
    pub fn select(&mut self, targets: &[TerminalResource]) {
        let targets = &targets[..targets.len().min(MAX_THREAD_WATCHES)];
        let before = self.watches.len();
        let cancelled = &mut self.cancelled;
        self.watches.retain(|watch| {
            let keep = targets.contains(&watch.feed.terminal);
            if !keep && let Some(id) = watch.pending {
                cancelled.push(id);
            }
            keep
        });
        let mut changed = self.watches.len() != before;
        for target in targets {
            if !self
                .watches
                .iter()
                .any(|watch| &watch.feed.terminal == target)
            {
                self.watches.push(ThreadWatch {
                    feed: AgentConversationFeed::new(target.clone()),
                    pending: None,
                    stopped: false,
                });
                changed = true;
            }
        }
        self.changed |= changed;
    }

    /// A new connection: keep the selection, forget requests and feeds.
    pub fn reset(&mut self) {
        self.cancelled.clear();
        for watch in &mut self.watches {
            *watch = ThreadWatch {
                feed: AgentConversationFeed::new(watch.feed.terminal.clone()),
                pending: None,
                stopped: false,
            };
        }
        self.changed = true;
    }

    /// The watched feeds; a feed without a snapshot has nothing to show yet.
    pub fn feeds(&self) -> impl Iterator<Item = &AgentConversationFeed> {
        self.watches.iter().map(|watch| &watch.feed)
    }

    pub fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }

    pub fn take_request(&mut self) -> Option<Message> {
        if let Some(id) = self.cancelled.pop() {
            return Some(Message::Cancel { id });
        }
        let id = self.next.checked_add(1)?;
        let watch = self
            .watches
            .iter_mut()
            .find(|watch| watch.pending.is_none() && !watch.stopped)?;
        let message = rpc::PollConversation::request(id, &watch.feed.request()).ok()?;
        self.next = id;
        watch.pending = Some(id);
        Some(message)
    }

    pub fn receive(&mut self, id: u64, reply: Reply) {
        let Some(watch) = self
            .watches
            .iter_mut()
            .find(|watch| watch.pending == Some(id))
        else {
            return;
        };
        watch.pending = None;
        let applied = match reply {
            Reply::Ok(value) => rpc::PollConversation::decode_output(value)
                .ok()
                .and_then(|update| watch.feed.apply(update).ok()),
            Reply::Error(_) => None,
        };
        match applied {
            Some(changed) => self.changed |= changed,
            None => {
                watch.feed = AgentConversationFeed::new(watch.feed.terminal.clone());
                watch.stopped = true;
                self.changed = true;
            }
        }
    }

    /// A poll past its deadline is cancelled and asked again.
    pub fn expire(&mut self, id: u64) {
        if let Some(watch) = self
            .watches
            .iter_mut()
            .find(|watch| watch.pending == Some(id))
        {
            watch.pending = None;
            self.cancelled.push(id);
        }
    }
}

fn valid_activity(activity: Option<&cate_model::AgentWork>) -> bool {
    activity.is_none_or(cate_model::AgentWork::valid)
}

fn valid_subagents(subagents: &[cate_model::AgentSubagent]) -> bool {
    subagents.len() <= cate_model::MAX_SUBAGENTS
        && subagents.iter().all(cate_model::AgentSubagent::valid)
}

fn valid_steps(steps: &[cate_model::AgentStep]) -> bool {
    steps.len() <= rpc::MAX_CONVERSATION_STEPS && steps.iter().all(cate_model::AgentStep::valid)
}

fn valid_ask(ask: Option<&cate_model::AgentAsk>) -> bool {
    ask.is_none_or(|ask| ask.content.valid())
}

fn valid_background(background: &[cate_model::AgentBackgroundWork]) -> bool {
    background.len() <= cate_model::MAX_BACKGROUND_WORK
        && background
            .iter()
            .all(cate_model::AgentBackgroundWork::valid)
}

fn valid_messages<'a>(messages: impl Iterator<Item = &'a rpc::ConversationMessage>) -> bool {
    let mut bytes = 0;
    for (index, message) in messages.enumerate() {
        bytes += message.text.len();
        if index >= rpc::MAX_CONVERSATION_MESSAGES
            || message.text.len() > rpc::MAX_CONVERSATION_MESSAGE_BYTES
            || bytes > rpc::MAX_CONVERSATION_PAGE_BYTES
            || message.files.len() > rpc::MAX_CONVERSATION_MESSAGE_FILES
            || !message.files.iter().all(|id| cate_model::valid_file_id(id))
        {
            return false;
        }
    }
    true
}

fn valid_older(cursor: Option<&rpc::ConversationCursor>, generation: u64) -> bool {
    cursor.is_none_or(|cursor| cursor.generation == generation && cursor.before > 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::{AgentProvider, AgentStatus, EpochId, PanelId};
    use cate_protocol::terminal_rpc::SessionId;

    fn terminal() -> TerminalResource {
        TerminalResource {
            session: SessionId {
                epoch: EpochId::new("epoch").unwrap(),
                panel: PanelId::new("agent").unwrap(),
                generation: 1,
            },
            terminal: 1,
        }
    }

    fn cursor(before: u64) -> rpc::ConversationCursor {
        rpc::ConversationCursor {
            generation: 1,
            file_id: "a".repeat(64),
            before,
            authentication: [0; 32],
            traversal: None,
        }
    }

    fn message(text: &str) -> rpc::ConversationMessage {
        rpc::ConversationMessage {
            role: rpc::ConversationRole::Assistant,
            text: text.into(),
            timestamp: None,
            truncated: false,
            files: Vec::new(),
        }
    }

    fn page(texts: &[&str], older: Option<u64>) -> rpc::ConversationPage {
        rpc::ConversationPage {
            activity: None,
            steps: Vec::new(),
            terminal: terminal(),
            provider: AgentProvider::Codex,
            provider_session: "provider-session".into(),
            state: AgentStatus::Running,
            generation: 1,
            messages: texts.iter().map(|text| message(text)).collect(),
            older: older.map(cursor),
        }
    }

    fn feed(before: u64) -> AgentConversationFeed {
        let mut feed = AgentConversationFeed::new(terminal());
        feed.apply(rpc::ConversationUpdate::Snapshot {
            revision: 1,
            snapshot: rpc::ConversationSnapshot {
                ask: None,
                background: Default::default(),
                terminal: terminal(),
                provider: AgentProvider::Codex,
                state: AgentStatus::Running,
                activity: None,
                subagents: Vec::new(),
                generation: 1,
                provider_title: None,
                page: Some(page(&["current", "reply"], Some(before))),
                steps: Vec::new(),
                steps_since: None,
            },
        })
        .unwrap();
        feed
    }

    #[test]
    fn steps_follow_snapshots_and_replacing_patches() {
        let step = |tool: &str| cate_model::AgentStep {
            tool: tool.into(),
            subject: None,
            at: "2026-11-30T10:00:00.000Z".into(),
            file: None,
            id: "call".into(),
            state: cate_model::AgentStepState::Done,
            background: false,
            description: None,
            detail: None,
            output: None,
            edits: Vec::new(),
            ended_at: None,
        };
        let mut feed = feed(30);
        assert!(feed.steps().is_empty());
        let patch = |steps| rpc::ConversationUpdate::Patch {
            after: 1,
            revision: 2,
            delta: rpc::ConversationDelta {
                ask: None,
                background: Default::default(),
                terminal: terminal(),
                generation: 1,
                state: AgentStatus::Running,
                activity: None,
                subagents: None,
                drop_front: 0,
                retain: 2,
                append: vec![],
                older: Some(cursor(30)),
                steps,
            },
        };
        let mut invalid = step("Bash");
        invalid.tool = "two\nlines".into();
        assert!(feed.apply(patch(Some(vec![invalid]))).is_err());
        assert!(
            feed.apply(patch(Some(vec![step("Bash"), step("Edit")])))
                .unwrap()
        );
        assert_eq!(
            feed.steps()
                .iter()
                .map(|s| s.tool.as_str())
                .collect::<Vec<_>>(),
            ["Bash", "Edit"]
        );
    }

    #[test]
    fn legacy_conversation_applies_reply_step_and_ready_state_together() {
        let mut feed = feed(30);
        assert!(
            !feed
                .apply(rpc::ConversationUpdate::Unchanged { revision: 1 })
                .unwrap()
        );
        let step = cate_model::AgentStep {
            tool: "Bash".into(),
            subject: Some("cargo test".into()),
            at: "2026-12-03T10:00:00Z".into(),
            file: None,
            id: "call".into(),
            state: cate_model::AgentStepState::Done,
            background: false,
            description: None,
            detail: None,
            output: None,
            edits: Vec::new(),
            ended_at: None,
        };
        assert!(
            feed.apply(rpc::ConversationUpdate::Patch {
                after: 1,
                revision: 2,
                delta: rpc::ConversationDelta {
                    ask: None,
                    background: Default::default(),
                    terminal: terminal(),
                    generation: 1,
                    state: AgentStatus::Idle,
                    activity: None,
                    subagents: None,
                    drop_front: 0,
                    retain: 1,
                    append: vec![message("reply continued"), message("done")],
                    older: Some(cursor(30)),
                    steps: Some(vec![step.clone()]),
                },
            })
            .unwrap()
        );
        assert_eq!(feed.snapshot().unwrap().state, AgentStatus::Idle);
        assert_eq!(feed.steps(), [step]);
        assert_eq!(
            feed.messages()
                .map(|message| message.text.as_str())
                .collect::<Vec<_>>(),
            ["current", "reply continued", "done"],
        );
        assert!(
            feed.apply(rpc::ConversationUpdate::Patch {
                after: 2,
                revision: 3,
                delta: rpc::ConversationDelta {
                    ask: None,
                    background: Default::default(),
                    terminal: terminal(),
                    generation: 1,
                    state: AgentStatus::Idle,
                    activity: None,
                    subagents: None,
                    drop_front: 0,
                    retain: 1,
                    append: vec![],
                    older: Some(cursor(30)),
                    steps: None,
                },
            })
            .unwrap()
        );
        assert!(feed.messages().cloned().eq([message("current")]));
    }

    #[test]
    fn legacy_conversation_switch_is_visible_with_identical_messages() {
        let mut feed = feed(30);
        let messages: Vec<_> = feed.messages().cloned().collect();
        let mut switched = feed.snapshot().unwrap().clone();
        switched.generation += 1;
        let page = switched.page.as_mut().unwrap();
        page.generation = switched.generation;
        page.provider_session = "second-provider-session".into();
        page.older = None;
        assert!(
            feed.apply(rpc::ConversationUpdate::Snapshot {
                revision: 2,
                snapshot: switched,
            })
            .unwrap()
        );
        assert!(feed.messages().cloned().eq(messages));
        assert_eq!(feed.snapshot().unwrap().generation, 2);
        assert_eq!(
            feed.snapshot()
                .unwrap()
                .page
                .as_ref()
                .unwrap()
                .provider_session,
            "second-provider-session"
        );
        assert!(feed.older_request().is_none());
    }

    #[test]
    fn paging_cancels_the_live_poll_and_switching_terminals_discards_its_reply() {
        let mut connection = AgentConversationConnection::default();
        connection.select(Some(terminal()));
        connection.observe();
        assert!(
            matches!(connection.take_request(), Some(Message::Request { id: 1, method, .. }) if method == rpc::POLL_CONVERSATION)
        );
        connection.receive(
            1,
            rpc::PollConversation::reply(&rpc::ConversationUpdate::Snapshot {
                revision: 1,
                snapshot: feed(30).snapshot().unwrap().clone(),
            })
            .unwrap(),
        );
        connection.observe();
        assert!(matches!(
            connection.take_request(),
            Some(Message::Request { id: 2, .. })
        ));
        connection.older();
        assert!(matches!(
            connection.take_request(),
            Some(Message::Cancel { id: 2 })
        ));
        assert!(
            matches!(connection.take_request(), Some(Message::Request { id: 3, method, .. }) if method == rpc::CONVERSATION)
        );
        let mut replacement = terminal();
        replacement.terminal = 2;
        connection.select(Some(replacement.clone()));
        connection.receive(
            3,
            rpc::Conversation::reply(&page(&["old private history"], None)).unwrap(),
        );
        assert!(matches!(
            connection.take_request(),
            Some(Message::Cancel { id: 3 })
        ));
        assert_eq!(connection.target(), Some(&replacement));
        assert_eq!(connection.feed().unwrap().messages().count(), 0);
    }

    #[test]
    fn conversation_history_rejects_unrelated_and_repeated_page_responses() {
        let mut feed = feed(30);
        let first = feed.older_request().unwrap();
        let mut other = page(&["other"], None);
        other.provider_session = "other-session".into();
        assert_eq!(
            feed.apply_older(&first, other),
            Err(InvalidConversationUpdate)
        );
        assert_eq!(
            feed.apply_older(&first, page(&["cycle"], Some(30))),
            Err(InvalidConversationUpdate)
        );
        let mut oversized = page(&[], None);
        oversized.messages.push(message(
            &"x".repeat(rpc::MAX_CONVERSATION_MESSAGE_BYTES + 1),
        ));
        assert_eq!(
            feed.apply_older(&first, oversized),
            Err(InvalidConversationUpdate)
        );
        assert!(
            feed.apply_older(&first, page(&["earlier"], Some(20)))
                .unwrap()
        );
        assert!(
            !feed
                .apply_older(&first, page(&["duplicate"], None))
                .unwrap()
        );
        let second = feed.older_request().unwrap();
        assert!(feed.apply_older(&second, page(&[], Some(10))).unwrap());
        let third = feed.older_request().unwrap();
        assert!(feed.apply_older(&third, page(&["oldest"], None)).unwrap());
        assert!(feed.older_request().is_none());
        assert_eq!(
            feed.messages()
                .map(|message| message.text.as_str())
                .collect::<Vec<_>>(),
            ["oldest", "earlier", "current", "reply"]
        );
    }

    #[test]
    fn title_only_snapshots_keep_loaded_history_and_the_cursor() {
        let mut feed = feed(30);
        let request = feed.older_request().unwrap();
        assert!(
            feed.apply_older(&request, page(&["history"], Some(20)))
                .unwrap()
        );
        let mut snapshot = feed.snapshot().unwrap().clone();
        for invalid in [
            " ".into(),
            "two\nlines".into(),
            "two\u{2028}lines".into(),
            "字".repeat(rpc::MAX_CONVERSATION_TITLE_CHARS + 1),
        ] {
            snapshot.provider_title = Some(invalid);
            assert_eq!(
                feed.apply(rpc::ConversationUpdate::Snapshot {
                    revision: 2,
                    snapshot: snapshot.clone(),
                }),
                Err(InvalidConversationUpdate)
            );
        }
        snapshot.provider_title = Some("Updated title".into());
        assert!(
            feed.apply(rpc::ConversationUpdate::Snapshot {
                revision: 2,
                snapshot: snapshot.clone(),
            })
            .unwrap()
        );
        assert!(feed.snapshot() == Some(&snapshot));
        assert_eq!(feed.older_request().unwrap().older_than, Some(cursor(20)));
        assert_eq!(
            feed.messages().next().map(|message| message.text.as_str()),
            Some("history")
        );

        snapshot.provider_title = Some("Another title".into());
        snapshot.page.as_mut().unwrap().older = Some(cursor(40));
        assert!(
            feed.apply(rpc::ConversationUpdate::Snapshot {
                revision: 3,
                snapshot,
            })
            .unwrap()
        );
        assert_eq!(feed.older_request().unwrap().older_than, Some(cursor(40)));
        assert_eq!(feed.messages().count(), 2);
    }

    #[test]
    fn conversation_history_stays_bounded_and_a_moved_boundary_retires_it() {
        let mut feed = feed(30);
        for index in 1..=MAX_OLDER_PAGES {
            let request = feed.older_request().unwrap();
            assert!(
                feed.apply_older(&request, page(&["history"], Some(30 - index as u64)))
                    .unwrap()
            );
        }
        assert!(feed.older_request().is_none());
        assert!(feed.history_limit_reached());
        let patch = |after, drop_front, older, appended| rpc::ConversationUpdate::Patch {
            after,
            revision: after + 1,
            delta: rpc::ConversationDelta {
                ask: None,
                background: Default::default(),
                terminal: terminal(),
                generation: 1,
                state: AgentStatus::Running,
                activity: None,
                subagents: None,
                drop_front,
                retain: 1,
                append: vec![message(appended)],
                older: Some(cursor(older)),
                steps: None,
            },
        };
        assert!(feed.apply(patch(1, 0, 30, "edited reply")).unwrap());
        assert_eq!(feed.messages().count(), MAX_OLDER_PAGES + 2);
        assert!(feed.apply(patch(2, 1, 40, "new reply")).unwrap());
        assert!(!feed.history_limit_reached());
        assert_eq!(feed.older_request().unwrap().older_than, Some(cursor(40)));
        assert_eq!(
            feed.messages()
                .map(|message| message.text.as_str())
                .collect::<Vec<_>>(),
            ["edited reply", "new reply"]
        );
    }

    #[test]
    fn thread_watches_poll_each_selected_agent_and_cancel_retired_ones() {
        let target = |id| TerminalResource {
            terminal: id,
            ..terminal()
        };
        let polled = |message: Option<Message>| match message {
            Some(Message::Request { id, params, .. }) => {
                let poll: rpc::ConversationPoll = serde_json::from_value(params).unwrap();
                (id, poll.terminal.terminal, poll.after)
            }
            other => panic!("expected a conversation poll, got {other:?}"),
        };
        let mut watches = AgentThreadWatches::default();
        watches.select(&(1..=6).map(target).collect::<Vec<_>>());
        assert!(watches.take_changed());
        let polls: Vec<_> = std::iter::from_fn(|| watches.take_request())
            .map(|message| polled(Some(message)))
            .collect();
        assert_eq!(
            polls,
            [(1, 1, None), (2, 2, None), (3, 3, None), (4, 4, None)]
        );
        let mut snapshot = feed(10).snapshot().unwrap().clone();
        snapshot.terminal = target(2);
        snapshot.page.as_mut().unwrap().terminal = target(2);
        watches.receive(
            2,
            Reply::Ok(
                serde_json::to_value(rpc::ConversationUpdate::Snapshot {
                    revision: 7,
                    snapshot,
                })
                .unwrap(),
            ),
        );
        assert!(watches.take_changed());
        assert_eq!(polled(watches.take_request()), (5, 2, Some(7)));
        // A refused watch stops instead of retrying.
        watches.receive(
            3,
            Reply::Error(cate_protocol::RpcError {
                code: RpcErrorCode::Conflict,
                message: "busy".into(),
            }),
        );
        assert!(watches.take_request().is_none());

        watches.select(&[target(2), target(9)]);
        let mut rest: Vec<_> = std::iter::from_fn(|| watches.take_request()).collect();
        let poll = polled(rest.pop());
        assert_eq!(poll, (6, 9, None));
        let mut cancelled: Vec<_> = rest
            .into_iter()
            .map(|message| match message {
                Message::Cancel { id } => id,
                other => panic!("expected a cancel, got {other:?}"),
            })
            .collect();
        cancelled.sort();
        assert_eq!(cancelled, [1, 4]);
        assert_eq!(
            watches
                .feeds()
                .map(|feed| (feed.terminal.terminal, feed.snapshot().is_some()))
                .collect::<Vec<_>>(),
            [(2, true), (9, false)]
        );
    }
}
