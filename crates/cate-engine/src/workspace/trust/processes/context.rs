//! What flows to an agent with its prompt: the content of everything
//! connected to its panel, read when the prompt goes. The model decides what
//! of it is new and how much fits.

use super::{AgentEntry, Entry, HookPeer, Inner, State, TrustHandle, agent_entry};
use crate::{DocumentHandle, TextBuffers, repository::worktrees::editor::write_draft};
use cate_foundation::ConfinedDirectory;
use cate_model::{
    BROWSER_NEW_TAB_URL, BrowserPanelState, Document, FilePath, PanelId, PanelKind,
    relations::{
        ContextItem, Delivered, Gathered, RelationContextMode, Shown, SkillFile, context_items,
    },
};
use cate_protocol::{
    RpcError, RpcErrorCode as Code,
    agent_rpc::{
        ContextPreview, ContextPreviewRequest, ConversationRole, EditCheckout, EditHistoryRequest,
        MAX_EDIT_HISTORY_PAGE,
    },
    external_api::TerminalResource,
    trust_rpc::TrustHealth,
};
use std::{
    path::{Component, Path, PathBuf},
    time::Duration,
};
use tokio::{sync::broadcast::error::RecvError, task::JoinSet, time::timeout};

/// The agents' hooks wait for their context. Everything is read at once, so
/// this bounds all of it.
const CONTENT_TIMEOUT: Duration = Duration::from_secs(2);
/// The rows of a terminal that count as the end of its screen.
const SCREEN_ROWS: u32 = 40;
/// The characters of a conversation worth reading: more never fits.
const CONVERSATION_CHARS: usize = 7_000;
/// Pages of recorded edits a Review's files are taken from.
const REVIEW_PAGES: usize = 4;
const MAX_SKILL_BYTES: usize = 1024 * 1024;

/// What the runtime remembers of an agent's context in its conversation.
#[derive(Default)]
pub(super) struct Memory {
    delivered: Delivered,
    /// Counts the conversations, so that what was read for one that ended
    /// meanwhile is not taken for delivered.
    conversation: u64,
    /// When context last went with a prompt, in milliseconds since the epoch.
    pub(super) sent_at: Option<u64>,
    /// Context goes with the next prompt, as far as the document tells.
    pub(super) pending: bool,
}

impl Memory {
    /// A new conversation was given nothing yet.
    pub(super) fn reset(&mut self) {
        *self = Self {
            conversation: self.conversation + 1,
            pending: self.pending,
            ..Self::default()
        };
    }
}

/// A prompt that takes its context along.
pub(super) struct Request {
    panel: PanelId,
    delivered: Delivered,
    conversation: u64,
}

impl Request {
    /// None while the workspace has connections turned off.
    pub(super) fn of(inner: &Inner, agent: &AgentEntry) -> Option<Self> {
        inner.settings.panel_relations_enabled().then(|| Self {
            panel: agent.session.panel.clone(),
            delivered: agent.context.delivered.clone(),
            conversation: agent.context.conversation,
        })
    }
}

