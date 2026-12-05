use super::terminal_keys::TerminalInput;
use cate_client::{
    DocumentConnectionId, DocumentConnectionState, ScreenViewId, ScreenViewState,
    TerminalSearchFailure, TerminalSearchId, TerminalSearchResult, TerminalTextReadId, TrustState,
};
use cate_desktop::LocalReconnectSession;
use cate_model::{AgentProvider, PanelId};
use cate_protocol::{
    RpcErrorCode,
    agent_rpc::{ConversationMessage, LiveUsageSnapshot, PromptAction, PromptChange, PromptQueue},
    external_api::TerminalResource,
    screen_rpc::ScreenExit,
    terminal_rpc::{
        ContinueShellRequest, ForegroundProgram, LaunchPalette, ResumeAgentRequest, SessionId,
        SessionInfo, SessionState, ShellLaunchRequest, TerminalClipboard, TerminalInfo,
        TerminalSearchDirection, TerminalSelection, TerminalTextPoint,
    },
    terminal_screen::{Cursor, Frame, MAX_HISTORY_OFFSET, Size, modes},
};
use std::{collections::BTreeMap, sync::Arc, time::Duration};
use tokio::{sync::oneshot, time::Instant};

#[cfg(test)]
mod auto_start_test;
#[cfg(test)]
mod continuation_test;

const BUSY: &str = "Another terminal action is still running. Try again.";

#[derive(Clone, PartialEq, Eq)]
pub(super) struct TerminalCopyScope {
    pub panel: PanelId,
    pub cursor: Cursor,
    pub selection: TerminalSelection,
}

struct PendingCopy {
    read: TerminalTextReadId,
    scope: TerminalCopyScope,
    reply: oneshot::Sender<Option<String>>,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct TerminalPane {
    pub session: SessionInfo,
    pub frame: Option<Arc<Frame>>,
    pub writable: bool,
    pub failed: bool,
    pub scrolling: bool,
    pub continuation_attachment: Option<Arc<ContinuationAttachment>>,
    pub find: Option<TerminalFind>,
    pub conversation: Option<Arc<ConversationPane>>,
    pub usage: Option<Arc<LiveUsagePane>>,
    pub prompt_queue: Option<Arc<PromptQueuePane>>,
    /// The program the shell runs in the foreground, from the runtime's
    /// terminal catalog.
    pub foreground: Option<ForegroundProgram>,
    /// The latest clipboard text a program set (OSC 52).
    pub clipboard: Option<TerminalClipboard>,
    /// Listening TCP ports in the terminal's process tree, from the
    /// runtime's catalog.
    pub ports: Vec<u16>,
    /// How the terminal's program ended, from the runtime's catalog.
    pub exit: Option<ScreenExit>,
    /// This client's start of the shell failed before the runtime launched it.
    pub launch_failed: bool,
    /// A session action changed this session since the catalog was read:
    /// the pane shows its last known state until the catalog refreshes.
    pub pending: bool,
}

pub(super) struct ContinuationAttachment(pub DocumentConnectionId);

impl PartialEq for ContinuationAttachment {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}

impl Eq for ContinuationAttachment {}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct ShellContinuation {
    pub attachment: Arc<ContinuationAttachment>,
    pub request: ContinueShellRequest,
}

#[derive(PartialEq, Eq)]
pub(super) struct PromptQueuePane {
    pub target: TerminalResource,
    pub queue: Option<PromptQueue>,
    pub changing: bool,
    pub error: Option<RpcErrorCode>,
    pub accepted: Option<PromptChange>,
}

#[derive(Clone)]
pub(super) enum PromptQueueAction {
    Retry,
    Change { revision: u64, action: PromptAction },
}

#[derive(PartialEq, Eq)]
pub(super) struct ConversationPane {
    pub provider: Option<AgentProvider>,
    pub provider_title: Option<String>,
    generation: Option<u64>,
    pub messages: Vec<ConversationMessage>,
    pub loading: bool,
    pub older: bool,
    pub loading_older: bool,
    pub history_limit: bool,
    pub error: Option<RpcErrorCode>,
    pub steps: Vec<cate_model::AgentStep>,
    pub steps_since: Option<String>,
}

#[derive(Clone, Copy)]
pub(super) enum ConversationAction {
    Open,
    Close,
    Older,
    Retry,
}

#[derive(Clone, Copy)]
pub(super) enum UsageAction {
    Open,
    Close,
    Refresh,
}

#[derive(PartialEq, Eq)]
pub(super) struct LiveUsagePane {
    pub target: TerminalResource,
    attachment: DocumentConnectionId,
    conversation_generation: u64,
    pub result: Option<Result<LiveUsageSnapshot, RpcErrorCode>>,
}

impl LiveUsagePane {
    fn is_current(
        &self,
        attachment: Option<(DocumentConnectionId, cate_model::EpochId)>,
        conversation: Option<(&TerminalResource, u64)>,
        session: Option<&SessionInfo>,
    ) -> bool {
        attachment
            .is_some_and(|(id, epoch)| id == self.attachment && epoch == self.target.session.epoch)
            && conversation == Some((&self.target, self.conversation_generation))
            && session.is_some_and(|session| {
                session.state == SessionState::Running
                    && session.id == self.target.session
                    && session.terminal == Some(self.target.terminal)
            })
    }

    fn admit_reply(
        &self,
        reply: Result<LiveUsageSnapshot, RpcErrorCode>,
    ) -> Result<LiveUsageSnapshot, RpcErrorCode> {
        let snapshot = reply?;
        if snapshot.generation != self.conversation_generation {
            return Err(RpcErrorCode::Conflict);
        }
        Ok(snapshot)
    }
}

impl TerminalPane {
    /// A session this client does not show: no screen, input or find, only
    /// its state and catalog facts.
    fn screenless(client: &LocalReconnectSession, session: SessionInfo) -> Self {
        let entry = catalog_entry(client, &session);
        Self {
            foreground: entry
                .and_then(|entry| entry.foreground.clone())
                .filter(|_| session.state == SessionState::Running),
            // Tracked so showing the terminal later does not replay it.
            clipboard: entry.and_then(|entry| entry.clipboard.clone()),
            exit: entry.and_then(|entry| entry.exit),
            ports: entry.map(|entry| entry.ports.clone()).unwrap_or_default(),
            session,
            frame: None,
            writable: false,
            failed: false,
            scrolling: false,
            continuation_attachment: None,
            find: None,
            conversation: None,
            usage: None,
            prompt_queue: None,
            launch_failed: false,
            pending: false,
        }
    }

    /// Whether the session still owns a process: closing it removes the
    /// panel, while a finished one closes recoverably.
    pub fn live(&self) -> bool {
        !matches!(self.session.state, SessionState::Exited)
    }

    pub fn resource(&self) -> Option<TerminalResource> {
        Some(TerminalResource {
            session: self.session.id.clone(),
            terminal: self.session.terminal?,
        })
    }

    pub fn can_start(&self) -> bool {
        matches!(
            self.session.state,
            SessionState::Idle | SessionState::Stopped
        )
    }

    /// The runtime never launched this terminal: the client starts its
    /// shell, as the legacy view did on mount.
    pub fn awaits_start(&self) -> bool {
        self.session.state == SessionState::Idle
            && self.session.launch_operation == 0
            && !self.launch_failed
    }

    /// A launch was answered, or failed, but left the terminal idle.
    pub fn start_failed(&self) -> bool {
        self.session.state == SessionState::Idle
            && (self.session.launch_operation > 0 || self.launch_failed)
    }

