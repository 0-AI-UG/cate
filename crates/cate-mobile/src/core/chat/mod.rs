//! The agent chats the app shows (Electron's `mobile/core/conversations`):
//! each follows a panel's agent conversation and prompt queue, and tells the
//! app what changed as `chat` view events. A chat opens with its latest
//! messages; earlier ones are added as the person scrolls up.

mod files;
mod timeline;

pub(super) use files::open_file;

use super::{
    ask::{CLOSED, Workspace},
    bridge::Bridge,
    workspaces::Workspaces,
};
use cate_client::{AgentConversationFeed, panel_agent_entry};
use cate_model::{AgentStatus, PanelId};
use cate_protocol::{
    ClientDeclaration,
    agent_rpc::{self as rpc, ConversationMessage},
    external_api::TerminalResource,
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, future::Future, pin::Pin, sync::Arc, time::Duration};
use timeline::{Conversation, Timeline};
use tokio::{
    sync::{mpsc, watch},
    time::sleep,
};

/// Messages a chat opens with, and adds each time it is scrolled up.
const PAGE: u64 = 10;
const RETRY: Duration = Duration::from_secs(1);
/// The number of the first message a chat reads; earlier ones count down.
const FIRST: u64 = 1_000_000;

#[derive(Clone, PartialEq)]
struct Target {
    terminal: TerminalResource,
    status: AgentStatus,
    asking: Option<String>,
}

#[derive(Clone, Default)]
struct Input {
    link: Option<Workspace>,
    /// The agent the panel hosts.
    target: Option<Target>,
}

impl Input {
    fn same(&self, other: &Self) -> bool {
        self.target == other.target
            && match (&self.link, &other.link) {
                (Some(link), Some(other)) => link.same(other),
                (None, None) => true,
                _ => false,
            }
    }
}

/// One chat on screen. Dropping it ends its reading.
struct Watch {
    workspace: String,
    panel: PanelId,
    input: watch::Sender<Input>,
    more: mpsc::UnboundedSender<()>,
    task: tokio::task::AbortHandle,
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Default)]
pub(super) struct Chats {
    watches: BTreeMap<String, Watch>,
    /// The number of the last file read; the runtime takes one at a time, each
    /// with a higher number.
    reads: Arc<tokio::sync::Mutex<u64>>,
}

impl Chats {
    pub(super) fn watch(
        &mut self,
        bridge: Bridge,
        view: String,
        workspace: String,
        panel: PanelId,
        subagent: Option<String>,
        pending: Option<String>,
    ) {
        let (input, inputs) = watch::channel(Input::default());
        let (more, mores) = mpsc::unbounded_channel();
        let chat = Reading::new(bridge, view.clone(), subagent, pending);
        let task = tokio::spawn(chat.run(inputs, mores)).abort_handle();
        let watch = Watch {
            workspace,
            panel,
            input,
            more,
            task,
        };
        self.watches.insert(view, watch);
    }

    /// The agent a chat of this panel shows: what the person answers.
    pub(super) fn shown(&self, workspace: &str, panel: &PanelId) -> Option<TerminalResource> {
        self.watches
            .values()
            .filter(|watch| watch.workspace == workspace && watch.panel == *panel)
            .find_map(|watch| {
                let input = watch.input.borrow();
                Some(input.target.as_ref()?.terminal.clone())
            })
    }

    /// The agent what the person says in this panel goes to: the one its chat
    /// shows, before the one the panel hosts `now`.
    pub(super) fn answered(
        &self,
        workspace: &str,
        panel: &PanelId,
        now: impl FnOnce() -> Option<TerminalResource>,
    ) -> Option<TerminalResource> {
        self.shown(workspace, panel).or_else(now)
    }

    /// The preview of a file the panel's chat shows; null when it has none.
    pub(super) fn preview(
        &self,
        link: Option<Workspace>,
        declaration: ClientDeclaration,
        workspace: &str,
        panel: &PanelId,
        id: String,
        subagent: Option<String>,
        max_pixels: Option<u32>,
    ) -> impl Future<Output = Value> + Send + use<> {
        let terminal = self.shown(workspace, panel);
        let reads = self.reads.clone();
        async move {
            let (Some(link), Some(terminal)) = (link, terminal) else {
                return Value::Null;
            };
            files::preview(link, declaration, reads, terminal, id, subagent, max_pixels).await
        }
    }

