use super::{
    bind_button_action,
    design::ActiveCateTheme,
    layout_session::LayoutControls,
    presence_chrome,
    review_session::ReviewScreens,
    terminal, terminal_keys,
    terminal_pointer::{Grid, Pointer},
    terminal_session::{TerminalPane, TerminalPanes},
    worker::{CanvasDemand, CanvasFilesMount, PresenceInput, Request},
};
use cate_client::TerminalMouseEvent;
use cate_desktop::CanvasViewport;
use cate_model::{
    Canvas, CanvasId, Dock, Document, EpochId, NodeId, PanelId, PanelKind, Placement, Point, Rect,
};
use cate_protocol::{
    external_api::TerminalResource,
    terminal_screen::{Frame, Size, modes},
};
use gpui_kit::{
    AccessibleAction, AnyElement, AnyView, ClickEvent, Context, Entity, FocusHandle, IntoElement,
    KeyDownEvent, KeyUpEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Role,
    Subscription, Task, Window,
    component::{
        ActiveTheme, Sizable,
        button::{Button, ButtonVariants},
    },
    div,
    prelude::*,
    px,
};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
    sync::Arc,
};
use tokio::sync::{mpsc, watch};

mod agent_spawn;
mod agent_status;
mod agent_steps;
mod arrangement;
mod browser_panel;
mod camera;
mod canvas_close;
pub(super) use browser_panel::{KEYBOARD_CONTEXT, bind_browser_keys, page_key};
mod detached;
mod dropped_files;
mod editor_close;
mod editor_panel;
mod grid;
mod keep_awake;
mod layout_history;
mod menu_commands;
mod node_dock;
mod node_drag;
mod node_menu;
mod node_motion;
mod panel_creation;
mod panel_drag;
mod placement_picker;
mod relation_drop;
mod relation_editor;
mod relations;
mod reveal;
mod review_panel;
mod shortcuts;
mod surface_picker;
mod tab_menu;
mod terminal_caption;
mod terminal_clipboard;
mod terminal_close;
#[cfg(test)]
pub(super) use terminal_close::close_asks as terminal_close_asks;
#[cfg(test)]
pub(super) use terminal_close::closes_recoverably as terminal_closes_recoverably;
pub(super) use terminal_close::tab_title as terminal_tab_title;
pub(super) use terminal_close::titled_program as terminal_titled_program;
mod terminal_conversation;
mod terminal_drop;
mod terminal_find;
mod terminal_ime;
mod terminal_links;
mod terminal_navigation;
mod terminal_open_focus;
mod terminal_prompt_queue;
mod terminal_scrollback;
mod terminal_selection;
mod terminal_usage;
mod toolbar;
mod tools;
mod wheel;
mod window_dock;
mod worktree_tint;
mod zoom;
pub(super) use menu_commands::CanvasCommand;
use terminal_find::TerminalFindInput;
pub(super) use terminal_ime::CompositionReset;
pub(super) use terminal_links::LinkResolver;
use terminal_links::{LinkHover, LinkPress};
use terminal_navigation::{LINK_FAILURE, PendingLink};
use terminal_prompt_queue::PromptQueueInput;
use terminal_selection::Selection;
pub(super) use worktree_tint::terminal_choices;

const MARGIN: f64 = 24.0;
const MIN_ZOOM: f64 = 0.05;
const MAX_ZOOM: f64 = 3.0;

struct TerminalSurface {
    panel: PanelId,
    frame: Arc<Frame>,
    grid: Rc<Cell<Option<Grid>>>,
    fit: Rc<Cell<Option<Size>>>,
}

pub(super) struct WorkspaceCanvas {
    folder: cate_desktop::DesktopWorkspace,
    document: Arc<Document>,
    layout: Option<LayoutControls>,
    layout_send_failed: bool,
    relation_editor: Option<relation_editor::RelationEditor>,
    terminal_caption: Option<terminal_caption::TerminalCaptionEdit>,
    node_drag: Option<node_drag::NodeDrag>,
    panel_drag: Option<panel_drag::PanelDrag>,
    split_drag: Option<node_dock::SplitDrag>,
    /// The tab each stack shows; client state, never in the document.
    active_tabs: BTreeMap<cate_model::DockId, PanelId>,
    dock_state: window_dock::DockState,
    snap_to_grid: bool,
    /// Settings › Canvas: new panels wait for a picked spot.
    placement_picker: bool,
    chat_scroll: gpui_kit::ScrollHandle,
    chat_seen: Cell<usize>,
    /// The agent session a Review panel filters to once it lists it; the
    /// panel is unknown while a new Review panel is still being created.
    pending_review_source: Option<(Option<PanelId>, cate_protocol::terminal_rpc::SessionId)>,
    /// Fails `pending_review_source` if Review never lists the session.
    pending_review_deadline: Option<gpui_kit::Task<()>>,
    /// The agent session whose changes could not be opened.
    agent_changes_failed: Option<cate_protocol::terminal_rpc::SessionId>,
    open_steps: BTreeSet<(PanelId, usize)>,
    agents: Arc<super::agent_spawn::AgentSpawnScreen>,
    agent_activity: Option<Arc<cate_desktop::AgentNotificationSnapshot>>,
    terminals: TerminalPanes,
    review: Arc<ReviewScreens>,
    /// This device's Review display, shared by every Review panel.
    review_display: super::review_session::ReviewDisplay,
    /// Review panels' open search fields (client-only, like legacy).
    review_search: BTreeMap<PanelId, review_panel::ReviewSearch>,
    mounted_files: Option<(CanvasFilesMount, AnyView, bool)>,
    /// The Editor that closes once the save its close prompt started lands.
    close_after_save: Option<Subscription>,
    browser_traversal: Arc<super::browser_traversal::TraversalControls>,
    browser_favicons: Entity<super::browser_favicons::BrowserFavicons>,
    browser_selection: BTreeMap<PanelId, u64>,
    browser_open_focus: BTreeMap<PanelId, (cate_model::EpochId, u64)>,
    browser_address: Option<browser_panel::AddressEdit>,
    browser_viewport: Option<browser_panel::ViewportEdit>,
    browser_surface: browser_panel::BrowserSurfaces,
    requests: mpsc::Sender<Request>,
    canvas_demand: watch::Sender<CanvasDemand>,
    presence: watch::Sender<Option<PresenceInput>>,
    presence_attachment: Option<u64>,
    terminal_focus: Option<PanelId>,
    terminal_keys: terminal_keys::PressedKeys,
    terminal_ime: terminal_ime::TerminalIme,
    terminal_focus_reported: Option<TerminalResource>,
    /// Focus and activation observers of each window a terminal was focused in.
    terminal_focus_observers: Vec<(gpui_kit::AnyWindowHandle, [Subscription; 3])>,
    terminal_reveal: Option<(PanelId, bool)>,
    /// A terminal the user just opened, focused once the layout shows it.
    terminal_open_focus: Option<PanelId>,
    /// A Files panel the user just opened, given the Files tree once it lands.
    files_open_browse: Option<PanelId>,
    terminal_find: Option<TerminalFindInput>,
    prompt_queue_input: Option<PromptQueueInput>,
    terminal_pointers: BTreeMap<PanelId, Pointer>,
    terminal_selection: Option<Selection>,
    terminal_copy_task: Option<Task<()>>,
    terminal_link_resolver: LinkResolver,
    terminal_link_press: Option<LinkPress>,
    terminal_link_hover: Option<LinkHover>,
    terminal_link: Option<PendingLink>,
    terminal_link_failed: bool,
    /// The last drawn surface of each terminal, for its tab menu's fit.
    terminal_surfaces: RefCell<BTreeMap<PanelId, Rc<TerminalSurface>>>,
    tab_menu: Option<tab_menu::TabMenu>,
    canvas: Option<CanvasId>,
    selection: BTreeSet<NodeId>,
    arrangement_open: bool,
    arrangement_error: Option<&'static str>,
    focus: FocusHandle,
    origin: Point,
    zoom: f64,
    zoom_edit: Option<zoom::ZoomEdit>,
    fitted: bool,
}

#[derive(Debug, PartialEq)]
pub(super) struct CanvasDocument {
    pub document: Arc<Document>,
    pub layout: Option<LayoutControls>,
    pub reveal_terminal: Option<PanelId>,
    pub file_attachment: Option<cate_client::FileAttachment>,
    pub files_mount: Option<CanvasFilesMount>,
    pub browser_opened: Arc<BTreeMap<PanelId, (u64, u64)>>,
    pub browser_traversal: Arc<super::browser_traversal::TraversalControls>,
}

pub(super) struct CanvasPorts {
    pub requests: mpsc::Sender<Request>,
    pub demand: watch::Sender<CanvasDemand>,
    pub terminal_links: LinkResolver,
    pub terminal_ime_reset: CompositionReset,
    pub presence: watch::Sender<Option<PresenceInput>>,
}

impl WorkspaceCanvas {
    /// Where the toolbar or the empty window's chooser painted last.
    pub(super) fn tour_toolbar(&self) -> super::onboarding::Anchor {
        self.dock_state.tour_toolbar.clone()
    }

    pub(super) fn browser_favicons(&self) -> Entity<super::browser_favicons::BrowserFavicons> {
        self.browser_favicons.clone()
    }

    pub(super) fn set_presence_attachment(
        &mut self,
        attachment: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        if self.presence_attachment != attachment {
            self.presence_attachment = attachment;
            self.browser_favicons.update(cx, |favicons, cx| {
                if favicons.clear(cx) {
                    cx.notify();
                }
            });
            self.retire_browser_demand();
            cx.notify();
        }
    }