    pub fn resume_request(&self) -> Option<ResumeAgentRequest> {
        if self.session.state != SessionState::Exited
            || !self.session.can_resume_agent
            || self.scrolling
            || self.failed
        {
            return None;
        }
        let frame = self.frame.as_ref()?;
        if frame.metadata.blocked
            || frame.cursor.epoch != self.session.id.epoch
            || self.session.terminal != Some(frame.cursor.terminal)
        {
            return None;
        }
        Some(ResumeAgentRequest {
            session: self.session.id.clone(),
            operation: self.session.continue_operation.checked_add(1)?,
            source: frame.cursor.clone(),
        })
    }

    pub fn continue_shell_request(&self) -> Option<ShellContinuation> {
        let attachment = self.continuation_attachment.as_ref()?;
        let frame = self.frame.as_ref()?;
        if self.session.state != SessionState::Exited
            || !self.session.can_continue
            || self.scrolling
            || self.failed
            || frame.metadata.blocked
            || frame.cursor.viewport != 0
            || self.session.terminal != Some(frame.cursor.terminal)
        {
            return None;
        }
        let request = ContinueShellRequest {
            session: self.session.id.clone(),
            operation: self.session.continue_operation.checked_add(1)?,
            source: frame.cursor.clone(),
        };
        request.valid().then(|| ShellContinuation {
            attachment: Arc::clone(attachment),
            request,
        })
    }
}

pub(super) type TerminalPanes = Arc<BTreeMap<PanelId, TerminalPane>>;

pub(super) enum TerminalSearchAction {
    Find {
        session: SessionId,
        cursor: Cursor,
        query: Arc<str>,
        direction: TerminalSearchDirection,
    },
    Close(SessionId),
}

#[derive(Clone, Copy)]
pub(super) enum TerminalScroll {
    Rows(i16),
    PageUp,
    PageDown,
    Live,
}

impl TerminalScroll {
    fn target(self, offset: u16, viewport_rows: u16, history_lines: u16) -> u16 {
        let page = viewport_rows.saturating_sub(1).max(1);
        let requested = match self {
            Self::Rows(rows) => offset.saturating_add_signed(rows),
            Self::PageUp => offset.saturating_add(page),
            Self::PageDown => offset.saturating_sub(page),
            Self::Live => 0,
        };
        requested.min(history_lines).min(MAX_HISTORY_OFFSET)
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct TerminalFind {
    pub query: Arc<str>,
    pub state: TerminalFindState,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) enum TerminalFindState {
    Pending,
    Found {
        source: Cursor,
        selection: TerminalSelection,
        offset: u16,
        wrapped: bool,
    },
    Empty(Cursor),
    Failed(&'static str),
}

impl TerminalFindState {
    pub fn highlight(&self, frame: &Frame) -> Option<&TerminalSelection> {
        match self {
            Self::Found {
                source,
                selection,
                offset,
                ..
            } if same_revision(source, &frame.cursor) && *offset == frame.cursor.viewport => {
                Some(selection)
            }
            _ => None,
        }
    }

    pub fn status(&self, frame: Option<&Frame>) -> &'static str {
        match self {
            Self::Pending => "Searching terminal…",
            Self::Found { source, .. } | Self::Empty(source)
                if frame.is_some_and(|frame| !same_revision(source, &frame.cursor)) =>
            {
                "Terminal output changed. Search again."
            }
            Self::Found { .. } if frame.is_none_or(|frame| self.highlight(frame).is_none()) => {
                "Loading match…"
            }
            Self::Found { wrapped: true, .. } => "Match found (wrapped)",
            Self::Found { .. } => "Match found",
            Self::Empty(_) => "No matches",
            Self::Failed(message) => message,
        }
    }
}

fn same_revision(previous: &Cursor, current: &Cursor) -> bool {
    previous.epoch == current.epoch
        && previous.terminal == current.terminal
        && previous.revision == current.revision
}

struct TerminalView {
    terminal: u64,
    id: ScreenViewId,
    find: Option<TerminalFind>,
    frame: Option<Arc<Frame>>,
    /// The theme colors this view last sent to its live screen.
    palette: Option<LaunchPalette>,
}

struct PendingFind {
    panel: PanelId,
    view: ScreenViewId,
    cursor: Cursor,
    query: Arc<str>,
    direction: TerminalSearchDirection,
    origin: Option<TerminalTextPoint>,
    id: TerminalSearchId,
    retries: usize,
    retry_at: Option<Instant>,
}

impl PendingFind {
    fn defer(&mut self, reason: &TerminalSearchFailure, now: Instant) -> bool {
        if !matches!(reason, TerminalSearchFailure::Remote(error) if error.code == RpcErrorCode::ResourceExhausted)
        {
            return false;
        }
        let Some(&delay) = [100, 200, 400].get(self.retries) else {
            return false;
        };
        self.retries += 1;
        self.retry_at = Some(now + Duration::from_millis(delay));
        true
    }
}

fn find_frame<'a>(
    client: &'a LocalReconnectSession,
    view: ScreenViewId,
    cursor: &Cursor,
) -> Option<&'a Frame> {
    let screens = client.session().screens();
    screens.frame(view).filter(|frame| {
        !frame.metadata.blocked
            && frame.cursor == *cursor
            && matches!(
                screens.state(view),
                Some(ScreenViewState::Live | ScreenViewState::Ended)
            )
    })
}

impl TerminalView {
    fn new(terminal: u64, id: ScreenViewId) -> Self {
        Self {
            terminal,
            id,
            find: None,
            frame: None,
            palette: None,
        }
    }

    fn update_frame(&mut self, state: Option<ScreenViewState>, frame: Option<&Frame>) -> bool {
        let scrolling = state == Some(ScreenViewState::Scrolling)
            || (state == Some(ScreenViewState::Loading) && self.frame.is_some());
        match frame {
            Some(frame) if !frame.metadata.blocked => {
                if self
                    .frame
                    .as_ref()
                    .is_none_or(|old| old.cursor != frame.cursor)
                {
                    self.frame = Some(Arc::new(frame.clone()));
                }
            }
            // Only a viewport replacement on this view may display its old frame.
            None if scrolling => {}
            _ => self.frame = None,
        }
        scrolling
    }
}

#[derive(Default)]
pub(super) struct TerminalViews {
    views: BTreeMap<PanelId, TerminalView>,
    panes: TerminalPanes,
    continuation_attachment: Option<Arc<ContinuationAttachment>>,
    pending_find: Option<PendingFind>,
    pending_copy: Option<PendingCopy>,
    conversation: Option<Arc<ConversationPane>>,
    usage: Option<Arc<LiveUsagePane>>,
    prompt_queue: Option<Arc<PromptQueuePane>>,
    /// Sessions this client already started on its own.
    auto_started: Vec<SessionId>,
    /// Started sessions whose launch failed before the runtime ran a shell.
    failed_starts: Vec<SessionId>,
    /// Retries of a failed launch pressed while another terminal action held
    /// the runtime; `auto_start` sends them once the slot is free.
    retry_starts: Vec<SessionId>,
    /// The app theme's terminal colors for new launches, so a shell's color
    /// queries (OSC 4/10/11/12) answer them; xterm defaults until set.
    launch_palette: Option<LaunchPalette>,
}

impl TerminalViews {
    pub fn set_launch_palette(&mut self, palette: LaunchPalette) {
        self.launch_palette = Some(palette);
    }

    fn launch_palette(&self) -> LaunchPalette {
        self.launch_palette.clone().unwrap_or_else(default_palette)
    }

