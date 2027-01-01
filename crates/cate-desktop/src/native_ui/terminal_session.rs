use super::terminal_keys::TerminalInput;
use cate_client::{
    DocumentConnectionState, ScreenViewId, ScreenViewState, TerminalConnectionIssue,
    TerminalSearchFailure, TerminalSearchId, TerminalSearchResult, TerminalTextFailure,
    TerminalTextReadId, TrustState,
};
use cate_desktop::LocalReconnectSession;
use cate_model::{AgentProvider, PanelId, PanelKind};
use cate_protocol::{
    RpcErrorCode,
    external_api::TerminalResource,
    screen_rpc::ScreenExit,
    terminal_rpc::{
        ForegroundProgram, LaunchPalette, SessionId, SessionInfo, SessionState, ShellLaunchRequest,
        TerminalAnchoredSelection, TerminalClipboard, TerminalInfo, TerminalSearchDirection,
        TerminalSelection, TerminalTextPoint, TerminalTextTarget,
    },
    terminal_screen::{Cursor, Frame, MAX_HISTORY_OFFSET, Size, modes},
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Arc,
    time::Duration,
};
use tokio::{sync::oneshot, time::Instant};

#[cfg(test)]
mod auto_start_test;

const BUSY: &str = "Another terminal action is still running. Try again.";

#[derive(Clone, PartialEq, Eq)]
pub(super) struct TerminalCopyScope {
    pub panel: PanelId,
    pub epoch: cate_model::EpochId,
    pub terminal: u64,
    pub selection: TerminalAnchoredSelection,
}

impl TerminalCopyScope {
    fn target(&self) -> TerminalTextTarget {
        TerminalTextTarget::Anchored {
            epoch: self.epoch.clone(),
            terminal: self.terminal,
            selection: self.selection.clone(),
        }
    }

    fn retained(&self, frame: &Frame) -> bool {
        !frame.metadata.blocked
            && frame.cursor.epoch == self.epoch
            && frame.cursor.terminal == self.terminal
            && self
                .selection
                .resolve(
                    frame.metadata.selection_generation,
                    frame.metadata.scrolled_lines,
                    frame.metadata.history_lines,
                    frame.size,
                )
                .is_some()
    }
}

pub(super) enum TerminalCopyResult {
    Text(String),
    Evicted,
    Unavailable,
}