    fn publish_presence(&self, viewed: BTreeSet<PanelId>, focused: Option<PanelId>) {
        if let Some(attachment) = self.presence_attachment {
            presence_chrome::observe_canvas(&self.presence, attachment, viewed, focused);
        }
    }

    pub fn new(
        folder: cate_desktop::DesktopWorkspace,
        document: &CanvasDocument,
        terminals: TerminalPanes,
        review: Arc<ReviewScreens>,
        ports: CanvasPorts,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self {
            folder,
            document: Arc::clone(&document.document),
            layout: document.layout.clone(),
            layout_send_failed: false,
            relation_editor: None,
            terminal_caption: None,
            node_drag: None,
            panel_drag: None,
            split_drag: None,
            active_tabs: BTreeMap::new(),
            dock_state: window_dock::DockState::default(),
            snap_to_grid: false,
            placement_picker: true,
            chat_scroll: gpui_kit::ScrollHandle::new(),
            chat_seen: Cell::new(0),
            pending_review_source: None,
            pending_review_deadline: None,
            agent_changes_failed: None,
            open_steps: BTreeSet::new(),
            agents: Arc::default(),
            agent_activity: None,
            terminals,
            review,
            review_display: Default::default(),
            review_search: BTreeMap::new(),
            mounted_files: None,
            close_after_save: None,
            browser_traversal: Arc::clone(&document.browser_traversal),
            browser_favicons: cx.new(super::browser_favicons::BrowserFavicons::new),
            browser_selection: BTreeMap::new(),
            browser_open_focus: BTreeMap::new(),
            browser_address: None,
            browser_viewport: None,
            browser_surface: browser_panel::BrowserSurfaces::default(),
            requests: ports.requests,
            canvas_demand: ports.demand,
            presence: ports.presence,
            presence_attachment: None,
            terminal_focus: None,
            terminal_keys: terminal_keys::PressedKeys::default(),
            terminal_ime: terminal_ime::TerminalIme::new(ports.terminal_ime_reset),
            terminal_focus_reported: None,
            terminal_focus_observers: Vec::new(),
            terminal_reveal: document.reveal_terminal.clone().map(|panel| (panel, false)),
            terminal_open_focus: None,
            files_open_browse: None,
            terminal_find: None,
            prompt_queue_input: None,
            terminal_pointers: BTreeMap::new(),
            terminal_selection: None,
            terminal_copy_task: None,
            terminal_link_resolver: ports.terminal_links,
            terminal_link_press: None,
            terminal_link_hover: None,
            terminal_link: None,
            terminal_link_failed: false,
            terminal_surfaces: RefCell::default(),
            tab_menu: None,
            canvas: None,
            selection: BTreeSet::new(),
            arrangement_open: false,
            arrangement_error: None,
            focus: cx.focus_handle().tab_stop(true),
            origin: Point { x: 0.0, y: 0.0 },
            zoom: 1.0,
            zoom_edit: None,
            fitted: false,
        };
        view.reconcile_selection();
        view.reconcile_browser_selection();
        view
    }

    pub fn update_workspace(
        &mut self,
        document: &CanvasDocument,
        terminals: TerminalPanes,
        review: Arc<ReviewScreens>,
        cx: &mut Context<Self>,
    ) {
        let browser_focus_changed = browser_panel::apply_browser_open_focus(
            &document.document,
            document.layout.as_ref().map(|layout| &layout.epoch),
            &document.browser_opened,
            &mut self.browser_open_focus,
            &mut self.browser_selection,
        );
        let reveal_changed = document.reveal_terminal.as_ref()
            != self.terminal_reveal.as_ref().map(|(panel, _)| panel);
        let document_changed = !Arc::ptr_eq(&self.document, &document.document);
        if !document_changed
            && self.layout == document.layout
            && Arc::ptr_eq(&self.terminals, &terminals)
            && Arc::ptr_eq(&self.review, &review)
            && !browser_focus_changed
            && Arc::ptr_eq(&self.browser_traversal, &document.browser_traversal)
            && !reveal_changed
        {
            return;
        }
        // Keep the local draft during a temporary disconnect. A new epoch
        // cannot submit it and a new canvas retires it.
        if self.layout != document.layout {
            self.layout_send_failed = false;
            self.layout.clone_from(&document.layout);
        }
        if document_changed {
            self.document = Arc::clone(&document.document);
            self.browser_open_focus
                .retain(|panel, _| self.document.panels.contains_key(panel));
        }
        if document_changed || browser_focus_changed {
            self.reconcile_browser_selection();
        }
        self.browser_traversal = Arc::clone(&document.browser_traversal);
        self.reconcile_browser_address();
        self.reconcile_browser_viewport();
        if reveal_changed {
            self.terminal_reveal = document.reveal_terminal.clone().map(|panel| (panel, false));
        }
        self.reconcile_relation_source();
        self.reconcile_node_drag();
        self.reconcile_panel_drag();
        self.reconcile_split_drag();
        self.review = review;
        self.terminal_pointers.retain(|id, pointer| {
            self.terminals
                .get(id)
                .and_then(|pane| pane.frame.as_ref())
                .zip(
                    terminals
                        .get(id)
                        .and_then(|pane| pane.frame.as_ref().map(|frame| (frame, pane))),
                )
                .is_some_and(|(old, (new, pane))| {
                    let same_terminal = old.cursor.epoch == new.cursor.epoch
                        && old.cursor.terminal == new.cursor.terminal;
                    if same_terminal {
                        pointer.observe_modes(new.metadata.modes);
                        if !pane.writable || old.cursor.viewport != new.cursor.viewport {
                            pointer.retire_reports();
                        }
                    }
                    same_terminal
                })
        });
        self.prune_prompt_queue_input(&terminals);
        self.copy_terminal_clipboards(&terminals, cx);
        self.terminals = terminals;
        self.reconcile_terminal_caption();
        self.retire_terminal_link_if_replaced();
        if self.terminal_selection.as_ref().is_some_and(|selection| {
            self.terminals
                .get(selection.panel())
                .filter(|pane| !pane.scrolling && !pane.failed)
                .and_then(|pane| pane.frame.as_ref())
                .is_none_or(|frame| !selection.matches(selection.panel(), frame))
        }) {
            self.clear_terminal_selection();
        }
        if self.terminal_find.as_ref().is_some_and(|find| {
            self.terminals.get(&find.session.panel).is_none_or(|pane| {
                pane.session.id != find.session
                    || pane.conversation.is_some()
                    || pane.prompt_queue.is_some()
            })
        }) {
            self.terminal_find = None;
        }
        if self.terminal_focus.as_ref().is_some_and(|panel| {
            self.terminals
                .get(panel)
                .is_none_or(|pane| pane.frame.is_none() || pane.conversation.is_some())
        }) {
            self.terminal_focus = None;
        }
        self.terminal_keys
            .observe(self.terminal_focus.as_ref().and_then(|panel| {
                let (frame, target) = terminal_key_view(self.terminals.get(panel)?)?;
                Some((target, frame.metadata.modes))
            }));
        self.reconcile_selection();
        self.retire_terminal_ime_if_replaced();
        cx.notify();
    }

    fn reconcile_selection(&mut self) {
        let next = self
            .canvas
            .as_ref()
            .filter(|id| self.document.canvases.contains_key(*id))
            .cloned()
            .or_else(|| self.document.canvases.keys().next().cloned());
        self.select_canvas(next);
        if let Some(canvas) = self
            .canvas
            .as_ref()
            .and_then(|id| self.document.canvases.get(id))
        {
            self.selection
                .retain(|selected| canvas.nodes.contains_key(selected));
            self.dock_state
                .node_order
                .retain(|node| canvas.nodes.contains_key(node));
        } else {
            self.selection.clear();
        }
    }

    fn select_canvas(&mut self, canvas: Option<CanvasId>) {
        if self.canvas != canvas {
            // Each canvas keeps this client's camera.
            if let Some(previous) = self.canvas.take().filter(|_| self.fitted) {
                self.dock_state
                    .cameras
                    .insert(previous, (self.origin, self.zoom));
            }
            let camera = canvas
                .as_ref()
                .and_then(|canvas| self.dock_state.cameras.get(canvas).copied());
            self.canvas = canvas;
            self.terminal_link_press = None;
            self.terminal_link_hover = None;
            self.terminal_link = None;
            self.terminal_link_failed = false;
            self.browser_address = None;
            self.browser_viewport = None;
            self.relation_editor = None;
            self.terminal_caption = None;
            self.node_drag = None;
            self.selection.clear();
            self.arrangement_open = false;
            self.arrangement_error = None;
            self.zoom_edit = None;
            self.terminal_focus = None;
            self.terminal_keys.observe(None);
            self.terminal_ime.observe(None);
            self.clear_terminal_selection();
            match camera {
                Some((origin, zoom)) => {
                    self.origin = origin;
                    self.zoom = zoom;
                    self.fitted = true;
                }
                // A canvas this client has not viewed starts from the
                // initial camera, not the previous canvas's.
                None => {
                    self.origin = Point { x: 0.0, y: 0.0 };
                    self.zoom = 1.0;
                    self.fitted = false;
                }
            }
        }
    }