    pub fn refresh(client: &mut LocalReconnectSession) {
        if ready(client) {
            let _ = client.refresh_terminal_sessions();
            let _ = client.refresh_terminals();
        }
    }

    pub fn reconcile(&mut self, client: &mut LocalReconnectSession, wanted: &[PanelId]) {
        let session = client.session();
        // A session action leaves the last catalog in place, its session
        // marked pending, so screens stay mounted until the refresh.
        let (catalog, pending) = if ready(client) {
            let epoch = session.core().projection().map(|p| &p.confirmed().epoch);
            session
                .terminal_sessions()
                .last_catalog()
                .filter(|(catalog, _)| Some(&catalog.epoch) == epoch)
                .map_or((None, None), |(catalog, pending)| {
                    (Some(catalog), pending.cloned())
                })
        } else {
            (None, None)
        };
        let matching: BTreeMap<_, _> = catalog
            .into_iter()
            .flat_map(|catalog| &catalog.sessions)
            .filter(|info| wanted.contains(&info.id.panel))
            .take(cate_client::MAX_CLIENT_SCREENS)
            .map(|info| (info.id.panel.clone(), info.clone()))
            .collect();
        let screenless: Vec<SessionInfo> = catalog
            .into_iter()
            .flat_map(|catalog| &catalog.sessions)
            .filter(|info| !matching.contains_key(&info.id.panel))
            .cloned()
            .collect();
        let conversation = client.agent_conversation_connection();
        if conversation.target().is_some_and(|target| {
            !matching.get(&target.session.panel).is_some_and(|session| {
                session.id == target.session && session.terminal == Some(target.terminal)
            })
        }) {
            conversation.select(None);
        }
        conversation.observe();
        if conversation.take_changed() || conversation.target().is_none() {
            self.conversation = conversation.feed().map(|feed| {
                Arc::new(ConversationPane {
                    provider: feed.snapshot().map(|snapshot| snapshot.provider),
                    provider_title: feed
                        .snapshot()
                        .and_then(|snapshot| snapshot.provider_title.clone()),
                    generation: feed.snapshot().map(|snapshot| snapshot.generation),
                    messages: feed.messages().cloned().collect(),
                    loading: feed.snapshot().is_none() && conversation.error().is_none(),
                    older: feed.older_request().is_some(),
                    loading_older: conversation.loading_older(),
                    history_limit: feed.history_limit_reached(),
                    error: conversation.error(),
                    steps: feed.steps().to_vec(),
                    steps_since: feed
                        .snapshot()
                        .and_then(|snapshot| snapshot.steps_since.clone()),
                })
            });
        }
        let conversation_panel = conversation
            .target()
            .map(|target| target.session.panel.clone());
        let conversation_target = conversation.target().cloned();
        let conversation_generation = self.conversation.as_ref().and_then(|pane| pane.generation);
        let prompts = client.agent_prompt_connection();
        prompts.select(prompt_lane(conversation_target.as_ref(), &matching));
        prompts.observe();
        let accepted = prompts.take_accepted_change();
        if prompts.take_changed() || accepted.is_some() || prompts.target().is_none() {
            self.prompt_queue = prompts.target().map(|target| {
                Arc::new(PromptQueuePane {
                    target: target.clone(),
                    queue: prompts.queue().cloned(),
                    changing: prompts.changing(),
                    error: prompts.error(),
                    accepted: accepted.or_else(|| {
                        self.prompt_queue
                            .as_ref()
                            .filter(|pane| &pane.target == target)
                            .and_then(|pane| pane.accepted.clone())
                    }),
                })
            });
        }
        let prompt_panel = prompts.target().map(|target| target.session.panel.clone());
        self.reconcile_usage(
            client,
            &matching,
            conversation_target.as_ref().zip(conversation_generation),
        );
        let hidden_screen = conversation_panel.as_ref().or(prompt_panel.as_ref());
        let previous = &self.panes;
        self.views.retain(|panel, view| {
            if hidden_screen != Some(panel)
                && matching.get(panel).is_some_and(|info| {
                    info.terminal == Some(view.terminal)
                        && previous
                            .get(panel)
                            .is_some_and(|pane| pane.session.id == info.id)
                })
                && client.session().screens().state(view.id).is_some()
            {
                true
            } else {
                client.close_screen(view.id);
                false
            }
        });
        self.reconcile_copy(client, wanted);
        if self.pending_find.as_ref().is_some_and(|pending| {
            self.views
                .get(&pending.panel)
                .is_none_or(|view| view.id != pending.view)
        }) {
            self.cancel_find(client);
        }
        if let Some(result) = client.take_terminal_search() {
            self.finish_find(client, result);
        }
        self.retry_find(client);
        let previous = &self.panes;
        let attachment = client.agent_notification_connection().map(|(id, _)| id);
        if self.continuation_attachment.as_ref().map(|scope| scope.0) != attachment {
            self.continuation_attachment =
                attachment.map(|id| Arc::new(ContinuationAttachment(id)));
        }
        let mut panes = BTreeMap::new();
        for (panel, info) in matching {
            if hidden_screen != Some(&panel)
                && !self.views.contains_key(&panel)
                && let Some(terminal) = info.terminal
                && let Ok(view) = client.open_screen(terminal)
            {
                self.views
                    .insert(panel.clone(), TerminalView::new(terminal, view));
            }
            let mut pane = TerminalPane {
                session: info,
                frame: None,
                writable: false,
                failed: false,
                scrolling: false,
                continuation_attachment: None,
                find: None,
                conversation: self
                    .conversation
                    .as_ref()
                    .filter(|_| Some(&panel) == conversation_panel.as_ref())
                    .cloned(),
                usage: self
                    .usage
                    .as_ref()
                    .filter(|usage| usage.target.session.panel == panel)
                    .cloned(),
                prompt_queue: self
                    .prompt_queue
                    .as_ref()
                    .filter(|_| Some(&panel) == prompt_panel.as_ref())
                    .cloned(),
                foreground: None,
                clipboard: None,
                exit: None,
                ports: Vec::new(),
                launch_failed: false,
                pending: false,
            };
            pane.pending = pending.as_ref() == Some(&pane.session.id);
            pane.launch_failed = self.failed_starts.contains(&pane.session.id);
            if let Some(entry) = catalog_entry(client, &pane.session) {
                pane.foreground = entry
                    .foreground
                    .clone()
                    .filter(|_| pane.session.state == SessionState::Running);
                pane.clipboard.clone_from(&entry.clipboard);
                pane.exit = entry.exit;
                pane.ports.clone_from(&entry.ports);
            }
            if let Some(view) = self.views.get_mut(&panel) {
                let session = client.session();
                let screens = session.screens();
                let state = screens.state(view.id);
                if state == Some(ScreenViewState::Ended) {
                    pane.continuation_attachment
                        .clone_from(&self.continuation_attachment);
                }
                pane.failed = state == Some(ScreenViewState::Failed);
                let frame = screens.frame(view.id);
                pane.scrolling = view.update_frame(state, frame);
                pane.frame.clone_from(&view.frame);
                pane.find.clone_from(&view.find);
                if let Some(frame) = frame.filter(|frame| !frame.metadata.blocked) {
                    pane.writable = state == Some(ScreenViewState::Live)
                        && session.terminals().catalog().is_some_and(|catalog| {
                            catalog.terminals.iter().any(|entry| {
                                entry.cursor.epoch == frame.cursor.epoch
                                    && entry.cursor.terminal == frame.cursor.terminal
                                    && !entry.blocked
                                    && entry.exit.is_none()
                            })
                        });
                }
            }
            // A theme change also reaches running shells' color query answers.
            if pane.writable
                && let (Some(palette), Some(view)) =
                    (&self.launch_palette, self.views.get_mut(&panel))
                && view.palette.as_ref() != Some(palette)
                && client
                    .set_terminal_palette(view.terminal, palette.clone())
                    .is_ok()
            {
                view.palette = Some(palette.clone());
            }
            panes.insert(panel, pane);
        }
        // Terminals not on screen keep a screenless pane, so their tabs can
        // name the program they run and close as live terminals do.
        for info in screenless {
            let panel = info.id.panel.clone();
            let mut pane = TerminalPane::screenless(client, info);
            pane.pending = pending.as_ref() == Some(&pane.session.id);
            panes.insert(panel, pane);
        }
        if **previous != panes {
            self.panes = Arc::new(panes);
        }
    }