/// What runs in a terminal.
enum Live {
    Agent(&'static str, TerminalResource),
    Screen(String),
}

pub(super) fn trusted(inner: &Inner, state: &mut State) -> bool {
    let trust = inner.verify(state);
    trust.is_ok_and(|trust| trust.trusted && trust.health == TrustHealth::Ready)
}

/// What runs in the newest session of `panel`. An agent never gives its
/// screen.
fn live(state: &State, panel: &PanelId) -> Option<Live> {
    let entries = state.processes.entries.iter();
    let sessions = entries.filter_map(|(id, entry)| {
        let session = match &entry.credential {
            Some(credential) => credential.session()?,
            None => entry.agent.as_ref()?.session.clone(),
        };
        (&session.panel == panel).then_some((session, id.number(), entry))
    });
    let (session, terminal, entry) = sessions.max_by_key(|(session, terminal, entry)| {
        (entry.child.is_some(), session.generation, *terminal)
    })?;
    if let Some(agent) = entry.agent.as_ref().filter(|_| entry.child.is_some()) {
        let name = agent.activity.provider().definition().display_name;
        return Some(Live::Agent(name, TerminalResource { session, terminal }));
    }
    let text = Entry::visible_screen(entry)?.read_text(Some(SCREEN_ROWS));
    Some(Live::Screen(text.text.trim_end().to_owned()))
}

fn path_text(path: &FilePath) -> String {
    match path {
        FilePath::Utf8(path) => path.clone(),
        FilePath::UnixBytes(bytes) => String::from_utf8_lossy(bytes).into_owned(),
        FilePath::WindowsUtf16(units) => String::from_utf16_lossy(units),
    }
}

/// The open tabs of a browser, the active one marked. Pages retitle
/// themselves, so only other addresses are news.
fn tabs(document: &Document, panel: &PanelId) -> Gathered {
    let browser = document.panels.get(panel);
    let Some(state) = browser.and_then(|panel| BrowserPanelState::from_panel(panel).ok()) else {
        return Gathered::Nothing;
    };
    let pages = state
        .tabs
        .iter()
        .filter(|tab| tab.url != BROWSER_NEW_TAB_URL);
    let list = |titled: bool| {
        let lines = pages.clone().map(|tab| {
            let mark = if tab.id == state.active_tab { '*' } else { '-' };
            let title = serde_json::to_string(tab.title.as_deref().unwrap_or_default())
                .expect("strings serialize");
            match titled {
                true => format!("{mark} {title} {}", tab.url),
                false => format!("{mark} {}", tab.url),
            }
        });
        lines.collect::<Vec<_>>().join("\n")
    };
    Gathered::Shown(Shown {
        shows: "its open tabs (* is the active one)",
        text: list(true),
        news: Some(list(false)),
        keep_end: false,
        rest: Some(format!("cate browser tab list --panel {}", panel.as_str())),
    })
}

/// Where the file of an installed skill lies in a checkout.
fn skill_path(name: &str) -> Option<PathBuf> {
    let mut parts = Path::new(name).components();
    let one = matches!(
        (parts.next(), parts.next()),
        (Some(Component::Normal(_)), None)
    );
    one.then(|| Path::new(".cate/skills").join(name).join("SKILL.md"))
}

/// A skill as an agent in `checkout` reads it: its copy there, else that of
/// the workspace itself.
fn skill(root: &Path, checkout: Option<&Path>, name: &str) -> Gathered {
    let read = |directory: &Path| {
        let path = skill_path(name)?;
        let bytes = ConfinedDirectory::open(directory).ok()?;
        let bytes = bytes.read(&path, MAX_SKILL_BYTES).ok()?;
        let description = crate::skill_catalog::skill_description(&String::from_utf8_lossy(&bytes));
        Some((path, description))
    };
    let here = read(checkout.unwrap_or(root));
    let found = match (here, checkout) {
        (Some((path, description)), _) => Some((path, description)),
        (None, Some(_)) => read(root).map(|(path, description)| (root.join(path), description)),
        (None, None) => None,
    };
    found.map_or(Gathered::Nothing, |(path, description)| {
        Gathered::Skill(SkillFile {
            path: path.to_string_lossy().into_owned(),
            description,
        })
    })
}

fn has_skill(root: &Path, name: &str) -> bool {
    skill_path(name).is_some_and(|path| root.join(path).is_file())
}

/// Where the agent of `panel` works, when that is not the workspace itself.
fn checkout(document: &Document, panel: &PanelId) -> Option<PathBuf> {
    let worktree = document.panels.get(panel)?.worktree.as_ref()?;
    Some(PathBuf::from(&document.worktrees.get(worktree)?.path))
}

impl TrustHandle {
    /// Everything that flows to the panel, whatever its mode and what was
    /// delivered. It changes nothing, and nothing is read before the project
    /// is trusted.
    pub(crate) async fn preview_relation_context(
        &self,
        document: &DocumentHandle,
        texts: &TextBuffers,
        ContextPreviewRequest { panel, draft }: ContextPreviewRequest,
    ) -> Result<ContextPreview, RpcError> {
        let refused = |code, message: &str| RpcError {
            code,
            message: message.into(),
        };
        let gone = || refused(Code::Gone, "relation context is unavailable");
        let work = |inner: &Inner, state: &mut State| {
            (
                trusted(inner, state),
                inner.settings.panel_relations_enabled(),
            )
        };
        let (trusted, enabled) = self.caller_work(work).await.map_err(|_| gone())?;
        if !trusted {
            return Err(refused(
                Code::Unauthorized,
                "trust the project before reading what flows to its agents",
            ));
        }
        if !enabled {
            return Ok(ContextPreview {
                text: None,
                file: None,
            });
        }
        let snapshot = document.snapshot().await.map_err(|_| gone())?;
        let document = &snapshot.document;
        let gathered = self.gather(document, &panel).await;
        let root = self.workspace_root();
        let news = Delivered::default().compile(
            document,
            &panel,
            &root.to_string_lossy(),
            gathered,
            false,
        );
        let text = news.text;
        let mut file = None;
        if let Some((text, record)) = text.clone().zip(document.panels.get(&panel))
            && draft
        {
            // An editor beside the panel shows it, so it lies in its checkout.
            let mut editor = record.clone();
            editor.kind = PanelKind::Editor;
            let path = write_draft(root, document, &editor, texts, text).await?;
            file = serde_json::from_value(path).ok();
        }
        Ok(ContextPreview { text, file })
    }