    /// Brings `panel` on screen (sidebar panel tree, command palette): shows
    /// its tab, and the canvas tab for a panel on a canvas, selects and fits
    /// its node, raises a detached window holding it and gives a terminal
    /// the keyboard.
    pub(super) fn reveal_panel(
        &mut self,
        panel: &PanelId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(plan) = reveal::reveal_plan(&self.document, panel) else {
            return;
        };
        // Outermost first: the canvas tab selects its canvas.
        for (stack, panel) in plan.tabs.iter().rev() {
            self.show_tab(stack, panel);
        }
        if let Some((canvas, node, rect)) = plan.node {
            self.select_canvas(Some(canvas));
            self.select_node(Some(node.clone()));
            // Like legacy, the revealed panel takes the keyboard: Close
            // Panel and the other panel commands act on it.
            self.terminal_focus = None;
            self.dock_state.surface_focus = None;
            self.terminal_keys.observe(None);
            self.terminal_ime.observe(None);
            self.dock_state.revealed = Some((node, panel.clone()));
            self.fit_rect(window, rect);
        }
        if plan.focus_terminal {
            let node = self
                .dock_state
                .revealed
                .as_ref()
                .map(|(node, _)| node.clone());
            self.focus_terminal(panel, &node, window, cx);
        }
        if let Some(Some(handle)) = plan
            .window
            .filter(|target| *target != cate_model::WindowId::main())
            .and_then(|target| self.dock_state.detached.get(&target).copied())
        {
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_, window, _| window.activate_window());
            });
        }
        cx.notify();
    }

    fn reveal_worktree_terminal(&mut self, window: &Window) {
        let Some((panel, false)) = self.terminal_reveal.as_ref() else {
            return;
        };
        let panel = panel.clone();
        self.terminal_reveal = Some((panel.clone(), true));
        let Ok(mut placements) = self.document.placements() else {
            return;
        };
        if let Some(Placement::Canvas { canvas, node, .. }) = placements.remove(&panel)
            && let Some(rect) = self
                .document
                .canvases
                .get(&canvas)
                .and_then(|canvas| canvas.nodes.get(&node))
                .map(|node| node.rect)
        {
            self.select_canvas(Some(canvas));
            self.select_node(Some(node));
            self.fit_rect(window, rect);
        }
    }

    /// Selects `node` alone and brings it to the front, like legacy focus.
    fn select_node(&mut self, node: Option<NodeId>) {
        self.dock_state.revealed = None;
        self.selection.clear();
        if let Some(node) = &node {
            self.dock_state.node_order.raise(node);
        }
        self.selection.extend(node);
    }

    fn canvas(&self) -> Option<&Canvas> {
        self.document.canvases.get(self.canvas.as_ref()?)
    }

    pub fn update_agents(
        &mut self,
        agents: Arc<super::agent_spawn::AgentSpawnScreen>,
        cx: &mut Context<Self>,
    ) {
        if self.agents != agents {
            self.agents = agents;
            cx.notify();
        }
    }

    pub fn update_placement_picker(&mut self, enabled: bool) {
        self.placement_picker = enabled;
    }

    pub fn update_snapping(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.snap_to_grid != enabled {
            self.snap_to_grid = enabled;
            cx.notify();
        }
    }

    fn editable_epoch(&self) -> Option<&EpochId> {
        self.layout.as_ref().map(|layout| &layout.epoch)
    }

    /// Redraws once the camera settles, so nodes lingering after a pan or
    /// zoom unmount then.
    fn schedule_mount_settle(
        &mut self,
        now: std::time::Instant,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(at) = self.dock_state.mount_linger.settles_at() else {
            return;
        };
        if self.dock_state.mount_settle.is_some() {
            return;
        }
        let timer = cx
            .background_executor()
            .timer(at.saturating_duration_since(now));
        self.dock_state.mount_settle = Some(cx.spawn_in(window, async move |view, cx| {
            timer.await;
            let _ = view.update(cx, |view, cx| {
                view.dock_state.mount_settle = None;
                cx.notify();
            });
        }));
    }

    fn viewport(&self, window: &Window) -> Option<CanvasViewport> {
        let (width, height) = self.scene_dimensions(window);
        CanvasViewport::new(self.origin, self.zoom, width, height)
    }

    fn fit(&mut self, window: &Window) {
        if self.gesture_active() {
            return;
        }
        let Some(corners) = self.canvas().and_then(canvas_bounds) else {
            return;
        };
        self.fit_rect(window, corners);
    }

    fn fit_rect(&mut self, window: &Window, corners: Rect) {
        let (width, height) = self.scene_dimensions(window);
        let available_width = (width - 2.0 * MARGIN).max(1.0);
        let available_height = (height - 2.0 * MARGIN).max(1.0);
        let zoom = (available_width / corners.width)
            .min(available_height / corners.height)
            .clamp(MIN_ZOOM, 1.0);
        let origin = Point {
            x: corners.x + (corners.width - width / zoom) / 2.0,
            y: corners.y + (corners.height - height / zoom) / 2.0,
        };
        if CanvasViewport::new(origin, zoom, width, height).is_some() {
            self.origin = origin;
            self.zoom = zoom;
            self.fitted = true;
        }
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.gesture_active() {
            if event.keystroke.key == "escape" {
                self.cancel_node_drag(cx);
            }
            cx.stop_propagation();
            return;
        }
        if self.placement_key(event, window, cx) {
            return;
        }
        if event.keystroke.key == "escape" && self.escape_tab_menu(window, cx) {
            cx.stop_propagation();
            return;
        }
        if event.keystroke.key == "escape"
            && self.terminal_focus.is_none()
            && (self.close_terminal_caption(window, cx)
                || self.close_relation_editor(window, cx)
                || self.close_relation_drop(cx)
                || self.close_arrangement_menu(cx))
        {
            cx.stop_propagation();
            return;
        }
        if self.terminal_find_key(event, window, cx) {
            return;
        }
        if self.terminal_copy_key(event, cx) {
            cx.stop_propagation();
            return;
        }
        if self.terminal_scrollback_key(event, cx) {
            cx.stop_propagation();
            return;
        }
        if self.layout_history_key(event, window, cx) {
            return;
        }
        if self.canvas_shortcut(event, window, cx) {
            return;
        }
        if self.canvas_plain_key(event, window, cx) {
            return;
        }
        if self.surface_key(event, cx) {
            return;
        }
        self.report_terminal_focus(self.focus.is_focused(window) && window.is_window_active());
        if let Some(panel) = self.terminal_focus.as_ref()
            && let Some(pane) = self.terminals.get(panel).filter(|pane| pane.writable)
            && pane.frame.is_some()
        {
            let Some((frame, target)) = terminal_key_view(pane)
                .filter(|_| self.focus.is_focused(window) && window.is_window_active())
            else {
                self.terminal_keys.observe(None);
                return;
            };
            if self.terminal_ime.is_composing()
                && !event.keystroke.modifiers.control
                && !event.keystroke.modifiers.platform
                && !event.keystroke.modifiers.function
            {
                cx.stop_propagation();
                return;
            }
            let input = if terminal_keys::paste_shortcut(event) {
                cx.stop_propagation();
                if event.is_held {
                    return;
                }
                cx.read_from_clipboard()
                    .and_then(terminal_keys::TerminalInput::paste)
            } else {
                terminal_keys::key_down_with_option(
                    true,
                    event,
                    frame.metadata.modes,
                    super::terminal_settings::option_is_meta(cx),
                )
            };
            if let Some(input) = input {
                let release = input.release_candidate();
                if self
                    .requests
                    .try_send(Request::TerminalInput {
                        panel: panel.clone(),
                        cursor: frame.cursor.clone(),
                        input,
                    })
                    .is_ok()
                {
                    self.terminal_keys
                        .observe(Some((target, frame.metadata.modes)));
                    self.terminal_keys.press(event, release);
                }
                cx.stop_propagation();
            }
        }
    }

    fn key_up(&mut self, event: &KeyUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(panel) = self.terminal_focus.as_ref().filter(|_| {
            self.node_drag.is_none() && self.focus.is_focused(window) && window.is_window_active()
        }) else {
            self.terminal_keys.observe(None);
            return;
        };
        let Some((frame, target)) = self.terminals.get(panel).and_then(terminal_key_view) else {
            self.terminal_keys.observe(None);
            return;
        };
        self.terminal_keys
            .observe(Some((target, frame.metadata.modes)));
        if let Some(input) = self.terminal_keys.release(event) {
            let _ = self.requests.try_send(Request::TerminalInput {
                panel: panel.clone(),
                cursor: frame.cursor.clone(),
                input,
            });
            cx.stop_propagation();
        }
    }

    fn publish_canvas_demand(
        &self,
        mut terminals: Vec<PanelId>,
        mut review: Vec<PanelId>,
        preferred_browser: Option<&PanelId>,
    ) {
        // Detached windows show panels too.
        for demand in self.dock_state.detached_demand.values() {
            for terminal in &demand.terminals {
                if terminals.len() < cate_client::MAX_CLIENT_SCREENS
                    && !terminals.contains(terminal)
                {
                    terminals.push(terminal.clone());
                }
            }
            for panel in &demand.review {
                if !review.contains(panel) {
                    review.push(panel.clone());
                }
            }
        }
        review.truncate(cate_client::MAX_REVIEW_PANELS);
        let browser: Vec<_> = self.browser_demands().into_values().collect();
        self.canvas_demand.send_if_modified(|old| {
            if old.folder.as_ref() == Some(&self.folder)
                && old.terminals == terminals
                && old.review == review
                && old.browser == browser
                && old.preferred_browser.as_ref() == preferred_browser
            {
                return false;
            }
            *old = CanvasDemand {
                folder: Some(self.folder.clone()),
                terminals,
                review,
                browser,
                preferred_browser: preferred_browser.cloned(),
                pdf: if old.folder.as_ref() == Some(&self.folder) {
                    old.pdf.clone()
                } else {
                    None
                },
            };
            true
        });
    }

    fn render_terminal(
        &self,
        id: &PanelId,
        node: Option<NodeId>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(pane) = self.terminals.get(id) else {
            return div()
                .px_2()
                .text_sm()
                .child("Waiting for terminal")
                .into_any_element();
        };
        if let Some(usage) = &pane.usage {
            return self.render_terminal_usage(usage, cx);
        }
        if let (Some(conversation), Some(target)) = (&pane.conversation, pane.resource()) {
            let shown = conversation.messages.len()
                + pane
                    .prompt_queue
                    .as_ref()
                    .and_then(|queue| queue.queue.as_ref())
                    .map_or(0, |queue| queue.prompts.len());
            if self.chat_seen.replace(shown) != shown {
                self.chat_scroll.scroll_to_bottom();
            }
            return self.render_terminal_conversation(
                target,
                conversation,
                pane.prompt_queue.as_deref(),
                pane.session.state == cate_protocol::terminal_rpc::SessionState::Running,
                cx,
            );
        }
        let find_controls = self.render_terminal_find(id, pane, cx);
        if let Some(frame) = &pane.frame {
            let highlight = self
                .current_terminal_find(id, pane, cx)
                .and_then(|find| find.state.highlight(frame))
                .cloned();
            let surface = Rc::new(TerminalSurface {
                panel: id.clone(),
                frame: Arc::clone(frame),
                grid: Rc::new(Cell::new(None)),
                fit: Rc::new(Cell::new(None)),
            });
            let selection = self.selected_terminal_cells(id, frame);
            let link_hover = self
                .terminal_link_hover
                .as_ref()
                .filter(|hover| &hover.panel == id && hover.cursor == frame.cursor)
                .map(|hover| hover.cells.clone());
            let ime_scope = self
                .terminal_ime
                .scope()
                .filter(|scope| &scope.session.panel == id)
                .cloned();
            let focus = self.focus.clone();
            let canvas = cx.entity().downgrade();
            let displayed = frame.cursor.clone();
            let writable = pane.writable && frame.cursor.viewport == 0;
            let scrolling = pane.scrolling;
            let mut body = div()
                .id(format!("terminal-screen-{}", id.as_str()))
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .on_click({
                    let surface = Rc::clone(&surface);
                    let node = node.clone();
                    cx.listener(move |view, event: &ClickEvent, window, cx| {
                        if let Some(press) = view.terminal_link_press.take()
                            && let Some(grid) = surface.grid.get()
                            && view.terminals.get(&surface.panel).is_some_and(|pane| {
                                !pane.scrolling
                                    && !pane.failed
                                    && pane
                                        .frame
                                        .as_ref()
                                        .is_some_and(|frame| frame.cursor == surface.frame.cursor)
                            })
                            && let Some(link) =
                                press.release(&surface.panel, &surface.frame, grid, event)
                        {
                            view.open_terminal_link(&surface.panel, link, window, cx);
                            return;
                        }
                        view.focus_terminal(&surface.panel, &node, window, cx);
                        cx.stop_propagation();
                    })
                })
                .on_any_mouse_down({
                    let surface = Rc::clone(&surface);
                    let node = node.clone();
                    cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                        if event.button == MouseButton::Left {
                            view.terminal_link_press =
                                surface.grid.get().filter(|_| !scrolling).and_then(|grid| {
                                    LinkPress::capture(&surface.panel, &surface.frame, grid, event)
                                });
                            if view.terminal_link_press.is_some() {
                                view.clear_terminal_selection();
                                view.focus_terminal(&surface.panel, &node, window, cx);
                                return;
                            }
                        }
                        if !scrolling && view.start_terminal_selection(&surface, event, writable) {
                            view.focus_terminal(&surface.panel, &node, window, cx);
                            cx.stop_propagation();
                        } else if writable && let Some(grid) = surface.grid.get() {
                            let pointer = view
                                .terminal_pointers
                                .entry(surface.panel.clone())
                                .or_default();
                            if let Some(mouse) =
                                pointer.press(grid, surface.frame.metadata.modes, event)
                            {
                                if view.send_terminal_mouse(&surface, mouse) {
                                    view.focus_terminal(&surface.panel, &node, window, cx);
                                    cx.stop_propagation();
                                } else {
                                    view.terminal_pointers.remove(&surface.panel);
                                }
                            }
                        }
                    })
                })
                .capture_any_mouse_up({
                    let surface = Rc::clone(&surface);
                    cx.listener(move |view, event: &MouseUpEvent, _, cx| {
                        if event.button == MouseButton::Left
                            && view.move_terminal_selection(&surface, event.position, false, cx)
                        {
                            cx.stop_propagation();
                        } else if writable
                            && let Some(pointer) = view.terminal_pointers.get_mut(&surface.panel)
                            && let Some(mouse) = pointer.release(
                                surface.grid.get(),
                                surface.frame.metadata.modes,
                                event,
                            )
                            && view.send_terminal_mouse(&surface, mouse)
                        {
                            cx.stop_propagation();
                        }
                    })
                })
                .on_mouse_up_out(MouseButton::Left, {
                    let surface = Rc::clone(&surface);
                    cx.listener(move |view, event: &MouseUpEvent, _, cx| {
                        if view.move_terminal_selection(&surface, event.position, false, cx) {
                            cx.stop_propagation();
                        }
                    })
                })
                .when(link_hover.is_some(), |body| body.cursor_pointer())
                .on_drop({
                    let surface = Rc::clone(&surface);
                    let node = node.clone();
                    cx.listener(move |view, drop: &gpui_kit::ExternalPaths, window, cx| {
                        if view.drop_on_terminal(&surface, drop.paths(), writable) {
                            view.focus_terminal(&surface.panel, &node, window, cx);
                            cx.stop_propagation();
                        }
                    })
                })
                .on_drop({
                    let surface = Rc::clone(&surface);
                    let node = node.clone();
                    cx.listener(move |view, drag: &super::files::FilesDrag, window, cx| {
                        if view.drop_files_rows(&surface, drag, writable) {
                            view.focus_terminal(&surface.panel, &node, window, cx);
                            cx.stop_propagation();
                        }
                    })
                })
                .on_hover(cx.listener(|view, hovered: &bool, _, cx| {
                    if !hovered && view.terminal_link_hover.take().is_some() {
                        cx.notify();
                    }
                }))
                .on_mouse_move({
                    let surface = Rc::clone(&surface);
                    cx.listener(move |view, event: &MouseMoveEvent, _, cx| {
                        let hover = surface.grid.get().filter(|_| !scrolling).and_then(|grid| {
                            LinkHover::at(
                                &surface.panel,
                                &surface.frame,
                                grid,
                                event.position,
                                event.modifiers,
                            )
                        });
                        if view.terminal_link_hover != hover {
                            view.terminal_link_hover = hover;
                            cx.notify();
                        }
                        if view.move_terminal_selection(
                            &surface,
                            event.position,
                            event.pressed_button == Some(MouseButton::Left),
                            cx,
                        ) {
                            cx.stop_propagation();
                        } else if writable
                            && view.requests.capacity() > 2
                            && let Some(mouse) = view
                                .terminal_pointers
                                .entry(surface.panel.clone())
                                .or_default()
                                .motion(surface.grid.get(), surface.frame.metadata.modes, event)
                        {
                            view.send_terminal_mouse(&surface, mouse);
                        }
                    })
                })
                .on_scroll({
                    let surface = Rc::clone(&surface);
                    cx.listener(move |view, event, _, cx| {
                        view.terminal_wheel(&surface, writable, event, cx);
                    })
                });
            if writable {
                body = body
                    .role(Role::Button)
                    .aria_label("Focus terminal")
                    .on_a11y_action(AccessibleAction::Click, {
                        let view = cx.entity().downgrade();
                        let id = id.clone();
                        let node = node.clone();
                        move |_, window, app| {
                            let _ = view.update(app, |view, cx| {
                                view.focus_terminal(&id, &node, window, cx);
                            });
                        }
                    });
                for button in [MouseButton::Left, MouseButton::Middle, MouseButton::Right] {
                    let surface = Rc::clone(&surface);
                    body = body.on_mouse_up_out(
                        button,
                        cx.listener(move |view, event, _, _| {
                            if let Some(pointer) = view.terminal_pointers.get_mut(&surface.panel)
                                && let Some(mouse) = pointer.release(
                                    surface.grid.get(),
                                    surface.frame.metadata.modes,
                                    event,
                                )
                            {
                                view.send_terminal_mouse(&surface, mouse);
                            }
                        }),
                    );
                }
            }
            {
                let mut surfaces = self.terminal_surfaces.borrow_mut();
                surfaces.retain(|panel, _| self.terminals.contains_key(panel));
                surfaces.insert(id.clone(), Rc::clone(&surface));
            }
            body = body
                .relative()
                .children(terminal_scrollback::scroll_thumb(frame, cx));
            return div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .gap_1()
                        .px_1()
                        .children(self.agent_terminal_actions(id, pane, cx)),
                )
                .children(find_controls)
                .child(body.child(terminal::screen(
                    Arc::clone(frame),
                    highlight,
                    selection,
                    link_hover,
                    Rc::clone(&surface.grid),
                    Rc::clone(&surface.fit),
                    (self.terminal_focus.as_ref() == Some(id)).then(|| self.focus.clone()),
                    move |caret, window, cx| {
                        if let Some(scope) = ime_scope
                            && focus.is_focused(window)
                            && let Some(discard) = terminal_ime::capture_discard(window, cx)
                        {
                            window.handle_input(
                                &focus,
                                terminal_ime::Handler {
                                    canvas,
                                    scope,
                                    displayed,
                                    caret,
                                    discard,
                                },
                                cx,
                            );
                        }
                    },
                )))
                .into_any_element();
        }
        // Without a screen the panel keeps the terminal's place and centers
        // its state, as the legacy view did ("Starting terminal…", or a
        // card with the one action that brings the shell back).
        let theme = cx.theme();
        let centered = div()
            .flex()
            .flex_1()
            .min_h_0()
            .items_center()
            .justify_center()
            .bg(theme.background);
        let card = |title: &'static str| {
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap_2()
                .mx_6()
                .p_4()
                .rounded_lg()
                .border_1()
                .border_color(theme.border)
                .bg(theme.secondary)
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(title),
                )
        };
        // A terminal the runtime never launched starts by itself and shows
        // "Starting terminal…" below.
        if pane.can_start() && !pane.awaits_start() {
            let session = pane.session.id.clone();
            let (title, action) = if pane.start_failed() {
                ("Failed to start terminal", "Retry")
            } else {
                ("Terminal stopped", "Restart Terminal")
            };
            return centered
                .child(
                    card(title).child(
                        Button::new(format!("start-terminal-{}", id.as_str()))
                            .label(action)
                            .primary()
                            .small()
                            .on_click(cx.listener(move |view, _, _, cx| {
                                let _ = view
                                    .requests
                                    .try_send(Request::StartTerminal(session.clone()));
                                cx.stop_propagation();
                            })),
                    ),
                )
                .into_any_element();
        }
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .children(find_controls)
            .child(if pane.failed {
                centered.child(card("Terminal screen unavailable"))
            } else {
                centered.child(
                    div()
                        .id("terminal-starting")
                        .role(Role::Status)
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("Starting terminal…"),
                )
            })
            .into_any_element()
    }

    fn focus_terminal(
        &mut self,
        id: &PanelId,
        node: &Option<NodeId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_node(node.clone());
        if self.terminal_focus.as_ref() != Some(id) {
            self.terminal_keys.observe(None);
            self.terminal_ime.observe(None);
        }
        let handle = window.window_handle();
        if !self
            .terminal_focus_observers
            .iter()
            .any(|(owner, _)| *owner == handle)
        {
            self.terminal_focus_observers.push((
                handle,
                [
                    // GPUI reports focus on reactivation once it confirms the
                    // handle still appears in the rendered focus path.
                    cx.on_focus(&self.focus, window, |view, window, _| {
                        view.report_terminal_focus(window.is_window_active());
                    }),
                    cx.on_blur(&self.focus, window, |view, _, _| {
                        view.terminal_keys.observe(None);
                        view.terminal_ime.observe(None);
                        view.report_terminal_focus(false);
                    }),
                    cx.observe_window_activation(window, |view, window, _| {
                        if !window.is_window_active() {
                            view.terminal_keys.observe(None);
                            view.terminal_ime.observe(None);
                            view.report_terminal_focus(false);
                        }
                    }),
                ],
            ));
        }
        self.terminal_focus = Some(id.clone());
        self.focus.focus(window, cx);
        self.report_terminal_focus(self.focus.is_focused(window) && window.is_window_active());
        cx.notify();
    }

    fn report_terminal_focus(&mut self, active: bool) {
        reconcile_terminal_focus_reports(
            &mut self.terminal_focus_reported,
            &self.terminals,
            self.terminal_focus.as_ref().filter(|_| active),
            &self.requests,
        );
    }

    fn terminal_ime_target(&self) -> Option<(&Frame, TerminalResource)> {
        if self.gesture_active() {
            return None;
        }
        let (frame, target) =
            terminal_key_view(self.terminals.get(self.terminal_focus.as_ref()?)?)?;
        (frame.cursor.viewport == 0 && !frame.metadata.blocked).then_some((frame, target))
    }

    fn retire_terminal_ime_if_replaced(&mut self) {
        if self.terminal_ime.scope().is_some_and(|scope| {
            self.terminal_ime_target()
                .is_none_or(|(_, target)| scope.as_ref() != &target)
        }) {
            self.terminal_ime.observe(None);
        }
    }

    pub(super) fn retire_terminal_ime(&mut self) {
        self.terminal_ime.observe(None);
    }

    fn send_terminal_mouse(&self, surface: &TerminalSurface, event: TerminalMouseEvent) -> bool {
        self.requests
            .try_send(Request::TerminalInput {
                panel: surface.panel.clone(),
                cursor: surface.frame.cursor.clone(),
                input: terminal_keys::TerminalInput::mouse(event),
            })
            .is_ok()
    }

    fn zoom(&mut self, factor: f64, window: &mut Window, cx: &mut Context<Self>) {
        self.set_zoom(self.zoom_basis() * factor, window, cx);
    }

    /// Eases the zoom to `zoom` around the scene centre, like legacy
    /// `animateZoomTo`.
    fn set_zoom(&mut self, zoom: f64, window: &mut Window, cx: &mut Context<Self>) {
        if self.gesture_active() || self.viewport(window).is_none() {
            return;
        }
        self.animate_zoom(zoom, window);
        cx.notify();
    }
}