    pub fn panes(&self) -> &TerminalPanes {
        &self.panes
    }

    fn reconcile_usage(
        &mut self,
        client: &mut LocalReconnectSession,
        matching: &BTreeMap<PanelId, SessionInfo>,
        conversation: Option<(&TerminalResource, u64)>,
    ) {
        let Some(usage) = &self.usage else {
            return;
        };
        if !usage.is_current(
            client.agent_notification_connection(),
            conversation,
            matching.get(&usage.target.session.panel),
        ) {
            client.cancel_live_usage();
            self.usage = None;
            return;
        }
        if let Some(result) = client.take_live_usage_reply() {
            self.usage = Some(Arc::new(LiveUsagePane {
                target: usage.target.clone(),
                attachment: usage.attachment,
                conversation_generation: usage.conversation_generation,
                result: Some(usage.admit_reply(result)),
            }));
        }
    }

    pub fn usage(
        &mut self,
        client: &mut LocalReconnectSession,
        wanted: &[PanelId],
        target: TerminalResource,
        action: UsageAction,
    ) {
        let Some((attachment, epoch)) = client.agent_notification_connection() else {
            return;
        };
        if target.session.epoch != epoch || !wanted.contains(&target.session.panel) {
            return;
        }
        let Some(conversation_generation) = self
            .panes
            .get(&target.session.panel)
            .filter(|pane| {
                pane.session.state == SessionState::Running
                    && pane.resource().as_ref() == Some(&target)
            })
            .and_then(|pane| pane.conversation.as_ref())
            .filter(|conversation| {
                conversation
                    .provider
                    .is_some_and(cate_protocol::agent_rpc::supports_live_usage)
            })
            .and_then(|conversation| conversation.generation)
        else {
            return;
        };
        let selected = self.usage.as_ref().is_some_and(|usage| {
            usage.target == target
                && usage.attachment == attachment
                && usage.conversation_generation == conversation_generation
        });
        match action {
            UsageAction::Close if selected => {
                client.cancel_live_usage();
                self.usage = None;
            }
            UsageAction::Open | UsageAction::Refresh
                if matches!(action, UsageAction::Open) || selected =>
            {
                client.cancel_live_usage();
                let result =
                    (!client.request_live_usage(&target)).then_some(Err(RpcErrorCode::Internal));
                self.usage = Some(Arc::new(LiveUsagePane {
                    target,
                    attachment,
                    conversation_generation,
                    result,
                }));
            }
            _ => {}
        }
    }

    pub fn conversation(
        &self,
        client: &mut LocalReconnectSession,
        wanted: &[PanelId],
        target: TerminalResource,
        action: ConversationAction,
    ) {
        if !ready(client)
            || !wanted.contains(&target.session.panel)
            || self
                .panes
                .get(&target.session.panel)
                .and_then(TerminalPane::resource)
                .as_ref()
                != Some(&target)
        {
            return;
        }
        if matches!(action, ConversationAction::Open) {
            // The chat shows the transcript with the live agent's prompt queue.
            let running = self
                .panes
                .get(&target.session.panel)
                .is_some_and(|pane| pane.session.state == SessionState::Running);
            client
                .agent_prompt_connection()
                .select(running.then(|| target.clone()));
            client.agent_conversation_connection().select(Some(target));
            return;
        }
        let connection = client.agent_conversation_connection();
        if connection.target() == Some(&target) {
            match action {
                ConversationAction::Close => {
                    connection.select(None);
                    client.agent_prompt_connection().select(None);
                }
                ConversationAction::Older => connection.older(),
                ConversationAction::Retry => connection.retry(),
                ConversationAction::Open => unreachable!(),
            }
        }
    }

    pub fn prompts(
        &self,
        client: &mut LocalReconnectSession,
        wanted: &[PanelId],
        target: TerminalResource,
        action: PromptQueueAction,
    ) {
        if !ready(client)
            || !wanted.contains(&target.session.panel)
            || !self.panes.get(&target.session.panel).is_some_and(|pane| {
                pane.session.state == SessionState::Running
                    && pane.resource().as_ref() == Some(&target)
            })
        {
            return;
        }
        let prompts = client.agent_prompt_connection();
        if prompts.target() == Some(&target) {
            match action {
                PromptQueueAction::Retry => prompts.retry(),
                PromptQueueAction::Change { revision, action } => {
                    prompts.change(&target, revision, action);
                }
            }
        }
    }

    pub fn scroll(
        &mut self,
        client: &mut LocalReconnectSession,
        wanted: &[PanelId],
        session: &SessionId,
        observed: &Cursor,
        action: TerminalScroll,
    ) {
        let panel = &session.panel;
        let Some(pane) = self
            .panes
            .get(panel)
            .filter(|pane| ready(client) && wanted.contains(panel) && &pane.session.id == session)
        else {
            return;
        };
        let Some(view) = self.views.get_mut(panel) else {
            return;
        };
        let screens = client.session().screens();
        let (frame, offset) = match screens.state(view.id) {
            Some(ScreenViewState::Live | ScreenViewState::Ended) => {
                let Some(frame) = screens.frame(view.id) else {
                    return;
                };
                (frame, frame.cursor.viewport)
            }
            Some(ScreenViewState::Scrolling | ScreenViewState::Loading) if pane.scrolling => {
                let Some(frame) = screens.frame(view.id).or(pane.frame.as_deref()) else {
                    return;
                };
                let Some(desired) = screens.requested_history_offset(view.id) else {
                    return;
                };
                (frame, desired)
            }
            _ => return,
        };
        if frame.metadata.blocked
            || frame.cursor.epoch != observed.epoch
            || frame.cursor.terminal != observed.terminal
            || frame.metadata.modes & modes::ALT_SCREEN != 0
        {
            return;
        }
        let target = action.target(offset, frame.size.rows, frame.metadata.history_lines);
        if target != offset && matches!(client.set_screen_history_offset(view.id, target), Ok(true))
        {
            view.find = None;
            if self
                .pending_find
                .as_ref()
                .is_some_and(|pending| &pending.panel == panel)
            {
                self.cancel_find(client);
            }
        }
    }

    pub fn copy(
        &mut self,
        client: &mut LocalReconnectSession,
        wanted: &[PanelId],
        scope: TerminalCopyScope,
        reply: oneshot::Sender<Option<String>>,
    ) {
        if self.pending_copy.is_none()
            && !reply.is_closed()
            && self.can_copy(client, wanted, &scope)
            && let Ok(read) =
                client.copy_terminal_text(scope.cursor.clone(), scope.selection.clone())
        {
            self.pending_copy = Some(PendingCopy { read, scope, reply });
        } else {
            let _ = reply.send(None);
        }
    }