    /// What `agents.openFile` asks the computer; none without the chat.
    pub(super) fn openable(
        &self,
        workspace: &str,
        panel: &PanelId,
        id: String,
        subagent: Option<String>,
    ) -> Option<rpc::OpenableRequest> {
        let terminal = self.shown(workspace, panel)?;
        Some(rpc::OpenableRequest {
            terminal,
            id,
            subagent,
        })
    }

    pub(super) fn unwatch(&mut self, view: &str) {
        self.watches.remove(view);
    }

    pub(super) fn more(&self, view: &str) {
        if let Some(watch) = self.watches.get(view) {
            let _ = watch.more.send(());
        }
    }

    /// Gives each chat what its workspace now holds. `asking`: what a panel's
    /// agent asks permission for.
    pub(super) fn sync(
        &self,
        workspaces: &Workspaces,
        asking: impl Fn(&str, &PanelId) -> Option<String>,
    ) {
        for watch in self.watches.values() {
            let Some(link) = workspaces.ask(&watch.workspace) else {
                // Gone for now: the chat keeps what it shows.
                watch.input.send_if_modified(|input| {
                    let had = input.link.take().is_some();
                    had && input.target.is_some()
                });
                continue;
            };
            let read = workspaces
                .contents(&watch.workspace)
                .and_then(|contents| contents.activity.as_deref());
            let Some(read) = read else { continue };
            let target = panel_agent_entry(read, &watch.panel).map(|entry| Target {
                terminal: TerminalResource {
                    session: entry.session.clone(),
                    terminal: entry.terminal,
                },
                status: entry.status,
                asking: (entry.status == AgentStatus::AwaitingApproval).then(|| {
                    asking(&watch.workspace, &watch.panel).unwrap_or_else(|| {
                        let name = entry.provider.definition().display_name;
                        format!("{name} is waiting for your answer.")
                    })
                }),
            });
            let now = Input {
                link: Some(link),
                target,
            };
            watch.input.send_if_modified(|input| {
                let changed = !input.same(&now);
                *input = now;
                changed
            });
        }
    }
}

type Ask<T> = Option<Pin<Box<dyn Future<Output = Result<T, String>> + Send>>>;

/// The next answer; never one while nothing is asked.
async fn answer<T>(ask: &mut Ask<T>) -> Result<T, String> {
    match ask {
        Some(asked) => {
            let result = asked.await;
            *ask = None;
            result
        }
        None => std::future::pending().await,
    }
}

/// How far the messages moved: the number `now[0]` has when `held[0]` had
/// `first`. A rolling window drops messages in front, an earlier page adds them.
fn renumber(first: u64, held: &[ConversationMessage], now: &[ConversationMessage]) -> u64 {
    let same = |a: &ConversationMessage, b: &ConversationMessage| {
        a.role == b.role && a.timestamp == b.timestamp && {
            a.text.starts_with(&b.text) || b.text.starts_with(&a.text)
        }
    };
    let aligned = |a: &[ConversationMessage], b: &[ConversationMessage]| {
        !a.is_empty() && !b.is_empty() && a.iter().zip(b).all(|(a, b)| same(a, b))
    };
    if let Some(dropped) = (0..held.len()).find(|&k| aligned(&held[k..], now)) {
        first + dropped as u64
    } else if let Some(added) = (1..now.len()).find(|&k| aligned(&now[k..], held)) {
        first.saturating_sub(added as u64)
    } else {
        first + held.len() as u64
    }
}

struct Reading {
    bridge: Bridge,
    view: String,
    /// The agent the panel's agent started whose chat this is.
    subagent: Option<String>,
    /// That agent still works, as far as its parent's conversation says.
    working: bool,
    /// Its chat was read after it finished: nothing more will come.
    complete: bool,
    input: Input,
    timeline: Timeline,
    feed: Option<AgentConversationFeed>,
    conversation: Conversation,
    /// The runtime answered for this conversation.
    loaded: bool,
    generation: u64,
    provider: Option<u64>,
    /// The first message shown; 0 follows the latest page.
    from: u64,
    reading_earlier: bool,
    shown: Option<(Value, Vec<Value>)>,
}