fn terminal_key_view(pane: &TerminalPane) -> Option<(&Frame, TerminalResource)> {
    if pane.usage.is_some() || pane.conversation.is_some() || pane.prompt_queue.is_some() {
        return None;
    }
    terminal_input_view(pane)
}

fn terminal_input_view(pane: &TerminalPane) -> Option<(&Frame, TerminalResource)> {
    let frame = pane.frame.as_deref()?;
    let target = pane.resource()?;
    // A settled history viewport can still send keys to the same PTY.
    (pane.writable
        && !pane.failed
        && !pane.scrolling
        && frame.cursor.epoch == target.session.epoch
        && frame.cursor.terminal == target.terminal)
        .then_some((frame, target))
}

fn reconcile_terminal_focus_reports(
    reported: &mut Option<TerminalResource>,
    panes: &TerminalPanes,
    focused: Option<&PanelId>,
    requests: &mpsc::Sender<Request>,
) {
    let next = focused
        .and_then(|panel| terminal_key_view(panes.get(panel)?))
        .filter(|(frame, _)| frame.metadata.modes & modes::FOCUS_IN_OUT != 0);
    if reported.as_ref() == next.as_ref().map(|(_, target)| target) {
        return;
    }
    let send = |frame: &Frame, target: &TerminalResource, focused| {
        requests
            .try_send(Request::TerminalInput {
                panel: target.session.panel.clone(),
                cursor: frame.cursor.clone(),
                input: terminal_keys::TerminalInput::focus(focused),
            })
            .is_ok()
    };
    // A viewport change preserves focus. If focus moved during the
    // change, wait until there is a current cursor to report the blur.
    if let Some(previous) = reported.as_ref()
        && let Some(pane) = panes.get(&previous.session.panel)
        && pane.resource().as_ref() == Some(previous)
        && (pane.scrolling
            || terminal_input_view(pane).is_some_and(|(frame, target)| {
                frame.metadata.modes & modes::FOCUS_IN_OUT != 0 && !send(frame, &target, false)
            }))
    {
        return;
    }
    *reported = next.and_then(|(frame, target)| send(frame, &target, true).then_some(target));
}