    fn can_copy(
        &self,
        client: &LocalReconnectSession,
        wanted: &[PanelId],
        scope: &TerminalCopyScope,
    ) -> bool {
        if !ready(client) || !wanted.contains(&scope.panel) {
            return false;
        }
        let screens = client.session().screens();
        self.views.get(&scope.panel).is_some_and(|view| {
            matches!(
                screens.state(view.id),
                Some(ScreenViewState::Live | ScreenViewState::Ended)
            ) && screens
                .frame(view.id)
                .is_some_and(|frame| !frame.metadata.blocked && frame.cursor == scope.cursor)
        })
    }

    fn reconcile_copy(&mut self, client: &mut LocalReconnectSession, wanted: &[PanelId]) {
        if self.pending_copy.as_ref().is_some_and(|pending| {
            pending.reply.is_closed() || !self.can_copy(client, wanted, &pending.scope)
        }) {
            self.pending_copy = None;
            client.cancel_terminal_text();
        }
        if let Some(result) = client.take_terminal_text()
            && self
                .pending_copy
                .as_ref()
                .is_some_and(|pending| pending.read == result.read)
            && let Some(pending) = self.pending_copy.take()
        {
            let text = (pending.scope.cursor == result.cursor
                && pending.scope.selection == result.selection)
                .then(|| result.result.ok().map(|bytes| bytes.text))
                .flatten();
            let _ = pending.reply.send(text);
        }
    }

    pub fn search(
        &mut self,
        client: &mut LocalReconnectSession,
        wanted: &[PanelId],
        action: TerminalSearchAction,
    ) {
        let session = match &action {
            TerminalSearchAction::Find { session, .. } | TerminalSearchAction::Close(session) => {
                session
            }
        };
        let panel = &session.panel;
        if !ready(client)
            || !wanted.contains(panel)
            || !self
                .panes
                .get(panel)
                .is_some_and(|pane| &pane.session.id == session)
        {
            return;
        }
        let Some(view) = self.views.get(panel) else {
            return;
        };
        let view_id = view.id;
        match &action {
            TerminalSearchAction::Close(_) => {
                if self
                    .pending_find
                    .as_ref()
                    .is_some_and(|pending| &pending.panel == panel)
                {
                    self.cancel_find(client);
                }
                self.views.get_mut(panel).expect("search view").find = None;
                let _ = client.set_screen_history_offset(view_id, 0);
            }
            TerminalSearchAction::Find {
                cursor,
                query,
                direction,
                ..
            } => {
                let Some(frame) = find_frame(client, view_id, cursor) else {
                    return;
                };
                let origin = view
                    .find
                    .as_ref()
                    .filter(|find| find.query == *query)
                    .and_then(|find| find.state.highlight(frame))
                    .map(|selection| selection.start);
                self.cancel_find(client);
                let state = match client.search_terminal(
                    cursor.clone(),
                    query.to_string(),
                    false,
                    *direction,
                    origin,
                ) {
                    Ok(id) => {
                        self.pending_find = Some(PendingFind {
                            panel: panel.clone(),
                            view: view_id,
                            cursor: cursor.clone(),
                            query: Arc::clone(query),
                            direction: *direction,
                            origin,
                            id,
                            retries: 0,
                            retry_at: None,
                        });
                        TerminalFindState::Pending
                    }
                    Err(_) => {
                        TerminalFindState::Failed("Terminal search unavailable. Search again.")
                    }
                };
                self.views.get_mut(panel).expect("search view").find = Some(TerminalFind {
                    query: Arc::clone(query),
                    state,
                });
            }
        }
    }

    fn cancel_find(&mut self, client: &mut LocalReconnectSession) {
        if let Some(pending) = self.pending_find.take() {
            client.cancel_terminal_search();
            if let Some(view) = self
                .views
                .get_mut(&pending.panel)
                .filter(|view| view.id == pending.view)
            {
                view.find = None;
            }
        }
    }

    pub fn find_retry_deadline(&self) -> Option<Instant> {
        self.pending_find.as_ref()?.retry_at
    }

    fn retry_find(&mut self, client: &mut LocalReconnectSession) {
        let Some(pending) = self
            .pending_find
            .as_mut()
            .filter(|pending| pending.retry_at.is_some())
        else {
            return;
        };
        let failure = if find_frame(client, pending.view, &pending.cursor).is_none() {
            "Terminal output changed. Search again."
        } else if pending.retry_at.is_some_and(|at| at > Instant::now()) {
            return;
        } else {
            match client.search_terminal(
                pending.cursor.clone(),
                pending.query.to_string(),
                false,
                pending.direction,
                pending.origin,
            ) {
                Ok(id) => {
                    pending.id = id;
                    pending.retry_at = None;
                    return;
                }
                Err(_) => "Terminal search unavailable. Search again.",
            }
        };
        if let Some(find) = self
            .views
            .get_mut(&pending.panel)
            .and_then(|view| view.find.as_mut())
        {
            find.state = TerminalFindState::Failed(failure);
        }
        self.pending_find = None;
    }

    fn finish_find(&mut self, client: &mut LocalReconnectSession, result: TerminalSearchResult) {
        if self
            .pending_find
            .as_ref()
            .is_none_or(|pending| pending.id != result.search || pending.retry_at.is_some())
        {
            return;
        }
        let mut pending = self.pending_find.take().expect("matching terminal search");
        let Some(view) = self
            .views
            .get_mut(&pending.panel)
            .filter(|view| view.id == pending.view)
        else {
            return;
        };
        let Some(find) = view.find.as_mut() else {
            return;
        };
        if let Err(reason) = &result.result
            && find_frame(client, pending.view, &pending.cursor).is_some()
            && pending.defer(reason, Instant::now())
        {
            self.pending_find = Some(pending);
            return;
        }
        let frame = client.session().screens().frame(view.id);
        find.state = match (&result.result, frame) {
            (Ok(reply), Some(frame)) if same_revision(&reply.request.cursor, &frame.cursor) => {
                match result.selection(frame) {
                    Some(selection) => {
                        let offset = selection.start.line.saturating_neg().max(0) as u16;
                        if client.set_screen_history_offset(view.id, offset).is_ok() {
                            TerminalFindState::Found {
                                source: reply.request.cursor.clone(),
                                selection,
                                offset,
                                wrapped: reply.wrapped,
                            }
                        } else {
                            TerminalFindState::Failed("Could not show the terminal match.")
                        }
                    }
                    None if reply.found.is_none() => {
                        TerminalFindState::Empty(reply.request.cursor.clone())
                    }
                    _ => TerminalFindState::Failed("Could not show the terminal match."),
                }
            }
            (Ok(_), _) => TerminalFindState::Failed("Terminal output changed. Search again."),
            _ => TerminalFindState::Failed("Terminal search unavailable. Search again."),
        };
    }

    pub fn start(
        &mut self,
        client: &mut LocalReconnectSession,
        wanted: &[PanelId],
        id: SessionId,
    ) -> Result<(), String> {
        let result = self.try_start(client, wanted, id.clone());
        match (result, busy_start(self.panes.get(&id.panel), &id)) {
            (Err(None), Some(BusyStart::AutoStart)) => {
                // A terminal never launched is left to `auto_start`, which
                // starts it once the runtime's action slot is free.
                self.auto_started.retain(|started| started != &id);
                self.failed_starts.retain(|failed| failed != &id);
                Ok(())
            }
            (Err(None), Some(BusyStart::Retry)) => {
                if !self.retry_starts.contains(&id) {
                    self.retry_starts.push(id);
                }
                Ok(())
            }
            (result, _) => result.map_err(|error| error.unwrap_or_else(|| BUSY.to_owned())),
        }
    }