impl Reading {
    fn new(
        bridge: Bridge,
        view: String,
        subagent: Option<String>,
        pending: Option<String>,
    ) -> Self {
        Self {
            bridge,
            view,
            subagent,
            working: true,
            complete: false,
            input: Input::default(),
            timeline: Timeline::new(pending),
            feed: None,
            conversation: Conversation {
                start: FIRST,
                ..Conversation::default()
            },
            loaded: false,
            generation: 0,
            provider: None,
            from: 0,
            reading_earlier: false,
            shown: None,
        }
    }

    async fn run(
        mut self,
        mut inputs: watch::Receiver<Input>,
        mut mores: mpsc::UnboundedReceiver<()>,
    ) {
        let mut poll: Ask<rpc::ConversationUpdate> = None;
        let mut older: Ask<(rpc::ConversationRequest, rpc::ConversationPage)> = None;
        let mut prompts: Ask<rpc::TerminalPromptQueue> = None;
        // With whether the agent had finished when it was asked.
        let mut own: Ask<(bool, Result<rpc::ConversationPage, String>)> = None;
        let (mut poll_wait, mut prompt_wait) = (Duration::ZERO, Duration::ZERO);
        // The queue last read; the next read waits for it to change.
        let mut revision = None;
        let mut own_wait = Duration::ZERO;
        loop {
            if let (Some(link), Some(target)) = (&self.input.link, &self.input.target) {
                if poll.is_none()
                    && let Some(feed) = &self.feed
                {
                    let (link, request) = (link.clone(), feed.request());
                    let wait = poll_wait;
                    poll = Some(Box::pin(async move {
                        sleep(wait).await;
                        link.call::<rpc::PollConversation>(&request).await
                    }));
                }
                if let Some(id) = &self.subagent
                    && own.is_none()
                    && !self.complete
                {
                    let request = rpc::SubagentConversationRequest {
                        terminal: target.terminal.clone(),
                        id: id.clone(),
                    };
                    let (link, wait, finished) = (link.clone(), own_wait, !self.working);
                    own = Some(Box::pin(async move {
                        sleep(wait).await;
                        let page = link.call::<rpc::SubagentConversation>(&request).await;
                        Ok((finished, page))
                    }));
                }
                if self.subagent.is_none() && prompts.is_none() {
                    let (link, terminal) = (link.clone(), target.terminal.clone());
                    let wait = prompt_wait;
                    prompts = Some(Box::pin(async move {
                        sleep(wait).await;
                        match revision {
                            None => link.call::<rpc::TerminalPrompts>(&terminal).await,
                            Some(revision) => {
                                let after = rpc::TerminalPromptCursor { terminal, revision };
                                link.call::<rpc::PollTerminalPrompts>(&after).await
                            }
                        }
                    }));
                }
            }
            tokio::select! {
                changed = inputs.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    let now = inputs.borrow_and_update().clone();
                    let was = self.input.target.as_ref().map(|target| target.terminal.clone());
                    let relinked = match (&self.input.link, &now.link) {
                        (Some(a), Some(b)) => !a.same(b),
                        (a, b) => a.is_some() != b.is_some(),
                    };
                    self.input = now;
                    if was.as_ref() != self.input.target.as_ref().map(|target| &target.terminal) {
                        self.replace(was.is_some());
                        poll = None;
                        older = None;
                        prompts = None;
                        revision = None;
                        own = None;
                    } else if relinked {
                        self.feed = self.feed.take().map(|feed| {
                            AgentConversationFeed::new(feed.request().terminal)
                        });
                        poll = None;
                        older = None;
                        prompts = None;
                        revision = None;
                        own = None;
                        self.complete = false;
                    }
                    self.show();
                }
                update = answer(&mut poll) => {
                    poll_wait = Duration::ZERO;
                    self.loaded |= self.subagent.is_none();
                    match update {
                        Ok(update) => {
                            let Some(feed) = &mut self.feed else { continue };
                            match feed.apply(update) {
                                Ok(true) => self.take(),
                                Ok(false) => continue,
                                Err(_) => {
                                    let terminal = feed.request().terminal;
                                    *feed = AgentConversationFeed::new(terminal);
                                    poll_wait = RETRY;
                                }
                            }
                        }
                        Err(message) => {
                            poll_wait = RETRY;
                            if message == CLOSED {
                                self.input.link = None;
                            }
                        }
                    }
                    self.show();
                }
                read = answer(&mut own) => {
                    own_wait = RETRY;
                    let Ok((finished, page)) = read else { continue };
                    match page {
                        Ok(page) => {
                            self.loaded = true;
                            self.complete = finished;
                            self.take_own(page);
                        }
                        Err(message) if message == CLOSED => self.input.link = None,
                        Err(_) => {
                            self.loaded = true;
                            self.complete = finished;
                        }
                    }
                    self.show();
                }
                page = answer(&mut older) => {
                    if let (Ok((request, page)), Some(feed)) = (page, &mut self.feed)
                        && feed.apply_older(&request, page) == Ok(true)
                    {
                        self.take();
                        self.show();
                    }
                }
                queue = answer(&mut prompts) => {
                    let Ok(queue) = queue else {
                        (prompt_wait, revision) = (RETRY, None);
                        continue;
                    };
                    (prompt_wait, revision) = (Duration::ZERO, Some(queue.revision));
                    if self.input.target.as_ref().map(|target| &target.terminal)
                        != Some(&queue.terminal)
                    {
                        continue;
                    }
                    self.conversation.prompts = queue.prompts;
                    self.show();
                }
                asked = mores.recv() => {
                    if asked.is_none() {
                        return;
                    }
                    let older_than = self.more();
                    if let (Some(request), Some(link), None) = (older_than, &self.input.link, &older) {
                        let link = link.clone();
                        older = Some(Box::pin(async move {
                            let page = link.call::<rpc::Conversation>(&request).await?;
                            Ok((request, page))
                        }));
                    }
                    self.show();
                }
            }
        }
    }

    /// Another agent, or none, is in the panel now.
    fn replace(&mut self, had: bool) {
        if had {
            self.generation += 1;
            self.timeline.reset();
        }
        self.feed = self
            .input
            .target
            .as_ref()
            .map(|target| AgentConversationFeed::new(target.terminal.clone()));
        self.conversation = Conversation {
            start: FIRST,
            ..Conversation::default()
        };
        self.loaded = false;
        self.working = true;
        self.complete = false;
        self.provider = None;
        self.from = 0;
        self.reading_earlier = false;
        self.shown = None;
    }

    /// Takes the latest messages of the agent this chat is of.
    fn take_own(&mut self, page: rpc::ConversationPage) {
        self.restart_on(page.generation);
        self.hold(page.messages);
        self.conversation.steps = page.steps;
        self.conversation.activity = page.activity;
    }

    /// The CLI cleared or switched its conversation.
    fn restart_on(&mut self, generation: u64) {
        if self.provider.is_some_and(|held| held != generation) {
            self.generation += 1;
            self.timeline.reset();
            self.conversation.messages.clear();
            self.conversation.start = FIRST;
            self.from = 0;
            self.reading_earlier = false;
            self.shown = None;
        }
        self.provider = Some(generation);
    }

    fn hold(&mut self, messages: Vec<ConversationMessage>) {
        let conversation = &mut self.conversation;
        if !conversation.messages.is_empty() {
            conversation.start = renumber(conversation.start, &conversation.messages, &messages);
        }
        conversation.messages = messages;
        conversation.read = true;
    }

    /// Takes what the feed now holds.
    fn take(&mut self) {
        let Some(feed) = &self.feed else { return };
        let Some(snapshot) = feed.snapshot() else {
            return;
        };
        if let Some(id) = &self.subagent {
            // Gone from the list is finished too.
            self.working = snapshot
                .subagents
                .iter()
                .any(|subagent| subagent.id == *id && !subagent.finished);
            return;
        }
        let generation = snapshot.generation;
        let messages: Vec<_> = feed.messages().cloned().collect();
        let earlier = feed.older_request().is_some() || feed.history_limit_reached();
        let (steps, steps_since) = (snapshot.steps.clone(), snapshot.steps_since.clone());
        let (activity, subagents) = (snapshot.activity.clone(), snapshot.subagents.clone());
        let background = snapshot.background.clone();
        let ask = snapshot.ask.clone();
        self.restart_on(generation);
        self.hold(messages);
        let conversation = &mut self.conversation;
        conversation.earlier = earlier;
        conversation.steps = steps;
        conversation.steps_since = steps_since;
        conversation.activity = activity;
        conversation.subagents = subagents;
        conversation.background = background;
        conversation.ask = ask;
    }

    /// Shows an earlier page too; asks the runtime for it when not held.
    fn more(&mut self) -> Option<rpc::ConversationRequest> {
        let start = self.conversation.start;
        let count = start + self.conversation.messages.len() as u64;
        let shown = if self.from == 0 {
            count.saturating_sub(PAGE).max(start)
        } else {
            self.from
        };
        if shown <= start && !self.conversation.earlier {
            return None;
        }
        self.reading_earlier = true;
        self.from = shown.saturating_sub(PAGE);
        if self.from >= start || self.subagent.is_some() {
            return None;
        }
        self.feed.as_ref()?.older_request()
    }

    fn show(&mut self) {
        // A chat opened before its workspace connected says nothing yet.
        if self.input.link.is_none() {
            return;
        }
        let target = self.input.target.as_ref();
        // The state that arrives with the messages, so a turn that ended
        // shows with its reply.
        let snapshot = self.feed.as_ref().and_then(AgentConversationFeed::snapshot);
        self.conversation.status = target.map(|target| match &self.subagent {
            Some(_) if self.working => AgentStatus::Running,
            Some(_) => AgentStatus::Idle,
            None => snapshot.map_or(target.status, |snapshot| snapshot.state),
        });
        self.conversation.asking = target
            .filter(|_| self.subagent.is_none())
            .and_then(|target| target.asking.clone());
        let start = self.conversation.start;
        let count = start + self.conversation.messages.len() as u64;
        // History shrank past the page: reopen at its latest.
        if self.from >= count {
            self.reading_earlier = false;
        }
        if !self.reading_earlier {
            self.from = count.saturating_sub(PAGE);
        }
        let from = self.from.max(start);
        let mut chat = self.timeline.update(&self.conversation, from);
        chat.head["generation"] = json!(self.generation);
        chat.head["loaded"] = json!(self.loaded || target.is_none());
        chat.head["earlier"] = json!(from > start || self.conversation.earlier);
        if self.subagent.is_some() {
            chat.head["canReceivePrompt"] = json!(false);
        }
        let changed = match &self.shown {
            Some((head, items)) => {
                let changed = items
                    .iter()
                    .zip(&chat.items)
                    .take_while(|(a, b)| a == b)
                    .count();
                if *head == chat.head && changed == items.len() && changed == chat.items.len() {
                    return;
                }
                changed
            }
            None => 0,
        };
        let mut event = chat.head.clone();
        event["kind"] = json!("chat");
        event["from"] = json!(changed);
        event["items"] = json!(chat.items[changed..]);
        self.shown = Some((chat.head, chat.items));
        self.bridge.tell(
            "view.event",
            json!({ "viewId": self.view, "json": event.to_string() }),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::EpochId;
    use cate_protocol::terminal_rpc::SessionId;

    fn terminal(generation: u64) -> TerminalResource {
        TerminalResource {
            session: SessionId {
                epoch: EpochId::new("epoch").unwrap(),
                panel: PanelId::new("p1").unwrap(),
                generation,
            },
            terminal: generation,
        }
    }

    #[tokio::test]
    async fn an_interrupt_goes_to_the_terminal_the_chat_shows_not_a_newer_one() {
        let panel = PanelId::new("p1").unwrap();
        let mut chats = Chats::default();
        let newer = || Some(terminal(2));
        assert_eq!(chats.answered("w", &panel, newer), Some(terminal(2)));

        let (input, _) = watch::channel(Input {
            link: None,
            target: Some(Target {
                terminal: terminal(1),
                status: AgentStatus::Running,
                asking: None,
            }),
        });
        let watch = Watch {
            workspace: "w".into(),
            panel: panel.clone(),
            input,
            more: mpsc::unbounded_channel().0,
            task: tokio::spawn(async {}).abort_handle(),
        };
        chats.watches.insert("view".into(), watch);
        assert_eq!(chats.answered("w", &panel, newer), Some(terminal(1)));
    }
}