struct PendingCopy {
    read: TerminalTextReadId,
    scope: TerminalCopyScope,
    reply: oneshot::Sender<TerminalCopyResult>,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct TerminalPane {
    pub session: SessionInfo,
    pub frame: Option<Arc<Frame>>,
    pub writable: bool,
    pub failed: bool,
    pub scrolling: bool,
    pub find: Option<TerminalFind>,
    /// The program the shell runs in the foreground, from the runtime's
    /// terminal catalog.
    pub foreground: Option<ForegroundProgram>,
    /// The device whose size the PTY has, while it is not this view's.
    pub held: Option<cate_protocol::screen_rpc::Holder>,
    /// The latest clipboard text a program set (OSC 52).
    pub clipboard: Option<TerminalClipboard>,
    /// How the terminal's program ended, from the runtime's catalog.
    pub exit: Option<ScreenExit>,
    /// This client's start of the shell failed before the runtime launched it.
    pub launch_failed: bool,
    /// The runtime refused the grid this panel asked for: the terminal keeps
    /// the size it has.
    pub fit_refused: bool,
    /// A session action changed this session since the catalog was read:
    /// the pane shows its last known state until the catalog refreshes.
    pub pending: bool,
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
            session,
            frame: None,
            writable: false,
            failed: false,
            scrolling: false,
            find: None,
            held: None,
            launch_failed: false,
            fit_refused: false,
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

    fn update_frame(&mut self, state: Option<ScreenViewState>, frame: Option<&Arc<Frame>>) -> bool {
        let scrolling = state == Some(ScreenViewState::Scrolling)
            || (state == Some(ScreenViewState::Loading) && self.frame.is_some());
        match frame {
            Some(frame) if !frame.metadata.blocked => {
                if self
                    .frame
                    .as_ref()
                    .is_none_or(|old| old.cursor != frame.cursor)
                {
                    self.frame = Some(Arc::clone(frame));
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
    pending_find: Option<PendingFind>,
    pending_copy: Option<PendingCopy>,
    /// Sessions this client already started on its own.
    auto_started: Vec<SessionId>,
    /// Started sessions whose launch failed before the runtime ran a shell.
    failed_starts: Vec<SessionId>,
    /// Retries of a failed launch pressed while another terminal action held
    /// the runtime; `auto_start` sends them once the slot is free.
    retry_starts: Vec<SessionId>,
    /// Confirmed visible panels we already requested discovery for.
    missing_discovery: Vec<PanelId>,
    /// The app theme's terminal colors for new launches, so a shell's color
    /// queries (OSC 4/10/11/12) answer them; xterm defaults until set.
    launch_palette: Option<LaunchPalette>,
    /// Typing the connection has no room for yet, oldest first.
    typed_ahead: VecDeque<TypedAhead>,
    /// Grids the connection has no room for yet.
    fits: BTreeMap<PanelId, TerminalFit>,
    /// Terminals whose last asked grid the runtime refused. Their numbers
    /// count anew in another epoch.
    refused_fits: BTreeSet<(cate_model::EpochId, u64)>,
}

/// The grid one panel holds for a terminal.
pub(super) struct TerminalFit {
    epoch: cate_model::EpochId,
    terminal: u64,
    size: Size,
}

impl TerminalFit {
    pub fn new(epoch: cate_model::EpochId, terminal: u64, size: Size) -> Self {
        Self {
            epoch,
            terminal,
            size,
        }
    }
}

/// More than this typed ahead of one answer is dropped.
const MAX_TYPED_AHEAD: usize = 1024;

struct TypedAhead {
    panel: PanelId,
    terminal: u64,
    input: TerminalInput,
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
        self.send_typed(client);
        self.discover_missing(client, wanted);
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
        let previous = &self.panes;
        self.views.retain(|panel, view| {
            if matching.get(panel).is_some_and(|info| {
                info.terminal == Some(view.terminal)
                    && previous
                        .get(panel)
                        .is_some_and(|pane| pane.session.id == info.id)
            }) && client.session().screens().state(view.id).is_some()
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
        let mut panes = BTreeMap::new();
        for (panel, info) in matching {
            let info_terminal = info.terminal;
            if !self.views.contains_key(&panel)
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
                find: None,
                foreground: None,
                held: None,
                clipboard: None,
                exit: None,
                launch_failed: false,
                fit_refused: false,
                pending: false,
            };
            pane.pending = pending.as_ref() == Some(&pane.session.id);
            pane.launch_failed = self.failed_starts.contains(&pane.session.id);
            pane.fit_refused = info_terminal.is_some_and(|terminal| {
                let terminal = (pane.session.id.epoch.clone(), terminal);
                self.refused_fits.contains(&terminal)
            });
            if let Some(entry) = catalog_entry(client, &pane.session) {
                pane.foreground = entry
                    .foreground
                    .clone()
                    .filter(|_| pane.session.state == SessionState::Running);
                pane.clipboard.clone_from(&entry.clipboard);
                pane.exit = entry.exit;
            }
            if let Some(view) = self.views.get_mut(&panel) {
                let session = client.session();
                let screens = session.screens();
                let state = screens.state(view.id);
                pane.failed = state == Some(ScreenViewState::Failed);
                let frame = screens.shared_frame(view.id);
                pane.held = screens.held_by(view.id).cloned();
                pane.scrolling = view.update_frame(state, frame.as_ref());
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
                // Another screen's program takes nothing from here.
                if pane.held.is_some() {
                    pane.writable = false;
                    pane.scrolling = false;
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
        self.fits.retain(|panel, _| self.panes.contains_key(panel));
        self.want_grids(client);
    }

    fn discover_missing(&mut self, client: &mut LocalReconnectSession, wanted: &[PanelId]) {
        let session = client.session();
        let Some(document) = session.core().projection().filter(|_| ready(client)) else {
            self.missing_discovery.clear();
            return;
        };
        let document = document.confirmed();
        let catalog = session
            .terminal_sessions()
            .last_catalog()
            .filter(|(catalog, _)| catalog.epoch == document.epoch)
            .map(|(catalog, _)| catalog);
        let is_missing = |panel: &PanelId| {
            document
                .document
                .panels
                .get(panel)
                .is_some_and(|record| record.kind == PanelKind::Terminal)
                && !catalog.is_some_and(|catalog| {
                    catalog.sessions.iter().any(|info| &info.id.panel == panel)
                })
        };
        self.missing_discovery
            .retain(|panel| wanted.contains(panel) && is_missing(panel));
        if wanted
            .iter()
            .any(|panel| !self.missing_discovery.contains(panel) && is_missing(panel))
        {
            let missing = wanted
                .iter()
                .filter(|panel| is_missing(panel))
                .cloned()
                .collect();
            if client.refresh_terminal_sessions().is_ok() {
                self.missing_discovery = missing;
                let _ = client.refresh_terminals();
            }
        }
    }

    pub fn panes(&self) -> &TerminalPanes {
        &self.panes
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
        reply: oneshot::Sender<TerminalCopyResult>,
    ) {
        if self.pending_copy.is_none()
            && !reply.is_closed()
            && self.can_copy(client, wanted, &scope)
            && let Ok(read) = client.copy_terminal_text_target(scope.target())
        {
            self.pending_copy = Some(PendingCopy { read, scope, reply });
        } else {
            let _ = reply.send(TerminalCopyResult::Unavailable);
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
                .is_some_and(|frame| scope.retained(frame))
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
            let result = if pending.scope.target() == result.target {
                match result.result {
                    Ok(bytes) => TerminalCopyResult::Text(bytes.text),
                    Err(TerminalTextFailure::Evicted) => TerminalCopyResult::Evicted,
                    Err(_) => TerminalCopyResult::Unavailable,
                }
            } else {
                TerminalCopyResult::Unavailable
            };
            let _ = pending.reply.send(result);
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
        let size = self.launch_size(client, &id.panel);
        client
            .launch_terminal_shell(ShellLaunchRequest {
                session: id.clone(),
                operation,
                size,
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
        client: &LocalReconnectSession,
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
                size: self.launch_size(client, panel),
                history_lines: 256,
                palette: self.launch_palette(),
            },
        })
    }

    pub fn input(
        &mut self,
        client: &mut LocalReconnectSession,
        wanted: &[PanelId],
        panel: &PanelId,
        observed: &Cursor,
        input: TerminalInput,
    ) {
        if !ready(client) || !wanted.contains(panel) {
            return;
        }
        let Some(view) = self
            .views
            .get(panel)
            .filter(|view| view.terminal == observed.terminal)
        else {
            return;
        };
        // A click names cells of the screen it was made on.
        if input.names_cells() {
            let _ = client.terminal_event(view.id, observed, input.as_event());
            return;
        }
        if self.typed_ahead.len() < MAX_TYPED_AHEAD {
            self.typed_ahead.push_back(TypedAhead {
                panel: panel.clone(),
                terminal: observed.terminal,
                input,
            });
        }
        self.send_typed(client);
    }

    /// Sends what was typed, in order, as far as the connection takes it. A
    /// key means the same on whatever its terminal shows by now, so one typed
    /// just before new output still arrives. A lost connection or a restarted
    /// terminal never gets what was typed before.
    fn send_typed(&mut self, client: &mut LocalReconnectSession) {
        if !ready(client) {
            self.typed_ahead.clear();
            return;
        }
        while let Some(typed) = self.typed_ahead.front() {
            if let Some(view) = self
                .views
                .get(&typed.panel)
                .filter(|view| view.terminal == typed.terminal)
            {
                let screens = client.session().screens();
                // It opens its screen again after a scroll.
                if matches!(
                    screens.state(view.id),
                    Some(ScreenViewState::Loading | ScreenViewState::Scrolling)
                ) {
                    return;
                }
                let Some(cursor) = screens.frame(view.id).map(|frame| frame.cursor.clone()) else {
                    self.typed_ahead.pop_front();
                    continue;
                };
                match client.terminal_event(view.id, &cursor, typed.input.as_event()) {
                    Err(TerminalConnectionIssue::Capacity) => return,
                    Ok(_) if typed.input.returns_to_live() && cursor.viewport > 0 => {
                        let _ = client.set_screen_history_offset(view.id, 0);
                    }
                    _ => {}
                }
            }
            self.typed_ahead.pop_front();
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

    /// Sizes the panel's terminal. The last fit of any client decides.
    pub fn fit(&mut self, client: &mut LocalReconnectSession, panel: PanelId, fit: TerminalFit) {
        self.refused_fits.remove(&(fit.epoch.clone(), fit.terminal));
        self.fits.insert(panel, fit);
        self.want_grids(client);
    }

    /// The runtime will not give `terminal` the grid that was asked for.
    pub fn fit_refused(&mut self, terminal: u64) {
        let asked = self.fits.values().filter(|fit| fit.terminal == terminal);
        self.refused_fits
            .extend(asked.map(|fit| (fit.epoch.clone(), fit.terminal)));
    }

    /// The grid a shell or agent of this panel starts with, so nothing is
    /// drawn at another one: what its canvas panel holds, else what it was
    /// last fitted to here, else 80 by 24 until a view says.
    fn launch_size(&self, client: &LocalReconnectSession, panel: &PanelId) -> Size {
        let grid = client
            .session()
            .core()
            .projection()
            .and_then(|p| cate_model::canvas::canvas_grid(&p.confirmed().document, panel))
            .map(|(cols, rows)| Size {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            });
        grid.into_iter()
            .chain(self.fits.get(panel).map(|fit| fit.size))
            .find(|size| size.cells().is_some())
            .unwrap_or(Size {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            })
    }

    /// Tells each view the grid its panel holds. The client core asks the
    /// runtime for it while no other screen holds the terminal.
    fn want_grids(&mut self, client: &mut LocalReconnectSession) {
        for (panel, fit) in &self.fits {
            if let Some(view) = self.views.get(panel)
                && view.terminal == fit.terminal
                && self
                    .panes
                    .get(panel)
                    .is_some_and(|pane| pane.session.id.epoch == fit.epoch)
            {
                client.want_screen(view.id, fit.size);
            }
        }
    }

    /// The person uses this panel's terminal here.
    pub fn take(&mut self, client: &mut LocalReconnectSession, panel: &PanelId) {
        if let Some(view) = self.views.get(panel) {
            // A refusal leaves the cover up, to press again.
            let _ = client.take_screen(view.id);
        }
    }

    /// Views of terminals the window keeps but does not show hold nothing.
    pub fn see(&mut self, client: &mut LocalReconnectSession, off_screen: &BTreeSet<PanelId>) {
        for (panel, view) in &self.views {
            client.set_screen_visible(view.id, !off_screen.contains(panel));
        }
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
        assert_eq!(TerminalScroll::PageUp.target(9_998, 7, 10_000), 10_000);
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
                scrolled_lines: 3,
                selection_generation: 0,
                blocked: false,
                clipboard_requests_denied: 0,
            },
            cells: vec![Cell::default()],
        };
        assert!(!view.update_frame(Some(ScreenViewState::Live), Some(&Arc::new(frame.clone()))));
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
            assert!(!view.update_frame(
                screens.state(reopened),
                screens.shared_frame(reopened).as_ref()
            ));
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
            find: None,
            foreground: None,
            held: None,
            clipboard: None,
            exit: None,
            launch_failed,
            fit_refused: false,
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