    /// `Err(None)`: another terminal action holds the runtime; try later.
    fn try_start(
        &mut self,
        client: &mut LocalReconnectSession,
        wanted: &[PanelId],
        id: SessionId,
    ) -> Result<(), Option<String>> {
        let pane = self
            .panes
            .get(&id.panel)
            .filter(|pane| {
                ready(client)
                    && wanted.contains(&id.panel)
                    && pane.session.id == id
                    && pane.can_start()
            })
            .ok_or_else(|| Some("The terminal selection changed.".to_owned()))?;
        let operation = pane
            .session
            .launch_operation
            .checked_add(1)
            .ok_or_else(|| Some("The terminal has no remaining launch IDs.".to_owned()))?;
        client
            .launch_terminal_shell(ShellLaunchRequest {
                session: id.clone(),
                operation,
                size: Size {
                    rows: 24,
                    cols: 80,
                    pixel_width: 0,
                    pixel_height: 0,
                },
                history_lines: 256,
                palette: self.launch_palette(),
            })
            .map_err(|error| match error {
                cate_client::TerminalConnectionIssue::Capacity
                | cate_client::TerminalConnectionIssue::NotReady => None,
                error => Some(format!("Could not start the terminal. {error}")),
            })?;
        self.failed_starts.retain(|failed| failed != &id);
        if !self.auto_started.contains(&id) {
            self.auto_started.push(id);
        }
        Ok(())
    }

    /// A shell launch this client started failed: the terminal shows
    /// "Failed to start terminal" with Retry, and the runtime's catalog, not a
    /// retained recovery, decides what the retry does. Returns whether the
    /// result was such a launch.
    pub fn launch_failed(
        &mut self,
        client: &mut LocalReconnectSession,
        result: &cate_client::SessionActionResult,
    ) -> bool {
        if result.result.is_ok() || !self.auto_started.contains(&result.session) {
            return false;
        }
        if client.session().terminal_sessions().recovery() == Some(result.action) {
            client.forget_terminal_recovery(result.action);
        }
        if !self.failed_starts.contains(&result.session) {
            self.failed_starts.push(result.session.clone());
        }
        true
    }

    /// Starts the shell of every shown terminal the runtime never launched,
    /// once per session. `skip` names terminals another flow launches (an
    /// agent CLI, a worktree shell).
    pub fn auto_start(
        &mut self,
        client: &mut LocalReconnectSession,
        wanted: &[PanelId],
        skip: &[&PanelId],
    ) -> Option<String> {
        // A start is remembered while its panel stays in the document with
        // that session, also out of view: a failed launch stays failed until
        // Retry, as in legacy, instead of starting again each time it scrolls
        // back into view. Panes vanish while the runtime's catalog refreshes;
        // only a pane with another session forgets the start.
        {
            let session = client.session();
            let confirmed = session.core().projection().map(|p| p.confirmed());
            let panes = &self.panes;
            self.auto_started.retain(|id| {
                confirmed.is_none_or(|confirmed| {
                    confirmed.epoch == id.epoch && confirmed.document.panels.contains_key(&id.panel)
                }) && panes
                    .get(&id.panel)
                    .is_none_or(|pane| &pane.session.id == id)
            });
        }
        let excess = self
            .auto_started
            .len()
            .saturating_sub(MAX_REMEMBERED_STARTS);
        self.auto_started.drain(..excess);
        let started = &self.auto_started;
        self.failed_starts.retain(|id| started.contains(id));
        let panes = &self.panes;
        self.retry_starts.retain(|id| {
            wanted.contains(&id.panel)
                && busy_start(panes.get(&id.panel), id) == Some(BusyStart::Retry)
        });
        let mut notice = None;
        while let Some(id) = self.retry_starts.first().cloned() {
            match self.try_start(client, wanted, id) {
                Ok(()) => {}
                Err(None) => return notice,
                Err(Some(error)) => notice = Some(error),
            }
            self.retry_starts.remove(0);
        }
        let due: Vec<SessionId> = self
            .panes
            .values()
            .filter(|pane| {
                pane.awaits_start()
                    && !pane.pending
                    && wanted.contains(&pane.session.id.panel)
                    && !skip.contains(&&pane.session.id.panel)
                    && !self.auto_started.contains(&pane.session.id)
            })
            .map(|pane| pane.session.id.clone())
            .collect();
        for id in due {
            match self.try_start(client, wanted, id) {
                Ok(()) => {}
                Err(None) => break,
                Err(Some(error)) => notice = Some(error),
            }
        }
        notice
    }

    /// Start an agent CLI in place of the shell of an idle terminal.
    pub fn agent_launch_request(
        &self,
        panel: &PanelId,
        provider: AgentProvider,
    ) -> Option<cate_protocol::terminal_rpc::AgentLaunchRequest> {
        let pane = self.panes.get(panel).filter(|pane| pane.can_start())?;
        Some(cate_protocol::terminal_rpc::AgentLaunchRequest {
            provider,
            setup: None,
            prompt: None,
            terminal: ShellLaunchRequest {
                session: pane.session.id.clone(),
                operation: pane.session.launch_operation.checked_add(1)?,
                size: Size {
                    rows: 24,
                    cols: 80,
                    pixel_width: 0,
                    pixel_height: 0,
                },
                history_lines: 256,
                palette: self.launch_palette(),
            },
        })
    }

    pub fn resume_agent(
        &self,
        client: &mut LocalReconnectSession,
        wanted: &[PanelId],
        request: ResumeAgentRequest,
    ) -> Result<cate_client::SessionActionId, String> {
        if !ready(client)
            || !wanted.contains(&request.session.panel)
            || self
                .panes
                .get(&request.session.panel)
                .and_then(TerminalPane::resume_request)
                .as_ref()
                != Some(&request)
        {
            return Err("The terminal changed before the agent could resume.".into());
        }
        client
            .resume_terminal_agent(request)
            .map_err(|error| format!("Could not resume the agent. {error}"))
    }

    pub fn continue_shell(
        &self,
        client: &mut LocalReconnectSession,
        wanted: &[PanelId],
        observed: ShellContinuation,
    ) -> Result<cate_client::SessionActionId, String> {
        let panel = &observed.request.session.panel;
        if !wanted.contains(panel)
            || client.agent_notification_connection().map(|(id, _)| id)
                != Some(observed.attachment.0)
            || self
                .panes
                .get(panel)
                .and_then(TerminalPane::continue_shell_request)
                .as_ref()
                != Some(&observed)
        {
            return Err("The terminal changed before the shell could start.".into());
        }
        client
            .continue_terminal_shell(observed.request)
            .map_err(|error| format!("Could not continue in a shell. {error}"))
    }

    pub fn input(
        &self,
        client: &mut LocalReconnectSession,
        wanted: &[PanelId],
        panel: &PanelId,
        observed: &Cursor,
        input: &TerminalInput,
    ) {
        if ready(client)
            && wanted.contains(panel)
            && let Some(view) = self.views.get(panel)
            && client
                .terminal_event(view.id, observed, input.as_event())
                .is_ok()
            && input.returns_to_live()
            && observed.viewport > 0
        {
            let _ = client.set_screen_history_offset(view.id, 0);
        }
    }

