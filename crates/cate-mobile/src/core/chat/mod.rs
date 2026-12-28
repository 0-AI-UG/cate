//! The agent chats the app shows (Electron's `mobile/core/conversations`):
//! each follows a panel's agent conversation and prompt queue, and tells the
//! app what changed as `chat` view events. A chat opens with its latest
//! messages; earlier ones are added as the person scrolls up.

mod timeline;

use super::{
    ask::{CLOSED, Workspace},
    bridge::Bridge,
    workspaces::Workspaces,
};
use cate_client::{AgentConversationFeed, panel_agent_entry};
use cate_model::{AgentStatus, PanelId};
use cate_protocol::{
    agent_rpc::{self as rpc, ConversationMessage},
    external_api::TerminalResource,
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, future::Future, pin::Pin, time::Duration};
use timeline::{Conversation, Timeline};
use tokio::{
    sync::{mpsc, watch},
    time::sleep,
};

/// Messages a chat opens with, and adds each time it is scrolled up.
const PAGE: u64 = 10;
/// How often the prompts on their way are read.
const PROMPTS: Duration = Duration::from_millis(700);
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
}

impl Chats {
    pub(super) fn watch(
        &mut self,
        bridge: Bridge,
        view: String,
        workspace: String,
        panel: PanelId,
        pending: Option<String>,
    ) {
        let (input, inputs) = watch::channel(Input::default());
        let (more, mores) = mpsc::unbounded_channel();
        let chat = Reading::new(bridge, view.clone(), pending);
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
    fn new(bridge: Bridge, view: String, pending: Option<String>) -> Self {
        Self {
            bridge,
            view,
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
        let (mut poll_wait, mut prompt_wait) = (Duration::ZERO, Duration::ZERO);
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
                if prompts.is_none() {
                    let (link, terminal) = (link.clone(), target.terminal.clone());
                    let wait = prompt_wait;
                    prompts = Some(Box::pin(async move {
                        sleep(wait).await;
                        link.call::<rpc::TerminalPrompts>(&terminal).await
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
                    } else if relinked {
                        self.feed = self.feed.take().map(|feed| {
                            AgentConversationFeed::new(feed.request().terminal)
                        });
                        poll = None;
                        older = None;
                        prompts = None;
                    }
                    self.show();
                }
                update = answer(&mut poll) => {
                    poll_wait = Duration::ZERO;
                    self.loaded = true;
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
                page = answer(&mut older) => {
                    if let (Ok((request, page)), Some(feed)) = (page, &mut self.feed)
                        && feed.apply_older(&request, page) == Ok(true)
                    {
                        self.take();
                        self.show();
                    }
                }
                queue = answer(&mut prompts) => {
                    prompt_wait = PROMPTS;
                    let Ok(queue) = queue else { continue };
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
        self.provider = None;
        self.from = 0;
        self.reading_earlier = false;
        self.shown = None;
    }

    /// Takes what the feed now holds.
    fn take(&mut self) {
        let Some(feed) = &self.feed else { return };
        let Some(snapshot) = feed.snapshot() else {
            return;
        };
        // The CLI cleared or switched its conversation.
        if self
            .provider
            .is_some_and(|held| held != snapshot.generation)
        {
            self.generation += 1;
            self.timeline.reset();
            self.conversation.messages.clear();
            self.conversation.start = FIRST;
            self.from = 0;
            self.reading_earlier = false;
            self.shown = None;
        }
        self.provider = Some(snapshot.generation);
        let messages: Vec<_> = feed.messages().cloned().collect();
        let conversation = &mut self.conversation;
        if !conversation.messages.is_empty() {
            conversation.start = renumber(conversation.start, &conversation.messages, &messages);
        }
        conversation.messages = messages;
        conversation.earlier = feed.older_request().is_some() || feed.history_limit_reached();
        conversation.steps = snapshot.steps.clone();
        conversation.steps_since = snapshot.steps_since.clone();
        conversation.activity = snapshot.activity.clone();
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
        if self.from >= start {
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
        self.conversation.status =
            target.map(|target| snapshot.map_or(target.status, |snapshot| snapshot.state));
        self.conversation.asking = target.and_then(|target| target.asking.clone());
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