    /// The context of a prompt the agent just took, compiled from the
    /// document as it is now and remembered as delivered. `once` turns off
    /// when something went.
    pub(super) async fn consume_relation_context(
        &self,
        digest: [u8; 32],
        peer: HookPeer,
        request: Request,
        document: &DocumentHandle,
    ) -> Option<String> {
        // A document that cannot be read leaves the prompt without context
        // rather than failing the hook.
        let snapshot = document.snapshot().await.ok()?;
        let panel = &request.panel;
        let mode = RelationContextMode::of(snapshot.document.panels.get(panel)?);
        if mode == RelationContextMode::Off {
            return None;
        }
        let gathered = self.gather(&snapshot.document, panel).await;
        let root = self.workspace_root();
        let news = request.delivered.compile(
            &snapshot.document,
            panel,
            &root.to_string_lossy(),
            gathered,
            mode == RelationContextMode::Auto,
        );
        let (delivered, conversation) = (news.delivered, request.conversation);
        let sent = news.text.is_some();
        // Remembered only for the agent that asked. A busy worker leaves the
        // next prompt to send the same again.
        let _ = self
            .caller_work(move |inner, state| {
                let agent = agent_entry(inner, state, digest, peer).ok();
                let Some(agent) = agent.and_then(|entry| entry.agent.as_mut()) else {
                    return;
                };
                if agent.context.conversation == conversation {
                    agent.context.delivered = delivered;
                }
                if sent {
                    let now = jiff::Timestamp::now().as_millisecond();
                    agent.context.sent_at = u64::try_from(now).ok();
                }
                inner.process_activity_changed(state);
            })
            .await;
        if sent && mode == RelationContextMode::Once {
            let _ = document.end_once_context(request.panel).await;
        }
        news.text
    }

    /// The content of everything that flows to `panel`, read side by side.
    async fn gather(&self, document: &Document, panel: &PanelId) -> Vec<(ContextItem, Gathered)> {
        let items = context_items(document, panel);
        let mut reads = JoinSet::new();
        for (index, item) in items.iter().enumerate() {
            let kind = |id: &PanelId| document.panels.get(id).map(|panel| panel.kind);
            let trust = self.clone();
            match item {
                ContextItem::Receiver(id) => {
                    let id = id.clone();
                    reads.spawn(async move { (index, trust.receiver(id).await) });
                }
                ContextItem::Panel(id) if kind(id) == Some(PanelKind::Terminal) => {
                    let id = id.clone();
                    reads.spawn(async move { (index, trust.terminal(id).await) });
                }
                ContextItem::Panel(id) if kind(id) == Some(PanelKind::Review) => {
                    let panel = &document.panels[id];
                    let checkout = panel.worktree.clone();
                    let source = cate_model::review::review_source(panel, checkout.as_ref());
                    let among = document.reviewed_panels(panel);
                    let request = EditHistoryRequest {
                        checkout: Some(EditCheckout::of(checkout.as_ref())),
                        source,
                        before: None,
                        limit: MAX_EDIT_HISTORY_PAGE,
                    };
                    reads.spawn(async move {
                        let shown = |panel: &PanelId| {
                            among.as_ref().is_none_or(|among| among.contains(panel))
                        };
                        (index, trust.reviewed(request, shown).await)
                    });
                }
                ContextItem::Skill(name) => {
                    let (root, name) = (self.workspace_root().to_owned(), name.clone());
                    let checkout = checkout(document, panel);
                    reads.spawn(async move {
                        let read = move || skill(&root, checkout.as_deref(), &name);
                        let read = timeout(CONTENT_TIMEOUT, tokio::task::spawn_blocking(read));
                        let skill = read.await.ok().and_then(Result::ok);
                        (index, skill.unwrap_or(Gathered::Nothing))
                    });
                }
                _ => {}
            }
        }
        let read = |item: &ContextItem| match item {
            ContextItem::Panel(id) => tabs(document, id),
            _ => Gathered::Nothing,
        };
        let mut gathered: Vec<_> = items
            .into_iter()
            .map(|item| {
                let read = read(&item);
                (item, read)
            })
            .collect();
        while let Some(read) = reads.join_next().await {
            if let Ok((index, read)) = read {
                gathered[index].1 = read;
            }
        }
        gathered
    }