    /// Sends an Option-click's arrow keys while `observed` is still the
    /// live frame they were computed from.
    pub fn move_cursor(
        &self,
        client: &mut LocalReconnectSession,
        wanted: &[PanelId],
        panel: &PanelId,
        observed: &Cursor,
        bytes: Vec<u8>,
    ) {
        if ready(client)
            && wanted.contains(panel)
            && observed.viewport == 0
            && self.panes.get(panel).is_some_and(|pane| {
                pane.writable
                    && pane
                        .frame
                        .as_ref()
                        .is_some_and(|frame| &frame.cursor == observed)
            })
        {
            let _ = client.terminal_input(observed.terminal, bytes);
        }
    }

    pub fn resize(
        &self,
        client: &mut LocalReconnectSession,
        wanted: &[PanelId],
        panel: &PanelId,
        observed: &Cursor,
        size: Size,
    ) -> Result<(), String> {
        let frame = self
            .panes
            .get(panel)
            .filter(|pane| pane.writable && ready(client) && wanted.contains(panel))
            .and_then(|pane| pane.frame.as_ref())
            .filter(|frame| {
                frame.cursor.epoch == observed.epoch
                    && frame.cursor.terminal == observed.terminal
                    && frame.cursor.viewport == 0
                    && observed.viewport == 0
            })
            .ok_or_else(|| "The terminal selection changed before resizing.".to_owned())?;
        if frame.size != size {
            client
                .resize_terminal(observed.terminal, size)
                .map_err(|error| format!("Terminal resize failed. {error}"))?;
        }
        Ok(())
    }
}

/// Bounds the starts (and failed launches) a client remembers; the oldest
/// is forgotten first.
const MAX_REMEMBERED_STARTS: usize = 256;

/// The runtime's terminal catalog entry for the session's terminal.
fn catalog_entry<'a>(
    client: &'a LocalReconnectSession,
    session: &SessionInfo,
) -> Option<&'a TerminalInfo> {
    let terminal = session.terminal?;
    let catalog = client.session().terminals().catalog()?;
    if catalog.epoch != session.id.epoch {
        return None;
    }
    catalog
        .terminals
        .iter()
        .find(|entry| entry.cursor.terminal == terminal)
}

/// What a start of `id` the busy runtime refused becomes.
#[derive(Debug, PartialEq, Eq)]
enum BusyStart {
    /// The terminal never launched: `auto_start` starts it.
    AutoStart,
    /// A Retry of a launch the runtime answered without a shell: it waits
    /// for the action slot instead of reporting the runtime busy.
    Retry,
}

fn busy_start(pane: Option<&TerminalPane>, id: &SessionId) -> Option<BusyStart> {
    let pane = pane.filter(|pane| &pane.session.id == id)?;
    if pane.session.launch_operation == 0 {
        Some(BusyStart::AutoStart)
    } else if pane.start_failed() {
        Some(BusyStart::Retry)
    } else {
        None
    }
}

fn ready(client: &LocalReconnectSession) -> bool {
    let session = client.session();
    session.core().state() == DocumentConnectionState::Live
        && session
            .trust()
            .is_some_and(|trust| trust.state() == TrustState::Trusted)
}

/// The prompt queue follows the open chat while its agent's terminal runs,
/// also when the chat opened before the catalog showed it running.
fn prompt_lane(
    conversation: Option<&TerminalResource>,
    sessions: &BTreeMap<PanelId, SessionInfo>,
) -> Option<TerminalResource> {
    conversation
        .filter(|target| {
            sessions.get(&target.session.panel).is_some_and(|session| {
                session.id == target.session
                    && session.terminal == Some(target.terminal)
                    && session.state == SessionState::Running
            })
        })
        .cloned()
}

pub(super) fn default_palette() -> LaunchPalette {
    LaunchPalette {
        ansi: [
            [0, 0, 0],
            [205, 0, 0],
            [0, 205, 0],
            [205, 205, 0],
            [0, 0, 238],
            [205, 0, 205],
            [0, 205, 205],
            [229, 229, 229],
            [127, 127, 127],
            [255, 0, 0],
            [0, 255, 0],
            [255, 255, 0],
            [92, 92, 255],
            [255, 0, 255],
            [0, 255, 255],
            [255, 255, 255],
        ],
        foreground: [229, 229, 229],
        background: [0, 0, 0],
        cursor: [229, 229, 229],
    }
}

#[cfg(test)]
mod scrollback_tests {
    use super::*;
    use cate_client::ScreenConnection;
    use cate_model::EpochId;
    use cate_protocol::terminal_screen::{Caret, Cell, Metadata, Shape};

    #[test]
    fn history_navigation_stays_inside_the_observed_history() {
        assert_eq!(TerminalScroll::Rows(-4).target(3, 7, 40), 0);
        assert_eq!(TerminalScroll::Rows(4).target(38, 7, 40), 40);
        assert_eq!(TerminalScroll::PageUp.target(4, 7, 40), 10);
        assert_eq!(TerminalScroll::PageDown.target(10, 7, 40), 4);
        assert_eq!(TerminalScroll::PageUp.target(4, 1, 40), 5);
        assert_eq!(TerminalScroll::Live.target(22, 7, 40), 0);
        assert_eq!(TerminalScroll::PageUp.target(4095, 7, 5000), 4096);
    }

    #[test]
    fn only_the_same_screen_view_can_keep_a_frame_while_loading() {
        let epoch = EpochId::new("terminal-view-fixture").unwrap();
        let mut screens = ScreenConnection::default();
        let attachment = screens.attach().unwrap();
        let first = screens.open(epoch.clone(), 1).unwrap();
        let mut view = TerminalView::new(1, first);
        let frame = Frame {
            cursor: Cursor {
                epoch: epoch.clone(),
                terminal: 1,
                revision: 2,
                viewport: 0,
            },
            size: Size {
                rows: 1,
                cols: 1,
                pixel_width: 0,
                pixel_height: 0,
            },
            metadata: Metadata {
                caret: Caret {
                    row: 0,
                    col: 0,
                    shape: Shape::Block,
                    blinking: false,
                },
                modes: 0,
                palette: vec![[0; 3]; 269],
                links: vec![],
                title: String::new(),
                history_lines: 3,
                blocked: false,
                clipboard_requests_denied: 0,
            },
            cells: vec![Cell::default()],
        };
        assert!(!view.update_frame(Some(ScreenViewState::Live), Some(&frame)));
        let retained = view.frame.clone().unwrap();
        assert!(view.update_frame(Some(ScreenViewState::Loading), None));
        assert!(Arc::ptr_eq(view.frame.as_ref().unwrap(), &retained));

        screens.connection_lost(attachment);
        screens.attach().unwrap();
        for terminal in [1, 2] {
            let reopened = screens.open(epoch.clone(), terminal).unwrap();
            assert_ne!(reopened, first);
            assert_eq!(screens.state(reopened), Some(ScreenViewState::Loading));
            let mut view = TerminalView::new(terminal, reopened);
            assert!(!view.update_frame(screens.state(reopened), screens.frame(reopened)));
            assert!(view.frame.is_none());
        }
    }
}

#[cfg(test)]
mod find_retry_tests {
    use super::*;
    use cate_client::{ScreenConnection, TerminalSearchConnection};
    use cate_model::EpochId;
    use cate_protocol::RpcError;