impl WorkspaceCanvas {
    /// Per-frame bookkeeping shared by the dock and the canvas.
    fn render_prelude(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The canvas takes the keyboard when nothing else has it, so canvas
        // shortcuts work without a click first.
        if window.focused(cx).is_none() {
            self.focus.focus(window, cx);
        }
        self.apply_prompt_queue_receipt(window, cx);
        self.apply_pending_review_source();
        self.reveal_worktree_terminal(window);
        self.apply_terminal_open_focus(window, cx);
        self.apply_files_open_browse();
        self.focus_placement(window, cx);
        // A detached window holding the keyboard syncs it as it draws.
        let active_window = cx.active_window();
        let detached_active = active_window.is_some_and(|active| {
            self.dock_state
                .detached
                .values()
                .flatten()
                .any(|handle| gpui_kit::AnyWindowHandle::from(*handle) == active)
        });
        if !detached_active {
            self.sync_keyboard(window);
        }
        if !self.fitted {
            self.fit(window);
        }
        self.step_camera(window);
    }

    /// Reports terminal focus and routes IME to the terminal focused in
    /// `window`, the window that holds the keyboard.
    fn sync_keyboard(&mut self, window: &Window) {
        let active = self.focus.is_focused(window) && window.is_window_active();
        self.report_terminal_focus(active);
        let target = active
            .then(|| self.terminal_ime_target().map(|(_, target)| target))
            .flatten();
        self.terminal_ime.observe(target);
    }