    async fn live(&self, panel: PanelId) -> Option<Option<Live>> {
        let work = move |inner: &Inner, state: &mut State| {
            trusted(inner, state).then(|| live(state, &panel))
        };
        timeout(CONTENT_TIMEOUT, self.caller_work(work))
            .await
            .ok()?
            .ok()?
    }

    async fn receiver(&self, panel: PanelId) -> Gathered {
        match self.live(panel).await {
            Some(Some(Live::Agent(name, _))) => Gathered::Agent {
                name,
                messages: None,
            },
            _ => Gathered::Nothing,
        }
    }

    /// An agent gives its conversation, any other terminal the end of its
    /// screen.
    async fn terminal(&self, panel: PanelId) -> Gathered {
        let rest = format!("cate terminal read --panel {}", panel.as_str());
        let (name, target) = match self.live(panel).await {
            None => return Gathered::Unread,
            Some(None) => return Gathered::Nothing,
            Some(Some(Live::Screen(text))) => {
                return Gathered::Shown(Shown {
                    shows: "the end of its screen",
                    text,
                    keep_end: true,
                    rest: Some(rest),
                    news: None,
                });
            }
            Some(Some(Live::Agent(name, target))) => (name, target),
        };
        let read = self.latest_messages(target, CONVERSATION_CHARS);
        let messages = timeout(CONTENT_TIMEOUT, read).await.ok();
        let messages = messages.and_then(Result::ok).map(|messages| {
            let messages = messages.into_iter();
            messages
                .map(|message| (message.role == ConversationRole::User, message.text))
                .collect()
        });
        Gathered::Agent { name, messages }
    }

    /// The files of the recorded edits a Review shows, the latest first.
    async fn reviewed(
        &self,
        mut request: EditHistoryRequest,
        shown: impl Fn(&PanelId) -> bool,
    ) -> Gathered {
        let read = async {
            let mut files: Vec<String> = Vec::new();
            for _ in 0..REVIEW_PAGES {
                let page = self.read_edit_page(request.clone()).await?;
                let edits = page.records.iter();
                let edits = edits.filter(|edit| shown(&edit.source.panel));
                for file in edits.flat_map(|edit| &edit.files) {
                    let path = path_text(&file.changed.path);
                    if !files.contains(&path) {
                        files.push(path);
                    }
                }
                request.before = page.next;
                if request.before.is_none() {
                    break;
                }
            }
            Ok::<_, RpcError>(files)
        };
        match timeout(CONTENT_TIMEOUT, read).await {
            Ok(Ok(files)) => Gathered::Shown(Shown {
                shows: "the changed files it lists",
                text: files.join("\n"),
                keep_end: false,
                rest: None,
                news: None,
            }),
            _ => Gathered::Unread,
        }
    }

    /// Whether any terminal shows an agent. A driver that only serves agents
    /// leaves the state alone without one, so it refuses no request.
    pub(super) fn has_agents(&self) -> bool {
        let shown = self.inner.agent_activity.borrow();
        shown
            .as_ref()
            .is_some_and(|shown| !shown.entries.is_empty())
    }

    /// Keeps up to date which agents get context with their next prompt.
    pub(crate) async fn drive_pending_context(&self, document: DocumentHandle) {
        let mut agents = self.agent_changes();
        let mut settings = self.inner.settings.clone();
        'subscribed: while let Ok(mut changes) = document.subscribe().await {
            loop {
                agents.borrow_and_update();
                let Ok(snapshot) = document.snapshot().await else {
                    return;
                };
                if self.has_agents() {
                    let root = self.workspace_root().to_owned();
                    let updated = self.driver_work(move |inner, state| {
                        let enabled = inner.settings.panel_relations_enabled();
                        let text = root.to_string_lossy();
                        let installed = |name: &str| has_skill(&root, name);
                        for entry in state.processes.entries.values_mut() {
                            let live = entry.child.is_some();
                            let Some(agent) = &mut entry.agent else {
                                continue;
                            };
                            agent.context.pending = enabled
                                && live
                                && agent.hooks_issue().is_none()
                                && agent.context.delivered.pending(
                                    &snapshot.document,
                                    &agent.session.panel,
                                    &text,
                                    &installed,
                                );
                        }
                        inner.process_activity_changed(state);
                    });
                    let _ = updated.await;
                }
                tokio::select! {
                    event = changes.events.recv() => match event {
                        Ok(_) => {}
                        Err(RecvError::Lagged(_)) => continue 'subscribed,
                        Err(RecvError::Closed) => return,
                    },
                    changed = agents.changed() => if changed.is_err() { return },
                    changed = settings.changed() => if changed.is_err() { return },
                }
            }
        }
    }
}