    #[test]
    fn native_find_capacity_backoff_is_bounded_and_keeps_its_search_scope() {
        let epoch = EpochId::new("find-fixture").unwrap();
        let cursor = Cursor {
            epoch: epoch.clone(),
            terminal: 7,
            revision: 3,
            viewport: 2,
        };
        let mut screens = ScreenConnection::default();
        screens.attach().unwrap();
        let view = screens.open(epoch, cursor.terminal).unwrap();
        let mut search = TerminalSearchConnection::default();
        search.attach().unwrap();
        let origin = Some(TerminalTextPoint { line: -4, col: 1 });
        let id = search
            .find(
                cursor.clone(),
                "target".into(),
                false,
                TerminalSearchDirection::Previous,
                origin,
            )
            .unwrap();
        let panel = PanelId::new("find-panel").unwrap();
        let mut pending = PendingFind {
            panel: panel.clone(),
            view,
            cursor: cursor.clone(),
            query: "target".into(),
            direction: TerminalSearchDirection::Previous,
            origin,
            id,
            retries: 0,
            retry_at: None,
        };
        let mut now = Instant::now();
        let remote = |code| {
            TerminalSearchFailure::Remote(RpcError {
                code,
                message: String::new(),
            })
        };
        assert!(!pending.defer(&TerminalSearchFailure::Deadline, now));
        assert!(!pending.defer(&remote(RpcErrorCode::Conflict), now));
        assert_eq!(pending.retry_at, None);
        let capacity = remote(RpcErrorCode::ResourceExhausted);
        for delay in [100, 200, 400] {
            assert!(pending.defer(&capacity, now));
            now += Duration::from_millis(delay);
            assert_eq!(pending.retry_at, Some(now));
            assert_eq!(pending.id, id);
            assert_eq!(pending.view, view);
            assert_eq!(pending.panel, panel);
            assert_eq!(pending.cursor, cursor);
            assert_eq!(pending.query.as_ref(), "target");
            assert_eq!(pending.origin, origin);
            assert!(matches!(
                pending.direction,
                TerminalSearchDirection::Previous
            ));
        }
        assert!(!pending.defer(&capacity, now));
    }
}

#[cfg(test)]
mod live_usage_tests {
    use super::*;
    use cate_client::DocumentConnection;
    use cate_model::{ClientId, EpochId};

    #[test]
    fn live_usage_admits_only_the_current_attachment_terminal_and_conversation() {
        let mut document = DocumentConnection::new(ClientId::new("fixture-client").unwrap());
        let first = document.attach().unwrap();
        document.connection_lost(first);
        let second = document.attach().unwrap();
        let epoch = EpochId::new("fixture-epoch").unwrap();
        let target = TerminalResource {
            session: SessionId {
                epoch: epoch.clone(),
                panel: PanelId::new("fixture-panel").unwrap(),
                generation: 2,
            },
            terminal: 17,
        };
        let mut session = SessionInfo {
            id: target.session.clone(),
            state: SessionState::Running,
            terminal: Some(target.terminal),
            launch_operation: 0,
            stop_operation: 0,
            continue_operation: 0,
            can_continue: false,
            can_resume_agent: false,
        };
        let usage = LiveUsagePane {
            target: target.clone(),
            attachment: first,
            conversation_generation: 4,
            result: None,
        };
        let scope = || Some((first, epoch.clone()));
        assert!(usage.is_current(scope(), Some((&target, 4)), Some(&session)));
        let old_reply = LiveUsageSnapshot {
            generation: 3,
            models: Vec::new(),
        };
        assert_eq!(
            usage.admit_reply(Ok(old_reply)),
            Err(RpcErrorCode::Conflict)
        );
        let exact_reply = LiveUsageSnapshot {
            generation: 4,
            models: Vec::new(),
        };
        assert_eq!(usage.admit_reply(Ok(exact_reply.clone())), Ok(exact_reply));
        assert!(!usage.is_current(scope(), Some((&target, 5)), Some(&session)));
        assert!(!usage.is_current(
            Some((second, epoch.clone())),
            Some((&target, 4)),
            Some(&session)
        ));
        assert!(!usage.is_current(scope(), None, Some(&session)));
        session.state = SessionState::Exited;
        assert!(!usage.is_current(scope(), Some((&target, 4)), Some(&session)));
        session.state = SessionState::Running;
        session.id.generation += 1;
        assert!(!usage.is_current(scope(), Some((&target, 4)), Some(&session)));
    }
}

#[cfg(test)]
pub(super) mod busy_start_tests {
    use super::*;
    use cate_model::EpochId;

    pub(in crate::native_ui) fn pane(
        state: SessionState,
        launch_operation: u64,
        launch_failed: bool,
    ) -> TerminalPane {
        TerminalPane {
            session: SessionInfo {
                id: session(1),
                state,
                terminal: None,
                launch_operation,
                stop_operation: 0,
                continue_operation: 0,
                can_continue: false,
                can_resume_agent: false,
            },
            frame: None,
            writable: false,
            failed: false,
            scrolling: false,
            continuation_attachment: None,
            find: None,
            conversation: None,
            usage: None,
            prompt_queue: None,
            foreground: None,
            clipboard: None,
            exit: None,
            ports: Vec::new(),
            launch_failed,
            pending: false,
        }
    }

    fn session(generation: u64) -> SessionId {
        SessionId {
            epoch: EpochId::new("busy-start").unwrap(),
            panel: PanelId::new("terminal").unwrap(),
            generation,
        }
    }

    #[test]
    fn a_busy_retry_of_a_rejected_launch_waits_instead_of_failing() {
        let id = session(1);
        // Never launched (also after a launch the runtime failed outright).
        for failed in [false, true] {
            let fresh = pane(SessionState::Idle, 0, failed);
            assert_eq!(busy_start(Some(&fresh), &id), Some(BusyStart::AutoStart));
        }
        // Launched and rejected: Retry waits for the action slot.
        let rejected = pane(SessionState::Idle, 2, false);
        assert_eq!(busy_start(Some(&rejected), &id), Some(BusyStart::Retry));
        // A stopped shell, another session or a hidden panel reports busy.
        let stopped = pane(SessionState::Stopped, 2, false);
        assert_eq!(busy_start(Some(&stopped), &id), None);
        assert_eq!(busy_start(Some(&rejected), &session(2)), None);
        assert_eq!(busy_start(None, &id), None);
    }
}

#[cfg(test)]
mod prompt_lane_tests {
    use super::*;
    use cate_model::EpochId;

    #[test]
    fn the_prompt_queue_opens_once_a_resumed_chat_runs() {
        let target = TerminalResource {
            session: SessionId {
                epoch: EpochId::new("resume").unwrap(),
                panel: PanelId::new("agent").unwrap(),
                generation: 1,
            },
            terminal: 7,
        };
        let catalog = |state, terminal| {
            BTreeMap::from([(
                target.session.panel.clone(),
                SessionInfo {
                    id: target.session.clone(),
                    state,
                    terminal: Some(terminal),
                    launch_operation: 1,
                    stop_operation: 0,
                    continue_operation: 1,
                    can_continue: false,
                    can_resume_agent: false,
                },
            )])
        };
        // Opened while the catalog still showed the exit, then continuing.
        for state in [SessionState::Exited, SessionState::Continuing] {
            assert_eq!(prompt_lane(Some(&target), &catalog(state, 7)), None);
        }
        assert_eq!(
            prompt_lane(Some(&target), &catalog(SessionState::Running, 7)),
            Some(target.clone())
        );
        assert_eq!(
            prompt_lane(Some(&target), &catalog(SessionState::Running, 8)),
            None
        );
        assert_eq!(prompt_lane(None, &catalog(SessionState::Running, 7)), None);
    }
}