    /// The canvas toolbar and scene, or the empty window's chooser without a
    /// canvas.
    fn render_canvas_area(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let active = self.focus.is_focused(window) && window.is_window_active();
        // The window dock's shown panels come first.
        let dock = std::mem::take(&mut self.dock_state.demand);
        let background = cx.theme().background;
        let border = cx.theme().border;
        let primary = cx.theme().primary;
        let node_background = cx.cate().app.node_active;
        let node_dim = cx.cate().app.node_dim;
        let document = Arc::clone(&self.document);
        let Some(canvas) = self
            .canvas
            .as_ref()
            .and_then(|id| document.canvases.get(id))
        else {
            // Only an empty main window draws no canvas.
            self.dock_state
                .node_motion
                .observe(None, None, &document, std::time::Instant::now());
            self.prepare_browser_surfaces(None, window, cx);
            self.publish_presence(BTreeSet::new(), None);
            self.publish_canvas_demand(Vec::new(), Vec::new(), None);
            return self.render_empty_window(cx);
        };
        let now = std::time::Instant::now();
        self.dock_state
            .node_motion
            .observe(self.canvas.as_ref(), Some(canvas), &document, now);
        if self.dock_state.node_motion.running() {
            window.request_animation_frame();
        }
        let mut scene = div()
            .id("workspace-canvas")
            .flex_1()
            .relative()
            .overflow_hidden()
            .bg(cx.cate().app.canvas)
            .child(self.measure_scene())
            .children(grid::render(
                self.origin,
                self.zoom,
                cx.cate().app.grid_line,
            ))
            .child(self.scene_wheel_capture(cx))
            .on_drop(Self::file_drop_listener(cx))
            .on_drop(cx.listener(Self::drop_relation_grip_on_canvas))
            // Legacy: a right or middle drag pans; a right click in place
            // opens the canvas menu on release.
            .on_mouse_down(MouseButton::Right, cx.listener(Self::button_pan_press))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::button_pan_press))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, event: &MouseDownEvent, window, cx| {
                    view.focus.focus(window, cx);
                    view.begin_background_drag(event, window, cx);
                }),
            )
            .on_click(cx.listener(|view, event: &ClickEvent, _, cx| {
                // GPUI can generate a click on the focused canvas from Enter or Space.
                if event.is_keyboard() || std::mem::take(&mut view.dock_state.suppress_click) {
                    return;
                }
                view.terminal_focus = None;
                view.terminal_keys.observe(None);
                view.terminal_ime.observe(None);
                let selection_changed = !view.selection.is_empty();
                view.selection.clear();
                let menu_closed = view.arrangement_open;
                view.arrangement_open = false;
                view.arrangement_error = None;
                // A terminal selection stays, as xterm's did, so Copy still
                // takes it once the user comes back to the node.
                if selection_changed || menu_closed {
                    cx.notify();
                }
            }));
        let mut demanded = dock.terminals;
        let mut demanded_review = dock.review;
        let mut demanded_browsers = dock.browsers;
        let mut preferred_browser = demanded_browsers.iter().next().cloned();
        let mut preferred_selected = preferred_browser.is_some();
        let canvas_panel = self.document.panels.iter().find_map(|(panel, record)| {
            (record.canvas.is_some() && record.canvas == self.canvas).then(|| panel.clone())
        });
        let mut viewed: BTreeSet<_> = canvas_panel.iter().cloned().collect();
        viewed.extend(dock.viewed);
        if let Some(viewport) = self.viewport(window) {
            let (width, height) = self.scene_dimensions(window);
            let previews: BTreeMap<_, _> = self
                .preview_node_rects()
                .into_iter()
                .map(|(id, rect)| (id.clone(), rect))
                .collect();
            let preview = |id: &NodeId| previews.get(id).copied();
            let (relation_paths, relation_labels) = relations::render(
                viewport.projected_relations(canvas, &self.document, preview, |stack| {
                    self.active_tabs.get(stack)
                }),
                width,
                height,
                self.editable_epoch().is_some(),
                cx,
            );
            scene = scene.children(relation_paths);
            let mut projected: Vec<_> = viewport
                .projected_node_rects(canvas, preview)
                .map(|(id, node, rect)| (id, (node, rect)))
                .collect();
            // This client's stacking order: front nodes draw last.
            self.dock_state.node_order.sort(&mut projected);
            let projected: Vec<_> = projected
                .into_iter()
                .map(|(id, (node, rect))| (id, node, rect))
                .collect();
            // Every visible Review panel is live; selected nodes come first.
            let mut visible: Vec<_> = projected
                .iter()
                .copied()
                .filter(|(_, _, rect)| scene_rect(viewport, *rect, width, height).is_some())
                .flat_map(|(id, node, _)| {
                    self.shown_panels_of_kind(&node.dock, PanelKind::Review)
                        .into_iter()
                        .map(move |review| (id, review))
                })
                .collect();
            visible.sort_by_key(|(id, _)| !self.selection.contains(*id));
            for (_, panel) in visible {
                if !demanded_review.contains(panel) {
                    demanded_review.push(panel.clone());
                }
            }
            for (id, node, _) in projected.iter().copied().filter(|(id, _, rect)| {
                self.node_scene_rect(id, viewport, *rect, width, height)
                    .is_some()
            }) {
                let selected = self.selection.contains(id);
                for panel in self.shown_panels_of_kind(&node.dock, PanelKind::Browser) {
                    if self.browser_target(panel).is_some() {
                        if preferred_browser.is_none() || (selected && !preferred_selected) {
                            preferred_browser = Some(panel.clone());
                            preferred_selected = selected;
                        }
                        demanded_browsers.insert(panel.clone());
                    }
                }
            }
            // Off-screen nodes near the viewport, selected ones and those
            // showing a Browser stay mounted (legacy visibleNodes.ts): their
            // terminals keep a screen and their Browsers keep the page.
            let kept: BTreeSet<_> = canvas
                .nodes
                .iter()
                .filter(|(id, node)| {
                    self.selection.contains(*id)
                        || !self
                            .shown_panels_of_kind(&node.dock, PanelKind::Browser)
                            .is_empty()
                })
                .map(|(id, _)| id)
                .collect();
            let lingering = self.dock_state.mount_linger.observe(
                self.canvas.as_ref(),
                viewport,
                viewport
                    .mounted_node_rects(canvas, preview, |id, _| kept.contains(id))
                    .map(|(id, _, _)| id),
                now,
            );
            self.schedule_mount_settle(now, window, cx);
            let offscreen: Vec<_> = viewport
                .mounted_node_rects(canvas, preview, |id, _| {
                    kept.contains(id) || lingering.contains(id)
                })
                .filter(|(id, _, rect)| {
                    self.node_scene_rect(id, viewport, *rect, width, height)
                        .is_none()
                })
                .map(|(_, node, _)| node)
                .collect();
            for node in &offscreen {
                for panel in self.shown_panels_of_kind(&node.dock, PanelKind::Browser) {
                    if self.browser_target(panel).is_some() {
                        demanded_browsers.insert(panel.clone());
                    }
                }
            }
            self.prepare_browser_surfaces(demanded_browsers.iter(), window, cx);
            scene = scene.children(projected.into_iter().filter_map(|(id, node, layout_rect)| {
                let rect = self.node_scene_rect(id, viewport, layout_rect, width, height)?;
                let emphasis =
                    node_dock::NodeEmphasis::of(self.selection.contains(id), self.selection.len());
                let mut titles = Vec::new();
                let rows = ((rect.height.min(height) / 25.0) as usize).max(1);
                panel_titles(&self.document, &node.dock, rows, &mut titles);
                let node_id = id.clone();
                let mut shown = Vec::new();
                self.active_panels(&node.dock, &mut shown);
                let mut terminals = BTreeSet::new();
                for panel in &shown {
                    if demanded.len() < cate_client::MAX_CLIENT_SCREENS
                        && self
                            .document
                            .panels
                            .get(*panel)
                            .is_some_and(|record| record.kind == PanelKind::Terminal)
                    {
                        demanded.push((*panel).clone());
                        terminals.insert((*panel).clone());
                    }
                }
                viewed.extend(titles.iter().map(|(panel, _)| (*panel).clone()));
                viewed.extend(shown.into_iter().cloned());
                let opacity = self.dock_state.node_motion.opacity(id, now);
                let bodies = node_dock::NodeBodies {
                    terminals: &terminals,
                    browsers: &demanded_browsers,
                    window,
                    clip: (
                        layout_rect.width - rect.width,
                        layout_rect.height - rect.height,
                    ),
                };
                Some(
                    div()
                        .id(format!("canvas-node-{}", id.as_str()))
                        .absolute()
                        .left(px(rect.x as f32))
                        .top(px(rect.y as f32))
                        .w(px(rect.width as f32))
                        .h(px(rect.height as f32))
                        .overflow_hidden()
                        .rounded(px(node_dock::NODE_RADIUS))
                        .border_1()
                        .border_color(border)
                        .shadow(emphasis.shadows(primary))
                        .bg(node_background)
                        .when(opacity < 1.0, |frame| frame.opacity(opacity))
                        // A right press inside a node is the panel's own.
                        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                        .on_drop({
                            let node = id.clone();
                            cx.listener(move |view, grip: &node_menu::RelationGrip, window, cx| {
                                view.drop_relation_grip(grip, &node, window, cx);
                            })
                        })
                        .on_click(cx.listener(move |view, event: &ClickEvent, window, cx| {
                            if event.modifiers().shift {
                                if !view.selection.remove(&node_id) {
                                    view.selection.insert(node_id.clone());
                                }
                            } else {
                                view.select_node(Some(node_id.clone()));
                            }
                            view.terminal_focus = None;
                            view.terminal_keys.observe(None);
                            view.terminal_ime.observe(None);
                            view.focus.focus(window, cx);
                            cx.stop_propagation();
                            cx.notify();
                        }))
                        .children(self.render_node_dock(id, node, rect, &bodies, cx))
                        .when(emphasis != node_dock::NodeEmphasis::Active, |frame| {
                            frame.child(node_dock::dim_overlay(
                                matches!(node.dock, Dock::Split { .. }),
                                node_dim,
                            ))
                        })
                        .children(self.node_resize_handles(id, rect, cx)),
                )
            }));
            // Closed nodes' frames, leaving.
            scene = scene.children(
                self.dock_state
                    .node_motion
                    .exits(now)
                    .into_iter()
                    .filter_map(|exit| {
                        let rect = scene_rect(viewport, exit.rect, width, height)?;
                        Some(
                            div()
                                .absolute()
                                .left(px(rect.x as f32))
                                .top(px(rect.y as f32))
                                .w(px(rect.width as f32))
                                .h(px(rect.height as f32))
                                .rounded(px(node_dock::NODE_RADIUS))
                                .border_1()
                                .border_color(border)
                                .bg(background)
                                .opacity(exit.opacity),
                        )
                    }),
            );
            scene = scene.children(relation_labels);
            // On-screen terminals come first when screens run out.
            for node in offscreen {
                for panel in self.shown_panels_of_kind(&node.dock, PanelKind::Terminal) {
                    if demanded.len() < cate_client::MAX_CLIENT_SCREENS && !demanded.contains(panel)
                    {
                        demanded.push(panel.clone());
                    }
                }
            }
        } else {
            self.prepare_browser_surfaces(demanded_browsers.iter(), window, cx);
        }
        scene = scene.children(self.render_tool_layer(window, cx));
        scene = scene.children(self.render_placement(window, cx));
        scene = scene.children(self.render_canvas_chrome(window, cx));
        scene = scene.children(self.render_relation_editor(cx));
        scene = scene.children(self.render_arrangement_menu(cx));
        scene = scene.children(self.render_relation_drop(cx));
        scene = scene.children(self.render_node_menu(cx));
        scene = scene.children(self.render_terminal_caption(cx));
        scene = scene.children(self.render_zoom_edit(cx));
        scene = scene.when(self.terminal_link_failed, |view| {
            view.child(
                div()
                    .absolute()
                    .bottom_2()
                    .right_2()
                    .p_2()
                    .bg(background)
                    .child(LINK_FAILURE),
            )
        });
        self.publish_canvas_demand(demanded, demanded_review, preferred_browser.as_ref());
        let focused = active
            .then(|| {
                self.terminal_focus
                    .as_ref()
                    .filter(|panel| viewed.contains(*panel))
                    .cloned()
                    .or(canvas_panel)
            })
            .flatten();
        self.publish_presence(viewed, focused);
        if canvas.nodes.is_empty() {
            scene = scene.child(div().p_4().child("This canvas is empty."));
        }
        div()
            .flex_1()
            .flex()
            .flex_col()
            .min_h_0()
            .child(scene)
            .into_any_element()
    }
}

fn panel_of_kind<'a>(document: &Document, dock: &'a Dock, kind: PanelKind) -> Option<&'a PanelId> {
    match dock {
        Dock::Stack { panels, .. } => panels.iter().find(|id| {
            document
                .panels
                .get(*id)
                .is_some_and(|panel| panel.kind == kind)
        }),
        Dock::Split { children, .. } => children
            .iter()
            .find_map(|child| panel_of_kind(document, child, kind)),
    }
}

fn canvas_bounds(canvas: &Canvas) -> Option<Rect> {
    let first = canvas.nodes.values().next()?.rect;
    let (left, top, right, bottom) = canvas.nodes.values().fold(
        (
            first.x,
            first.y,
            first.x + first.width,
            first.y + first.height,
        ),
        |(left, top, right, bottom), node| {
            let rect = node.rect;
            (
                left.min(rect.x),
                top.min(rect.y),
                right.max(rect.x + rect.width),
                bottom.max(rect.y + rect.height),
            )
        },
    );
    Some(Rect {
        x: left,
        y: top,
        width: right - left,
        height: bottom - top,
    })
}

fn scene_rect(viewport: CanvasViewport, rect: Rect, width: f64, height: f64) -> Option<Rect> {
    let from = viewport.canvas_to_screen(Point {
        x: rect.x,
        y: rect.y,
    })?;
    let to = viewport.canvas_to_screen(Point {
        x: rect.x + rect.width,
        y: rect.y + rect.height,
    })?;
    // Keep the original placement through ordinary scrolling. Bound offscreen
    // geometry before conversion to GPUI pixels, and let the scene clip paint.
    let x = from.x.max(-width);
    let y = from.y.max(-height);
    let rect = Rect {
        x,
        y,
        width: to.x.min(width * 2.0) - x,
        height: to.y.min(height * 2.0) - y,
    };
    rect.is_valid().then_some(rect)
}

fn panel_titles<'a>(
    document: &'a Document,
    dock: &'a Dock,
    limit: usize,
    out: &mut Vec<(&'a PanelId, &'a str)>,
) {
    match dock {
        Dock::Stack { panels, .. } => {
            out.extend(
                panels
                    .iter()
                    .filter_map(|id| {
                        document
                            .panels
                            .get(id)
                            .map(|panel| (id, panel.title.as_str()))
                    })
                    .take(limit.saturating_sub(out.len())),
            );
        }
        Dock::Split { children, .. } => {
            for child in children {
                if out.len() == limit {
                    break;
                }
                panel_titles(document, child, limit, out);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_ui::terminal_session::PromptQueuePane;
    use cate_client::encode_terminal_input;
    use cate_protocol::{
        terminal_rpc::{SessionId, SessionInfo, SessionState},
        terminal_screen::{Caret, Cursor, Metadata, Shape, modes},
    };
    use gpui_kit::{Keystroke, Modifiers};

    #[test]
    fn terminal_link_result_is_bound_to_the_initiating_terminal() {
        let mut pane = terminal_pane(0);
        let panel = pane.session.id.panel.clone();
        let original = pane.resource().unwrap();
        Arc::make_mut(pane.frame.as_mut().unwrap()).cursor.revision += 1;
        let panes = Arc::new(BTreeMap::from([(panel.clone(), pane)]));
        assert_eq!(
            terminal_navigation::current_target(&panes, &panel),
            Some(original.clone())
        );
        let mut panes = panes;
        let pane = Arc::make_mut(&mut panes).get_mut(&panel).unwrap();
        pane.session.id.generation += 1;
        assert_ne!(
            terminal_navigation::current_target(&panes, &panel),
            Some(original)
        );
        let pane = Arc::make_mut(&mut panes).get_mut(&panel).unwrap();
        Arc::make_mut(pane.frame.as_mut().unwrap()).metadata.blocked = true;
        assert_eq!(terminal_navigation::current_target(&panes, &panel), None);
    }

    fn terminal_pane(viewport: u16) -> TerminalPane {
        let epoch = EpochId::new("keyboard-fixture").unwrap();
        TerminalPane {
            launch_failed: false,
            pending: false,
            continuation_attachment: None,
            foreground: None,
            clipboard: None,
            exit: None,
            ports: Vec::new(),
            session: SessionInfo {
                id: SessionId {
                    epoch: epoch.clone(),
                    panel: PanelId::new("keyboard-terminal").unwrap(),
                    generation: 1,
                },
                state: SessionState::Running,
                terminal: Some(7),
                launch_operation: 0,
                stop_operation: 0,
                continue_operation: 0,
                can_continue: false,
                can_resume_agent: false,
            },
            frame: Some(Arc::new(Frame {
                cursor: Cursor {
                    epoch,
                    terminal: 7,
                    revision: 1,
                    viewport,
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
                        shape: Shape::Hidden,
                        blinking: false,
                    },
                    modes: modes::REPORT_EVENT_TYPES | modes::REPORT_ALL_KEYS_AS_ESC,
                    palette: vec![[0; 3]; 269],
                    links: vec![],
                    title: String::new(),
                    history_lines: viewport,
                    blocked: false,
                    clipboard_requests_denied: 0,
                },
                cells: vec![Default::default()],
            })),
            writable: true,
            failed: false,
            scrolling: false,
            find: None,
            conversation: None,
            usage: None,
            prompt_queue: None,
        }
    }

    #[test]
    fn shell_continuation_uses_only_the_displayed_settled_exit_and_attachment() {
        use super::super::terminal_session::ContinuationAttachment;

        let mut pane = terminal_pane(0);
        let mut connection = cate_client::DocumentConnection::new(
            cate_model::ClientId::new("continue-fixture").unwrap(),
        );
        let first = connection.attach().unwrap();
        pane.continuation_attachment = Some(Arc::new(ContinuationAttachment(first)));
        assert!(pane.continue_shell_request().is_none());
        pane.session.state = SessionState::Exited;
        pane.session.can_continue = true;
        pane.session.continue_operation = 4;
        let displayed = pane.continue_shell_request().unwrap();
        assert_eq!(displayed.attachment.0, first);
        assert_eq!(displayed.request.operation, 5);
        assert_eq!(
            displayed.request.source,
            pane.frame.as_ref().unwrap().cursor
        );

        pane.scrolling = true;
        assert!(pane.continue_shell_request().is_none());
        pane.scrolling = false;
        Arc::make_mut(pane.frame.as_mut().unwrap()).cursor.viewport = 1;
        assert!(pane.continue_shell_request().is_none());
        Arc::make_mut(pane.frame.as_mut().unwrap()).cursor.viewport = 0;
        Arc::make_mut(pane.frame.as_mut().unwrap()).metadata.blocked = true;
        assert!(pane.continue_shell_request().is_none());
        Arc::make_mut(pane.frame.as_mut().unwrap()).metadata.blocked = false;
        pane.continuation_attachment = None;
        assert!(pane.continue_shell_request().is_none());
        pane.continuation_attachment = Some(Arc::new(ContinuationAttachment(first)));
        assert!(pane.continue_shell_request().unwrap() != displayed);

        connection.connection_lost(first);
        pane.continuation_attachment = Some(Arc::new(ContinuationAttachment(
            connection.attach().unwrap(),
        )));
        let attached = pane.continue_shell_request().unwrap();
        assert_eq!(attached.request, displayed.request);
        assert!(attached != displayed);
        Arc::make_mut(pane.frame.as_mut().unwrap()).cursor.revision += 1;
        assert!(pane.continue_shell_request().unwrap() != attached);
        pane.session.terminal = Some(8);
        assert!(pane.continue_shell_request().is_none());
    }

    #[test]
    fn terminal_keyboard_view_rejects_a_replacement_frame_or_open_prompt_queue() {
        let mut pane = terminal_pane(0);
        assert!(terminal_key_view(&pane).is_some());
        pane.scrolling = true;
        assert!(terminal_key_view(&pane).is_none());
        pane.scrolling = false;
        pane.prompt_queue = Some(Arc::new(PromptQueuePane {
            target: pane.resource().unwrap(),
            queue: None,
            changing: false,
            error: None,
            accepted: None,
        }));
        assert!(terminal_key_view(&pane).is_none());
        pane.prompt_queue = None;
        pane.session.terminal = Some(8);
        assert!(terminal_key_view(&pane).is_none());
    }

    fn focus_report_pane(panel: &str, viewport: u16) -> TerminalPane {
        let mut pane = terminal_pane(viewport);
        pane.session.id.panel = PanelId::new(panel).unwrap();
        Arc::make_mut(pane.frame.as_mut().unwrap()).metadata.modes |= modes::FOCUS_IN_OUT;
        pane
    }

    fn expect_focus_report(
        pending: &mut mpsc::Receiver<Request>,
        pane: &TerminalPane,
        bytes: &[u8],
    ) {
        let Request::TerminalInput {
            panel,
            cursor,
            input,
        } = pending.try_recv().unwrap()
        else {
            panic!("expected terminal focus report");
        };
        let frame = pane.frame.as_ref().unwrap();
        assert_eq!(panel, pane.session.id.panel);
        assert_eq!(cursor, frame.cursor);
        assert_eq!(
            encode_terminal_input(frame.metadata.modes, input.as_event()).unwrap(),
            bytes
        );
    }

    #[test]
    fn focus_reports_follow_the_writable_terminal_and_use_its_current_cursor() {
        let first_pane = focus_report_pane("first-terminal", 2);
        let mut second_pane = focus_report_pane("second-terminal", 0);
        second_pane.session.terminal = Some(8);
        Arc::make_mut(second_pane.frame.as_mut().unwrap())
            .cursor
            .terminal = 8;
        let first = first_pane.session.id.panel.clone();
        let second = second_pane.session.id.panel.clone();
        let mut panes = Arc::new(BTreeMap::from([
            (first.clone(), first_pane),
            (second.clone(), second_pane),
        ]));
        let (requests, mut pending) = mpsc::channel(4);
        let mut reported = None;

        reconcile_terminal_focus_reports(&mut reported, &panes, Some(&first), &requests);
        expect_focus_report(&mut pending, &panes[&first], b"\x1b[I");
        reconcile_terminal_focus_reports(&mut reported, &panes, Some(&first), &requests);
        assert!(pending.try_recv().is_err());

        let pane = Arc::make_mut(&mut panes).get_mut(&first).unwrap();
        Arc::make_mut(pane.frame.as_mut().unwrap()).cursor.revision += 1;
        reconcile_terminal_focus_reports(&mut reported, &panes, Some(&second), &requests);
        expect_focus_report(&mut pending, &panes[&first], b"\x1b[O");
        expect_focus_report(&mut pending, &panes[&second], b"\x1b[I");

        reconcile_terminal_focus_reports(&mut reported, &panes, None, &requests);
        expect_focus_report(&mut pending, &panes[&second], b"\x1b[O");
        reconcile_terminal_focus_reports(&mut reported, &panes, None, &requests);
        assert!(pending.try_recv().is_err());
    }

    #[test]
    fn focus_reports_retire_replaced_sessions_and_wait_for_a_negotiated_mode() {
        let pane = focus_report_pane("terminal", 0);
        let panel = pane.session.id.panel.clone();
        let mut panes = Arc::new(BTreeMap::from([(panel.clone(), pane)]));
        let (requests, mut pending) = mpsc::channel(2);
        let mut reported = None;
        reconcile_terminal_focus_reports(&mut reported, &panes, Some(&panel), &requests);
        expect_focus_report(&mut pending, &panes[&panel], b"\x1b[I");

        let pane = Arc::make_mut(&mut panes).get_mut(&panel).unwrap();
        pane.session.id.generation += 1;
        pane.session.terminal = Some(8);
        let frame = Arc::make_mut(pane.frame.as_mut().unwrap());
        frame.cursor.terminal = 8;
        frame.metadata.modes &= !modes::FOCUS_IN_OUT;
        reconcile_terminal_focus_reports(&mut reported, &panes, Some(&panel), &requests);
        assert!(reported.is_none());
        assert!(pending.try_recv().is_err());

        let pane = Arc::make_mut(&mut panes).get_mut(&panel).unwrap();
        Arc::make_mut(pane.frame.as_mut().unwrap()).metadata.modes |= modes::FOCUS_IN_OUT;
        reconcile_terminal_focus_reports(&mut reported, &panes, Some(&panel), &requests);
        expect_focus_report(&mut pending, &panes[&panel], b"\x1b[I");
        assert!(pending.try_recv().is_err());
    }

    #[test]
    fn focus_reports_preserve_focus_while_a_viewport_changes() {
        let pane = focus_report_pane("terminal", 0);
        let panel = pane.session.id.panel.clone();
        let mut panes = Arc::new(BTreeMap::from([(panel.clone(), pane)]));
        let (requests, mut pending) = mpsc::channel(2);
        let mut reported = None;
        reconcile_terminal_focus_reports(&mut reported, &panes, Some(&panel), &requests);
        expect_focus_report(&mut pending, &panes[&panel], b"\x1b[I");

        let pane = Arc::make_mut(&mut panes).get_mut(&panel).unwrap();
        pane.scrolling = true;
        pane.writable = false;
        reconcile_terminal_focus_reports(&mut reported, &panes, Some(&panel), &requests);
        assert_eq!(reported, panes[&panel].resource());
        reconcile_terminal_focus_reports(&mut reported, &panes, None, &requests);
        assert!(pending.try_recv().is_err());

        let pane = Arc::make_mut(&mut panes).get_mut(&panel).unwrap();
        pane.scrolling = false;
        pane.writable = true;
        Arc::make_mut(pane.frame.as_mut().unwrap()).cursor.revision += 1;
        reconcile_terminal_focus_reports(&mut reported, &panes, None, &requests);
        expect_focus_report(&mut pending, &panes[&panel], b"\x1b[O");
        assert!(reported.is_none());
    }

    #[test]
    fn settled_terminal_history_accepts_the_matching_kitty_press_and_release() {
        let pane = terminal_pane(2);
        let (frame, target) = terminal_key_view(&pane).unwrap();
        let flags = frame.metadata.modes;
        let mut keys = terminal_keys::PressedKeys::default();
        keys.observe(Some((target, flags)));
        let down = KeyDownEvent {
            keystroke: Keystroke {
                key: "c".into(),
                key_char: None,
                modifiers: Modifiers {
                    control: true,
                    ..Modifiers::default()
                },
            },
            is_held: false,
            prefer_character_input: false,
        };
        let press = terminal_keys::key_down(true, &down, flags).unwrap();
        keys.press(&down, press.release_candidate());
        let release = keys
            .release(&KeyUpEvent {
                keystroke: down.keystroke,
            })
            .unwrap();
        assert_eq!(
            encode_terminal_input(flags, press.as_event()).unwrap(),
            b"\x1b[99;5:1u"
        );
        assert_eq!(
            encode_terminal_input(flags, release.as_event()).unwrap(),
            b"\x1b[99;5:3u"
        );
    }

    #[test]
    fn partially_visible_node_keeps_its_title_origin_while_panning() {
        let viewport = CanvasViewport::new(Point { x: 0.0, y: 0.0 }, 1.0, 200.0, 150.0).unwrap();
        let rect = Rect {
            x: -20.0,
            y: -15.0,
            width: 90.0,
            height: 65.0,
        };
        assert_eq!(scene_rect(viewport, rect, 200.0, 150.0), Some(rect));
        let panned = viewport.pan_by(Point { x: 10.0, y: -5.0 }).unwrap();
        assert_eq!(
            scene_rect(panned, rect, 200.0, 150.0),
            Some(Rect {
                x: -10.0,
                y: -20.0,
                ..rect
            })
        );
    }
}
#[cfg(feature = "e2e")]
terminal_ime_probe_module!(canvas);
