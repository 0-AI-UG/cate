use super::{
    design::ActiveCateTheme,
    layout_session::LayoutControls,
    presence_chrome,
    review_session::ReviewScreens,
    terminal, terminal_keys,
    terminal_pointer::{Grid, Pointer},
    terminal_session::{TerminalPane, TerminalPanes},
    worker::{CanvasDemand, CanvasFileOpen, PresenceInput, Request},
    workspace_usage,
};
use cate_client::TerminalMouseEvent;
use cate_desktop::CanvasViewport;
use cate_model::{
    Canvas, CanvasId, Dock, Document, EpochId, FilePath, NodeId, PanelId, PanelKind, Point, Rect,
};
use cate_protocol::{
    external_api::TerminalResource,
    terminal_screen::{Frame, Size, modes},
};
use gpui_kit::{
    AccessibleAction, Animation, AnimationExt, AnyElement, AnyView, App, ClickEvent, Context,
    Entity, FocusHandle, IntoElement, KeyDownEvent, KeyUpEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, RenderImage, Role, SharedString, StyleRefinement, Subscription,
    Task, Window,
    component::{
        ActiveTheme, Sizable,
        button::{Button, ButtonVariants},
    },
    div, point,
    prelude::*,
    px, scaled,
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
mod arrangement;
mod browser_panel;
mod camera;
mod canvas_close;
mod closing;
pub(super) use browser_panel::{
    KEYBOARD_CONTEXT, bind_browser_keys, key_code, next_browser_generation, page_key,
};
mod detached;
pub(super) use closing::Losses;
pub(super) use detached::{Covered, DetachedWindow};
mod dropped_files;
mod editor_close;
mod editor_panel;
mod flyouts;
pub(super) mod grid;
mod items;
mod keep_awake;
mod layout_history;
mod menu_commands;
mod node_dock;
mod node_drag;
mod node_menu;
mod node_motion;
mod panel_creation;
mod panel_drag;
pub(super) mod peek;
mod placement_picker;
mod relation_drag;
mod relation_port;
mod relations;
mod reveal;
mod review_panel;
mod review_terminal;
pub(super) mod screenshots;
mod shortcuts;
mod skill_drag;
mod skills_catalog;
mod skills_menu;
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
pub(super) use {
    agent_status::{agent_title, panel_agent},
    worktree_tint::{folder_root, mix, tint_key},
};
mod terminal_drop;
mod terminal_find;
mod terminal_held;
mod terminal_ime;
mod terminal_links;
mod terminal_navigation;
mod terminal_open_focus;
mod terminal_panel_fit;
mod terminal_scrollback;
mod terminal_selection;
mod toolbar;
mod tools;
mod wheel;
mod window_dock;
mod worktree_lens;
mod worktree_menu;
mod worktree_tab_switch;
mod worktree_tint;
mod zoom;
pub(super) use menu_commands::CanvasCommand;
pub(super) use tab_menu::{PANEL_ACTION_COUNT, PanelAction, RunRename};
use terminal_find::TerminalFindInput;
pub(super) use terminal_ime::CompositionReset;
pub(super) use terminal_links::LinkResolver;
use terminal_links::{LinkHover, LinkPress};
use terminal_navigation::PendingLink;
use terminal_selection::Selection;
pub(super) use worktree_tint::checkout_choices;

const MIN_ZOOM: f64 = 0.3;
const MAX_ZOOM: f64 = 3.0;
/// What a zoom key, menu item or button adds or takes.
const ZOOM_STEP: f64 = 0.1;

struct TerminalSurface {
    panel: PanelId,
    frame: Arc<Frame>,
    grid: Rc<Cell<Option<Grid>>>,
    fit: Rc<Cell<Option<Size>>>,
}

pub(super) struct WorkspaceCanvas {
    folder: cate_desktop::DesktopWorkspace,
    document: Arc<Document>,
    windows: Arc<cate_client::WindowDocks>,
    layout: Option<LayoutControls>,
    layout_send_failed: bool,
    terminal_caption: Option<terminal_caption::TerminalCaptionEdit>,
    node_drag: Option<node_drag::NodeDrag>,
    panel_drag: Option<panel_drag::PanelDrag>,
    split_drag: Option<node_dock::SplitDrag>,
    /// The tab each stack shows; client state, never in the document.
    active_tabs: BTreeMap<cate_model::DockId, PanelId>,
    dock_state: window_dock::DockState,
    /// Room the top-left tab bar leaves for the window controls and the
    /// button that brings the sidebar back.
    leading_inset: f32,
    snap_to_grid: bool,
    grid_style: cate_desktop::CanvasGridStyle,
    opacity: cate_desktop::CanvasOpacity,
    wallpaper: Option<Arc<RenderImage>>,
    /// Settings › Canvas: new panels wait for a picked spot.
    /// How many spots something new can be put at (Settings › Canvas).
    placement_spots: usize,
    /// The terminal whose connected context is previewed.
    /// Agents that just took context along, until the footer stops saying so.
    context_sent: BTreeMap<PanelId, gpui_kit::Task<()>>,
    /// The terminal whose agent changes Review never opened.
    agent_changes_failed: Option<PanelId>,
    agents: Arc<super::agent_spawn::AgentSpawnScreen>,
    agent_activity: Option<Arc<cate_desktop::AgentNotificationSnapshot>>,
    terminals: TerminalPanes,
    /// The view each shown terminal's screen is painted in.
    terminal_screens: RefCell<BTreeMap<PanelId, Entity<terminal::ScreenView>>>,
    review: Arc<ReviewScreens>,
    review_displays: super::review_session::ReviewDisplays,
    /// Review panels' open search fields (client-only, like legacy).
    review_search: BTreeMap<PanelId, review_panel::ReviewSearch>,
    review_trees: RefCell<BTreeMap<PanelId, review_panel::ReviewTree>>,
    /// Each live Files panel's view, and whether it shows its tree.
    files_views: BTreeMap<PanelId, (AnyView, bool)>,
    files_sidebars: BTreeMap<PanelId, Entity<super::files::FilesPane>>,
    closes: closing::Closes,
    browser_traversal: Arc<super::browser_traversal::TraversalControls>,
    browser_favicons: Entity<super::browser_favicons::BrowserFavicons>,
    browser_selection: BTreeMap<PanelId, u64>,
    /// The workspace's search engine for words typed in an address field.
    pub(in crate::native_ui) search_engine: String,
    browser_open_focus: BTreeMap<PanelId, (cate_model::EpochId, u64)>,
    browser_targets: BTreeMap<PanelId, browser_panel::BrowserTarget>,
    browser_chrome: browser_panel::BrowserChrome,
    browser_surface: browser_panel::BrowserSurfaces,
    requests: mpsc::Sender<Request>,
    canvas_demand: watch::Sender<CanvasDemand>,
    presence: watch::Sender<Option<PresenceInput>>,
    presence_attachment: Option<u64>,
    terminal_focus: Option<PanelId>,
    /// The workspace cannot be used now; what its detached windows say.
    covered: Option<detached::Covered>,
    terminal_keys: terminal_keys::PressedKeys,
    terminal_ime: terminal_ime::TerminalIme,
    terminal_focus_reported: Option<TerminalResource>,
    /// Focus and activation observers of each window a terminal was focused in.
    terminal_focus_observers: Vec<(gpui_kit::AnyWindowHandle, [Subscription; 3])>,
    /// A terminal the user just opened, focused once the layout shows it.
    terminal_open_focus: Option<PanelId>,
    /// A file the worker asked to open in a Files panel, until it opens.
    file_open: Option<CanvasFileOpen>,
    file_open_seen: Option<u64>,
    runtime_editor_reveal_seen: Option<(EpochId, u64)>,
    runtime_editor_reveal_pending: Option<(PanelId, FilePath)>,
    /// Sidebar choices, including commands given while a panel loads.
    files_sidebar_choices: BTreeMap<PanelId, Option<super::files::FilesView>>,
    /// Editors showing only their sidebar, with the file they held then:
    /// another file brings the text back.
    files_tree_only: BTreeMap<PanelId, Option<cate_model::FilePath>>,
    /// Sidebars whose width was dragged.
    files_sidebar_widths: BTreeMap<PanelId, f32>,
    terminal_find: Option<TerminalFindInput>,
    terminal_pointers: BTreeMap<PanelId, Pointer>,
    terminal_selection: Option<Selection>,
    terminal_copy_task: Option<Task<()>>,
    terminal_link_resolver: LinkResolver,
    terminal_link_press: Option<LinkPress>,
    terminal_link_hover: Option<LinkHover>,
    terminal_link: Option<PendingLink>,
    /// The last drawn surface of each terminal, for its tab menu's fit.
    terminal_surfaces: RefCell<BTreeMap<PanelId, Rc<TerminalSurface>>>,
    /// The covers of terminals other screens hold.
    terminal_covers: RefCell<BTreeMap<PanelId, terminal_held::Cover>>,
    /// The grid each shown terminal was fitted to.
    terminal_fits: RefCell<BTreeMap<PanelId, terminal_panel_fit::PanelFit>>,
    canvas: Option<CanvasId>,
    selection: BTreeSet<NodeId>,
    focus: FocusHandle,
    origin: Point,
    zoom: f64,
    fitted: bool,
}

#[derive(Debug, PartialEq)]
pub(super) struct CanvasDocument {
    pub document: Arc<Document>,
    /// How this client arranges the document's windows.
    pub windows: Arc<cate_client::WindowDocks>,
    pub layout: Option<LayoutControls>,
    pub file_attachment: Option<cate_client::FileAttachment>,
    pub open_file: Option<CanvasFileOpen>,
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
    pub(super) fn set_leading_inset(&mut self, inset: f32, cx: &mut Context<Self>) {
        if self.leading_inset != inset {
            self.leading_inset = inset;
            cx.notify();
        }
    }

    /// Where the toolbar or the empty window's chooser painted last.
    /// Whether the main window shows a canvas.
    pub(super) fn canvas_on_screen(&self) -> bool {
        self.dock_state.canvas_visible
    }

    pub(super) fn tour_toolbar(&self) -> super::onboarding::Anchor {
        self.dock_state.tour_toolbar.clone()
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
            windows: Arc::clone(&document.windows),
            layout: document.layout.clone(),
            layout_send_failed: false,
            terminal_caption: None,
            node_drag: None,
            panel_drag: None,
            split_drag: None,
            active_tabs: BTreeMap::new(),
            dock_state: window_dock::DockState::default(),
            leading_inset: 0.0,
            snap_to_grid: false,
            grid_style: Default::default(),
            opacity: Default::default(),
            wallpaper: None,
            placement_spots: cate_model::canvas::MAX_PLACEMENTS,
            context_sent: BTreeMap::new(),
            agent_changes_failed: None,
            agents: Arc::default(),
            agent_activity: None,
            terminals,
            terminal_screens: RefCell::default(),
            review,
            review_displays: Default::default(),
            review_search: BTreeMap::new(),
            review_trees: RefCell::default(),
            files_views: BTreeMap::new(),
            files_sidebars: BTreeMap::new(),
            closes: closing::Closes::default(),
            browser_traversal: Arc::clone(&document.browser_traversal),
            browser_favicons: cx.new(super::browser_favicons::BrowserFavicons::new),
            browser_selection: BTreeMap::new(),
            search_engine: String::new(),
            browser_open_focus: BTreeMap::new(),
            browser_targets: BTreeMap::new(),
            browser_chrome: Default::default(),
            browser_surface: browser_panel::BrowserSurfaces::default(),
            requests: ports.requests,
            canvas_demand: ports.demand,
            presence: ports.presence,
            presence_attachment: None,
            terminal_focus: None,
            covered: None,
            terminal_keys: terminal_keys::PressedKeys::default(),
            terminal_ime: terminal_ime::TerminalIme::new(ports.terminal_ime_reset),
            terminal_focus_reported: None,
            terminal_focus_observers: Vec::new(),
            terminal_open_focus: None,
            file_open: document.open_file.clone(),
            file_open_seen: document.open_file.as_ref().map(|open| open.request),
            runtime_editor_reveal_seen: None,
            runtime_editor_reveal_pending: None,
            files_sidebar_choices: BTreeMap::new(),
            files_tree_only: BTreeMap::new(),
            files_sidebar_widths: BTreeMap::new(),
            terminal_find: None,
            terminal_pointers: BTreeMap::new(),
            terminal_selection: None,
            terminal_copy_task: None,
            terminal_link_resolver: ports.terminal_links,
            terminal_link_press: None,
            terminal_link_hover: None,
            terminal_link: None,
            terminal_surfaces: RefCell::default(),
            terminal_covers: Default::default(),
            terminal_fits: RefCell::default(),
            canvas: None,
            selection: BTreeSet::new(),
            focus: cx.focus_handle().tab_stop(true),
            origin: Point { x: 0.0, y: 0.0 },
            zoom: 1.0,
            fitted: false,
        };
        view.reconcile_selection();
        view.reconcile_browser_selection();
        // Whatever the canvas says has changed may show in any screen.
        cx.observe_self(|view, cx| {
            for screen in view.terminal_screens.get_mut().values() {
                screen.update(cx, |_, cx| cx.notify());
            }
        })
        .detach();
        view
    }

    /// The dock of a closed node, drawn from what it showed.
    fn render_leaving(
        &mut self,
        exit: &node_motion::Exit,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(held) = &exit.held else {
            return Vec::new();
        };
        let document = std::mem::replace(&mut self.document, Arc::clone(&held.document));
        let terminals = std::mem::replace(&mut self.terminals, Arc::clone(&held.terminals));
        let review = std::mem::replace(&mut self.review, Arc::clone(&held.review));
        // A panel that moved on is drawn where it went as well.
        let screens = std::mem::take(&mut self.terminal_screens);
        let views = std::mem::replace(&mut self.files_views, held.files_views.clone());
        let sidebars = std::mem::replace(&mut self.files_sidebars, held.files_sidebars.clone());
        let mut shown = Vec::new();
        self.active_panels(&exit.node.dock, &mut shown);
        let terminal = |panel: &&PanelId| {
            let record = self.document.panels.get(*panel);
            record.is_some_and(|record| record.kind == PanelKind::Terminal)
        };
        let shown_terminals: BTreeSet<PanelId> =
            shown.into_iter().filter(terminal).cloned().collect();
        let browsers = BTreeSet::new();
        let bodies = node_dock::NodeBodies {
            terminals: &shown_terminals,
            browsers: &browsers,
            window,
        };
        let drawn = self.render_node_dock(&exit.id, &exit.node, exit.node.rect, &bodies, false, cx);
        self.document = document;
        self.terminals = terminals;
        self.terminal_screens = screens;
        self.review = review;
        self.files_views = views;
        self.files_sidebars = sidebars;
        drawn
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
        let document_changed = !Arc::ptr_eq(&self.document, &document.document);
        let windows_changed = !Arc::ptr_eq(&self.windows, &document.windows);
        if let Some(open) = &document.open_file
            && self.file_open_seen != Some(open.request)
        {
            self.file_open_seen = Some(open.request);
            self.file_open = Some(open.clone());
            cx.notify();
        }
        if !document_changed
            && !windows_changed
            && self.layout == document.layout
            && Arc::ptr_eq(&self.terminals, &terminals)
            && Arc::ptr_eq(&self.review, &review)
            && !browser_focus_changed
            && Arc::ptr_eq(&self.browser_traversal, &document.browser_traversal)
        {
            return;
        }
        let frames = (!document_changed
            && !windows_changed
            && self.layout == document.layout
            && Arc::ptr_eq(&self.review, &review)
            && !browser_focus_changed
            && Arc::ptr_eq(&self.browser_traversal, &document.browser_traversal))
        .then(|| changed_frames(&self.terminals, &terminals))
        .flatten();
        // Keep the local draft during a temporary disconnect. A new epoch
        // cannot submit it and a new canvas retires it.
        if self.layout != document.layout {
            self.layout_send_failed = false;
            self.layout.clone_from(&document.layout);
        }
        self.windows = Arc::clone(&document.windows);
        if document_changed {
            let closed = self.document.panels.keys();
            if closed
                .into_iter()
                .any(|panel| !document.document.panels.contains_key(panel))
            {
                // Closing nodes keep their content while they fade.
                let (shown, terminals, review) = (&self.document, &self.terminals, &self.review);
                let (views, sidebars) = (&self.files_views, &self.files_sidebars);
                self.dock_state.node_motion.hold(|| node_motion::Held {
                    document: Arc::clone(shown),
                    terminals: Arc::clone(terminals),
                    review: Arc::clone(review),
                    files_views: views.clone(),
                    files_sidebars: sidebars.clone(),
                });
            }
            self.document = Arc::clone(&document.document);
            self.browser_open_focus
                .retain(|panel, _| self.document.panels.contains_key(panel));
        }
        if document_changed || browser_focus_changed {
            self.reconcile_browser_selection();
            self.draw_browsers_in_hidden_windows(cx);
        }
        self.browser_traversal = Arc::clone(&document.browser_traversal);
        self.reconcile_browser_address();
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
        self.copy_terminal_clipboards(&terminals, cx);
        self.terminals = terminals;
        self.retain_covers();
        // A terminal shown again takes its panel's grid again.
        let shown = &self.terminals;
        self.terminal_fits
            .get_mut()
            .retain(|panel, _| shown.get(panel).is_some_and(|pane| pane.frame.is_some()));
        self.reconcile_terminal_caption();
        self.retire_terminal_link_if_replaced();
        if self.terminal_selection.as_ref().is_some_and(|selection| {
            self.terminals
                .get(selection.panel())
                .filter(|pane| !pane.failed)
                .and_then(|pane| pane.frame.as_ref())
                .is_none_or(|frame| !selection.matches(selection.panel(), frame))
        }) {
            self.clear_terminal_selection();
        }
        if self.terminal_find.as_ref().is_some_and(|find| {
            self.terminals
                .get(&find.session.panel)
                .is_none_or(|pane| pane.session.id != find.session)
        }) {
            self.terminal_find = None;
        }
        if self.terminal_focus.as_ref().is_some_and(|panel| {
            self.terminals
                .get(panel)
                .is_none_or(|pane| pane.frame.is_none())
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
        let screens = self.terminal_screens.get_mut();
        screens.retain(|panel, _| self.terminals.contains_key(panel));
        match frames {
            // Only these screens are painted again. The window this canvas
            // is part of draws the rest of itself anyway.
            Some(frames) => {
                for screen in frames.iter().filter_map(|panel| screens.get(panel)) {
                    screen.update(cx, |_, cx| cx.notify());
                }
            }
            None => cx.notify(),
        }
    }

    fn reconcile_selection(&mut self) {
        let next = self
            .canvas
            .as_ref()
            .filter(|id| self.document.canvases.contains_key(*id))
            .cloned()
            .or_else(|| primary_canvas(&self.document));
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
            self.dock_state
                .pressed_panes
                .retain(|node, _| canvas.nodes.contains_key(node));
        } else {
            self.selection.clear();
        }
        self.reconcile_items();
    }

    fn select_canvas(&mut self, canvas: Option<CanvasId>) {
        if self.canvas != canvas {
            // Each canvas keeps this client's camera.
            if let Some(previous) = self.canvas.take().filter(|_| self.fitted) {
                self.dock_state.cameras.insert(previous, self.here());
            }
            self.stop_camera();
            let camera = canvas
                .as_ref()
                .and_then(|canvas| self.dock_state.cameras.get(canvas).copied());
            self.canvas = canvas;
            self.terminal_link_press = None;
            self.terminal_link_hover = None;
            self.terminal_link = None;
            self.browser_chrome.addresses = Default::default();
            self.terminal_caption = None;
            self.node_drag = None;
            self.dock_state.items = Default::default();
            self.selection.clear();
            self.terminal_focus = None;
            self.terminal_keys.observe(None);
            self.terminal_ime.observe(None);
            self.clear_terminal_selection();
            match camera {
                Some(place) => self.return_at_once(place),
                // A canvas this client has not viewed starts from the
                // initial camera, not the previous canvas's.
                None => {
                    self.set_camera(Point { x: 0.0, y: 0.0 }, 1.0);
                    self.fitted = false;
                }
            }
        }
    }

    /// Selects `node` alone and brings it to the front, like legacy focus.
    fn select_node(&mut self, node: Option<NodeId>) {
        self.dock_state.revealed = None;
        self.dock_state.only_selected = false;
        self.clear_canvas_selection();
        if let Some(node) = &node {
            self.dock_state.node_order.raise(node);
        }
        self.selection.extend(node);
    }

    /// Selects the node of a panel the user pressed. A split node keeps that
    /// panel as the one they work in (legacy `recordPressedLeaf`).
    fn select_pane(&mut self, node: Option<NodeId>, panel: &PanelId) {
        if let Some(node) = &node {
            self.dock_state
                .pressed_panes
                .insert(node.clone(), panel.clone());
        }
        self.select_node(node);
    }

    /// Selects `node` as the one the user works in now.
    fn go_to_node(&mut self, node: &NodeId) {
        if let Some(panel) = self.preferred_panel_of(node) {
            self.go_to_pane(node, &panel);
        } else {
            self.select_node(Some(node.clone()));
        }
    }

    fn go_to_pane(&mut self, node: &NodeId, panel: &PanelId) {
        let before = self.active_panel();
        self.select_pane(Some(node.clone()), panel);
        self.return_to_browser(panel, before.as_ref());
    }

    /// A click on a node, in the content of `panel` when it names one.
    fn click_node(
        &mut self,
        node: &NodeId,
        panel: Option<&PanelId>,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.modifiers().shift {
            if !self.selection.remove(node) {
                self.selection.insert(node.clone());
            }
            self.dock_state.only_selected = true;
        } else if let Some(panel) = panel {
            self.go_to_pane(node, panel);
        } else {
            self.go_to_node(node);
        }
        self.terminal_focus = None;
        self.terminal_keys.observe(None);
        self.terminal_ime.observe(None);
        self.focus.focus(window, cx);
        cx.stop_propagation();
        cx.notify();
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

    pub(super) fn update_grid_style(
        &mut self,
        style: cate_desktop::CanvasGridStyle,
        cx: &mut Context<Self>,
    ) {
        if self.grid_style != style {
            self.grid_style = style;
            cx.notify();
        }
    }

    pub(super) fn update_opacity(
        &mut self,
        opacity: cate_desktop::CanvasOpacity,
        cx: &mut Context<Self>,
    ) {
        if self.opacity != opacity {
            self.opacity = opacity;
            cx.notify();
        }
    }

    pub(super) fn update_wallpaper(
        &mut self,
        image: Option<&Arc<RenderImage>>,
        cx: &mut Context<Self>,
    ) {
        if self.wallpaper.as_ref() != image {
            self.wallpaper = image.cloned();
            cx.notify();
        }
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

    /// The part of the canvas in view as the world draws it: at 100%, with
    /// the camera at its top left corner.
    fn world(&self, window: &Window) -> Option<CanvasViewport> {
        let (width, height) = self.scene_dimensions(window);
        CanvasViewport::new(self.origin, 1.0, width / self.zoom, height / self.zoom)
    }

    /// Draws `children`, placed in canvas points, as part of the canvas world:
    /// the camera's zoom scales them as a whole, so none of them reads it.
    fn in_world(&self, children: impl IntoIterator<Item = AnyElement>) -> AnyElement {
        let camera = point(px(self.origin.x as f32), px(self.origin.y as f32));
        scaled(
            self.zoom as f32,
            div().relative().size_full().children(children),
        )
        .offset(-camera)
        .absolute()
        .inset_0()
        .into_any_element()
    }

    fn viewport(&self, window: &Window) -> Option<CanvasViewport> {
        let (width, height) = self.scene_dimensions(window);
        CanvasViewport::new(self.origin, self.zoom, width, height)
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.covered.is_some() {
            return;
        }
        if event.keystroke.key == "escape" && self.cancel_relation_bend(cx) {
            cx.stop_propagation();
            return;
        }
        if self.gesture_active() {
            if event.keystroke.key == "escape" {
                self.cancel_node_drag(cx);
            }
            cx.stop_propagation();
            return;
        }
        if self.placement_key(&event.keystroke, window, cx) {
            return;
        }
        if event.keystroke.key == "escape" && self.escape_tab_rename(window, cx) {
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
        if self.terminal_select_all_key(event, cx) || self.terminal_scrollback_key(event) {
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
        if self.surface_key(event, window, cx) {
            return;
        }
        self.report_terminal_focus(self.focus.is_focused(window) && window.is_window_active());
        if let Some(panel) = self.terminal_focus.as_ref()
            && let Some(pane) = self
                .terminals
                .get(panel)
                .filter(|pane| pane.writable || pane.scrolling)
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

    /// Those of `terminals` whose window is not visible.
    fn hidden_terminals(&self, terminals: &[PanelId]) -> BTreeSet<PanelId> {
        let detached = &self.dock_state.detached_demand;
        let mut hidden = BTreeSet::new();
        for (window, (visible, _)) in &self.dock_state.visibility {
            if *visible {
                continue;
            }
            if *window == cate_model::WindowId::main() {
                hidden.extend(
                    terminals
                        .iter()
                        .filter(|panel| !detached.values().any(|d| d.terminals.contains(panel)))
                        .cloned(),
                );
            } else if let Some(demand) = detached.get(window) {
                hidden.extend(demand.terminals.iter().cloned());
            }
        }
        hidden
    }

    /// Follows whether `window` shows the document window `id`. A hidden
    /// window does not render, so the change is published from here.
    pub(super) fn watch_visibility(
        &mut self,
        id: &cate_model::WindowId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dock_state.visibility.contains_key(id) {
            return;
        }
        let canvas = cx.entity().downgrade();
        let watched = id.clone();
        let subscription = window.observe_window_visibility(move |visibility, _, cx| {
            let _ = canvas.update(cx, |canvas, cx| {
                if let Some((visible, _)) = canvas.dock_state.visibility.get_mut(&watched) {
                    *visible = visibility.is_visible();
                }
                canvas.canvas_demand.send_if_modified(|demand| {
                    let hidden = canvas.hidden_terminals(&demand.terminals);
                    let changed = demand.hidden != hidden;
                    demand.hidden = hidden;
                    changed
                });
                cx.notify();
            });
        });
        self.dock_state
            .visibility
            .insert(id.clone(), (window.is_visible(), subscription));
    }

    fn publish_canvas_demand(
        &self,
        mut terminals: Vec<PanelId>,
        mut review: Vec<PanelId>,
        preferred_browser: Option<&PanelId>,
        off_screen: BTreeSet<PanelId>,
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
        let hidden = self.hidden_terminals(&terminals);
        let browser: Vec<_> = self.browser_demands().into_values().collect();
        let browser_visible = self.visible_browser_panels();
        self.canvas_demand.send_if_modified(|old| {
            if old.folder.as_ref() == Some(&self.folder)
                && old.terminals == terminals
                && old.off_screen == off_screen
                && old.hidden == hidden
                && old.review == review
                && old.browser == browser
                && old.browser_visible == browser_visible
                && old.preferred_browser.as_ref() == preferred_browser
            {
                return false;
            }
            *old = CanvasDemand {
                folder: Some(self.folder.clone()),
                terminals,
                off_screen,
                hidden,
                review,
                browser,
                browser_visible,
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
            return div().flex_1().min_h_0().into_any_element();
        };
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
                .group(terminal_scrollback::SCROLL_GROUP)
                .on_drag_move(cx.listener(Self::terminal_thumb_drag(id.clone())))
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
                        if !scrolling
                            && view.start_terminal_selection(&surface, event, writable, cx)
                        {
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
                .children(terminal_scrollback::scroll_thumb(id, frame, cx))
                .children(self.terminal_drag_capture(&surface, cx));
            let status_line =
                self.agent_status_line(id, Some((&surface.panel, &surface.frame.cursor)), cx);
            let area = Rc::default();
            let measure_area = terminal_panel_fit::measure(&area);
            let fitted = self.terminal_fit_observer(id, &frame.cursor, cx);
            let panel_grid = cate_model::canvas::canvas_grid(&self.document, id);
            // It keeps the size it has.
            let kept = pane.exit.is_some() || pane.fit_refused;
            let reveal = self.terminal_reveal(id, kept, pane.held.is_some(), cx);
            let settling = self
                .terminal_fits
                .borrow()
                .get(id)
                .is_some_and(|fit| !fit.settled.get());
            let draw_frame = Arc::clone(frame);
            let focused = (self.terminal_focus.as_ref() == Some(id)).then(|| self.focus.clone());
            let draw_grid = Rc::clone(&surface.grid);
            let fit = Rc::clone(&surface.fit);
            let draw = move || {
                terminal::screen(
                    draw_frame,
                    highlight,
                    selection,
                    link_hover,
                    draw_grid,
                    area,
                    move |size, cx: &mut App| {
                        fit.set(Some(size));
                        fitted(size, cx);
                    },
                    reveal,
                    panel_grid,
                    focused,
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
                )
                .into_any_element()
            };
            let view = Entity::clone(
                self.terminal_screens
                    .borrow_mut()
                    .entry(id.clone())
                    .or_insert_with(|| cx.new(|_| terminal::ScreenView::default())),
            );
            view.update(cx, |view, _| view.set(draw));
            let screen = body.child(view.cached(StyleRefinement::default().size_full()));
            let screen = screen.children(
                pane.held
                    .as_ref()
                    .map(|holder| self.terminal_cover(id, &node, holder, frame, cx)),
            );
            return div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .children(find_controls)
                .child(
                    div()
                        .relative()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .child(measure_area)
                        .child(screen)
                        .children(status_line)
                        .children(settling.then(|| {
                            terminal_panel_fit::AfterDelay::new(
                                format!("terminal-settling-{}", id.as_str()),
                                div()
                                    .absolute()
                                    .inset_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(workspace_usage::loading(
                                        "terminal-settling",
                                        "Starting terminal…",
                                        cx,
                                    )),
                            )
                        })),
                )
                .into_any_element();
        }
        // Without a screen the panel keeps the terminal's place and centers
        // its state, as the legacy view did: "Starting terminal…", or the
        // failed launch with Retry.
        // The terminal's own colour, so the first screen arrives without a
        // change of ground.
        let ground = cx.cate().terminal.background;
        let palette = cx.cate().app.clone();
        let theme = cx.theme();
        let centered = div()
            .flex()
            .flex_1()
            .min_h_0()
            .items_center()
            .justify_center()
            .bg(ground);
        if pane.start_failed() {
            let session = pane.session.id.clone();
            return centered
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_2()
                        .max_w(px(448.0))
                        .mx_6()
                        .p_4()
                        .rounded_lg()
                        .border(crate::native_ui::design::HAIRLINE)
                        .border_color(theme.border)
                        .bg(palette.surface[3])
                        .child(
                            div()
                                .text_size(crate::native_ui::design::ui_px(13.0))
                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child("Failed to start terminal"),
                        )
                        .child(
                            Button::new(format!("start-terminal-{}", id.as_str()))
                                .label("Retry")
                                .primary()
                                .h(crate::native_ui::design::ui_px(32.0))
                                .px(crate::native_ui::design::ui_px(12.0))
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
        // A terminal the runtime never launched starts by itself.
        let starting = !pane.failed
            && !matches!(
                pane.session.state,
                cate_protocol::terminal_rpc::SessionState::Stopped
                    | cate_protocol::terminal_rpc::SessionState::Exited
            );
        if starting {
            self.terminal_awaited(id);
        }
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .children(find_controls)
            .child(centered.when(starting, |centered| {
                centered.child(terminal_panel_fit::AfterDelay::new(
                    format!("terminal-starting-{}", id.as_str()),
                    div()
                        .id("terminal-starting")
                        .role(Role::Status)
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(
                            gpui_kit::component::spinner::Spinner::new()
                                .with_size(px(14.0))
                                .color(theme.muted_foreground),
                        )
                        .child("Starting terminal…"),
                ))
            }))
            .into_any_element()
    }

    fn focus_terminal(
        &mut self,
        id: &PanelId,
        node: &Option<NodeId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_pane(node.clone(), id);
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
        // A terminal behind another tab has no screen yet, and the next update
        // of the terminals takes the keyboard from it.
        let screen = self.terminals.get(id).is_some_and(|p| p.frame.is_some());
        if !screen {
            self.terminal_open_focus = Some(id.clone());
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
            terminal_input_view(self.terminals.get(self.terminal_focus.as_ref()?)?)?;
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

    /// Steps from where the zoom is heading, so quick steps add up.
    fn zoom_by(&mut self, step: f64, window: &mut Window, cx: &mut Context<Self>) {
        self.set_zoom(self.heading(window).zoom + step, window, cx);
    }

    /// Moves to `zoom` around the scene centre.
    fn set_zoom(&mut self, zoom: f64, window: &mut Window, cx: &mut Context<Self>) {
        if self.gesture_active() || self.viewport(window).is_none() {
            return;
        }
        self.move_camera(None, Some(zoom), window);
        cx.notify();
    }
}

fn terminal_input_view(pane: &TerminalPane) -> Option<(&Frame, TerminalResource)> {
    // A settled history viewport can still send keys to the same PTY.
    terminal_key_view(pane).filter(|_| !pane.scrolling)
}

/// The terminal that takes keys. Also while it moves through its history,
/// as on the way back to the live screen that the first typed key starts:
/// the worker keeps keys until the screen is there.
fn terminal_key_view(pane: &TerminalPane) -> Option<(&Frame, TerminalResource)> {
    let frame = pane.frame.as_deref()?;
    let target = pane.resource()?;
    ((pane.writable || pane.scrolling)
        && !pane.failed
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
        .and_then(|panel| terminal_input_view(panes.get(panel)?))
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
        self.dock_state.bars = node_dock::BarHeights::at(crate::native_ui::design::ui_scale(cx));
        // The canvas takes the keyboard when nothing else has it, so canvas
        // shortcuts work without a click first.
        if window.focused(cx).is_none() {
            self.focus.focus(window, cx);
        }
        self.refresh_flyouts(window, cx);
        self.apply_terminal_open_focus(window, cx);
        self.apply_file_open(window, cx);
        self.apply_pull_request_panels(window, cx);
        self.focus_placement(window, cx);
        self.follow_selection(window, cx);
        self.write_in_new_item(window, cx);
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
        // A canvas nobody has looked at yet shows its own corner at full
        // size, as the Electron app does.
        if !self.fitted && !self.gesture_active() {
            self.set_camera(Point { x: 0.0, y: 0.0 }, 1.0);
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
        self.watch_visibility(&cate_model::WindowId::main(), window, cx);
        let active = self.focus.is_focused(window) && window.is_window_active();
        // The window dock's shown panels come first.
        let dock = std::mem::take(&mut self.dock_state.demand);
        let background = cx.theme().background;
        let border = cx.theme().border;
        let primary = cx.theme().primary;
        let node_background = cx.cate().app.node_active;
        let node_dim = cx.cate().app.node_dim;
        let canvas_background = cx.cate().app.canvas;
        let document = Arc::clone(&self.document);
        let Some(canvas) = self
            .canvas
            .as_ref()
            .and_then(|id| document.canvases.get(id))
        else {
            // Only an empty main window draws no canvas.
            self.cancel_relation_bend(cx);
            self.cancel_relation_drag(cx);
            self.cancel_skill_drag(cx);
            self.dock_state
                .node_motion
                .observe(None, None, &document, std::time::Instant::now());
            self.prepare_browser_surfaces(None, &BTreeSet::new(), window, cx);
            self.publish_presence(BTreeSet::new(), None);
            self.publish_canvas_demand(Vec::new(), Vec::new(), None, Default::default());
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
            .children(
                self.wallpaper
                    .as_ref()
                    .map(|image| super::canvas_wallpaper::layer(image, self.opacity.wallpaper)),
            )
            .children(grid::render(
                self.origin,
                self.zoom,
                self.grid_style,
                self.opacity.grid,
                cx.cate(),
            ))
            .child(self.scene_wheel_capture(cx))
            .on_drop(Self::file_drop_listener(cx))
            // Legacy: a right or middle drag pans; a right click in place
            // opens the canvas menu on release.
            .on_mouse_down(MouseButton::Right, cx.listener(Self::button_pan_press))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::button_pan_press))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, event: &MouseDownEvent, window, cx| {
                    view.dock_state.suppress_click = view.press_line(event, window, cx);
                    if view.dock_state.suppress_click {
                        return;
                    }
                    if view.press_ends_placement(event.position, window, cx) {
                        view.dock_state.suppress_click = true;
                        return;
                    }
                    view.focus.focus(window, cx);
                    view.begin_background_drag(event, window, cx);
                }),
            )
            .on_click(cx.listener(|view, event: &ClickEvent, window, cx| {
                // GPUI can generate a click on the focused canvas from Enter or Space.
                if event.is_keyboard() || std::mem::take(&mut view.dock_state.suppress_click) {
                    return;
                }
                if view.click_floor(event, window, cx) {
                    return;
                }
                view.terminal_focus = None;
                view.terminal_keys.observe(None);
                view.terminal_ime.observe(None);
                let changed = view.selection_size() > 0 || view.focused_checkout().is_some();
                view.clear_canvas_selection();
                view.focus_checkout(None);
                // A terminal selection stays, as xterm's did, so Copy still
                // takes it once the user comes back to the node.
                if changed {
                    cx.notify();
                }
            }));
        let mut demanded = dock.terminals;
        let mut demanded_review = dock.review;
        let mut demanded_browsers = dock.browsers;
        // Terminals that are kept current but that nobody sees.
        let mut off_screen = dock.covered;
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
            let relations = self.render_relations(canvas, &previews, window, cx);
            scene = scene.children(relations.pointer);
            let mut world = self.render_areas(cx);
            world.extend(relations.lines);
            world.extend(relations.marks);
            world.extend(self.render_area_ports(cx));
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
            for (id, node, _) in projected
                .iter()
                .copied()
                .filter(|(_, _, rect)| scene_rect(viewport, *rect, width, height).is_some())
            {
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
            let visible_browsers = demanded_browsers.clone();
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
                .filter(|(_, _, rect)| scene_rect(viewport, *rect, width, height).is_none())
                .map(|(_, node, _)| node)
                .collect();
            for node in &offscreen {
                for panel in self.shown_panels_of_kind(&node.dock, PanelKind::Browser) {
                    if self.browser_target(panel).is_some() {
                        demanded_browsers.insert(panel.clone());
                    }
                }
            }
            self.prepare_browser_surfaces(demanded_browsers.iter(), &visible_browsers, window, cx);
            let lens = self.active_lens();
            world.extend(
                projected
                    .into_iter()
                    .filter_map(|(id, node, rect)| {
                        let shown = scene_rect(viewport, rect, width, height)?;
                        let frame = self.dock_state.node_motion.frame(id, rect, now);
                        let emphasis = match node_dock::NodeEmphasis::of(
                            self.selection.contains(id),
                            self.selection_size(),
                        ) {
                            node_dock::NodeEmphasis::Idle if relations.connected.contains(id) => {
                                node_dock::NodeEmphasis::Connected
                            }
                            emphasis => emphasis,
                        };
                        let dimmed = emphasis != node_dock::NodeEmphasis::Active;
                        let peeked = self
                            .dock_state
                            .peek
                            .as_ref()
                            .and_then(|peek| peek.node.as_ref());
                        let emphasis = if peeked == Some(id) {
                            node_dock::NodeEmphasis::Peeked
                        } else {
                            emphasis
                        };
                        let mut titles = Vec::new();
                        let rows = ((shown.height.min(height) / 25.0) as usize).max(1);
                        panel_titles(&self.document, &node.dock, rows, &mut titles);
                        let node_id = id.clone();
                        let mut shown = Vec::new();
                        self.active_panels(&node.dock, &mut shown);
                        let (outline, recedes) = self.lens_on(&lens, shown.first().copied(), cx);
                        let emphasis = if self.relation_drop_target() == Some(id)
                            || self.skill_drop_node() == Some(id)
                        {
                            node_dock::NodeEmphasis::DropTarget
                        } else if self.placement_offers(id) {
                            node_dock::NodeEmphasis::Eligible
                        } else {
                            outline.unwrap_or(emphasis)
                        };
                        let mut terminals = BTreeSet::new();
                        let seen = !dock.canvas_covered && in_view(viewport, rect, width, height);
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
                                if !seen {
                                    off_screen.insert((*panel).clone());
                                }
                            }
                        }
                        viewed.extend(titles.iter().map(|(panel, _)| (*panel).clone()));
                        viewed.extend(shown.into_iter().cloned());
                        let lifted = self.lone_node_move().filter(|(moved, _)| *moved == id).map(
                            |(_, rect)| {
                                let title = titles.first().map(|(_, title)| title.to_string());
                                self.ghost(title.unwrap_or_default(), rect, cx)
                            },
                        );
                        let opacity = if lifted.is_some() {
                            0.0
                        } else {
                            self.dock_state.node_motion.opacity(id, now)
                        };
                        // The resize band lies outside the frame, which clips.
                        let handles = div()
                            .absolute()
                            .left(px(frame.x as f32))
                            .top(px(frame.y as f32))
                            .w(px(frame.width as f32))
                            .h(px(frame.height as f32))
                            .children(if lifted.is_some() {
                                Vec::new()
                            } else {
                                self.node_resize_handles(id, rect, cx)
                            })
                            .into_any_element();
                        let bodies = node_dock::NodeBodies {
                            terminals: &terminals,
                            browsers: &demanded_browsers,
                            window,
                        };
                        let node_element = div()
                            .id(format!("canvas-node-{}", id.as_str()))
                            .absolute()
                            .left(px(frame.x as f32))
                            .top(px(frame.y as f32))
                            .w(px(frame.width as f32))
                            .h(px(frame.height as f32))
                            .overflow_hidden()
                            .rounded(px(node_dock::NODE_RADIUS))
                            .border(crate::native_ui::design::HAIRLINE)
                            .border_color(border)
                            .shadow(emphasis.shadows(primary))
                            .bg(node_background)
                            .when(opacity < 1.0, |frame| frame.opacity(opacity))
                            // A right press inside a node is the panel's own.
                            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |view, event: &ClickEvent, window, cx| {
                                view.click_node(&node_id, None, event, window, cx);
                            }))
                            // Keep terminal grids and browser viewport dimensions stable
                            // while the outer frame grows around the mounted dock.
                            .child(
                                div()
                                    .absolute()
                                    .left(px(((frame.width - rect.width) / 2.0) as f32))
                                    .top(px(((frame.height - rect.height) / 2.0) as f32))
                                    .w(px(rect.width as f32))
                                    .h(px(rect.height as f32))
                                    .children(
                                        self.render_node_dock(id, node, rect, &bodies, !dimmed, cx),
                                    )
                                    .when(dimmed, |dock| {
                                        // Legacy: it fades over 150ms.
                                        dock.child(
                                            div()
                                                .absolute()
                                                .inset_0()
                                                .child(node_dock::dim_overlay(
                                                    matches!(node.dock, Dock::Split { .. }),
                                                    node_dim,
                                                ))
                                                .with_animation(
                                                    SharedString::from(format!(
                                                        "node-dim-{}",
                                                        id.as_str()
                                                    )),
                                                    Animation::new(
                                                        std::time::Duration::from_millis(150),
                                                    ),
                                                    |dim, done| dim.opacity(done),
                                                ),
                                        )
                                    }),
                            )
                            // Over all of it, so that the canvas does not show
                            // through its content. It takes no presses.
                            .when(recedes, |frame| {
                                frame.child(
                                    div()
                                        .absolute()
                                        .inset_0()
                                        .bg(canvas_background.opacity(0.5)),
                                )
                            })
                            .into_any_element();
                        Some([Some(node_element), Some(handles), lifted])
                    })
                    .flatten()
                    .flatten(),
            );
            // Closed nodes, leaving with what they showed.
            for exit in self.dock_state.node_motion.exits(now) {
                if scene_rect(viewport, exit.rect, width, height).is_none() {
                    continue;
                }
                let (rect, inner) = (exit.rect, exit.node.rect);
                let content = self.render_leaving(&exit, window, cx);
                world.push(
                    div()
                        .absolute()
                        .left(px(rect.x as f32))
                        .top(px(rect.y as f32))
                        .w(px(rect.width as f32))
                        .h(px(rect.height as f32))
                        .overflow_hidden()
                        .rounded(px(node_dock::NODE_RADIUS))
                        .border(crate::native_ui::design::HAIRLINE)
                        .border_color(border)
                        .bg(background)
                        .opacity(exit.opacity)
                        .child(
                            div()
                                .absolute()
                                .left(px(((rect.width - inner.width) / 2.0) as f32))
                                .top(px(((rect.height - inner.height) / 2.0) as f32))
                                .w(px(inner.width as f32))
                                .h(px(inner.height as f32))
                                .children(content),
                        )
                        // It takes no keys or clicks.
                        .child(div().absolute().size_full().occlude())
                        .into_any_element(),
                );
            }
            world.extend(self.render_notes(cx));
            world.extend(self.render_relation_port(window, cx));
            scene = scene.child(self.in_world(world));
            // On-screen terminals come first when screens run out.
            for node in offscreen {
                off_screen.extend(
                    self.shown_panels_of_kind(&node.dock, PanelKind::Terminal)
                        .into_iter()
                        .cloned(),
                );
                for panel in self.shown_panels_of_kind(&node.dock, PanelKind::Terminal) {
                    if demanded.len() < cate_client::MAX_CLIENT_SCREENS && !demanded.contains(panel)
                    {
                        demanded.push(panel.clone());
                    }
                }
            }
        } else {
            self.prepare_browser_surfaces(demanded_browsers.iter(), &demanded_browsers, window, cx);
        }
        // Register after the marks on lines so the capture-phase release
        // can clear the press state before the gesture claims the event.
        scene = scene.child(self.relation_bend_capture(cx));
        scene = scene.child(self.relation_port_pointer(cx));
        scene = scene.child(self.relation_drag_capture(cx));
        scene = scene.child(self.skill_drag_capture(cx));
        scene = scene.children(self.render_tool_layer(cx));
        scene = scene.children(self.render_placement(window, cx));
        scene = scene.children(self.render_canvas_chrome(window, cx));
        scene = scene.children(self.screenshot_preview(window, cx));
        scene = scene.children(self.render_relation_drag(window, cx));
        scene = scene.children(self.render_skill_drag(cx));
        self.publish_canvas_demand(
            demanded,
            demanded_review,
            preferred_browser.as_ref(),
            off_screen,
        );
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

/// The rectangle around everything on the canvas.
/// The first canvas whose canvas panel is in the main window's list, the
/// same for every client, else any canvas (Electron `primaryCanvasId`).
fn primary_canvas(document: &Document) -> Option<CanvasId> {
    let listed = document.windows.get(&cate_model::WindowId::main());
    let mut listed = listed.into_iter().flat_map(|window| &window.panels);
    listed
        .find_map(|id| {
            let canvas = document.panels.get(id)?.canvas.as_ref()?;
            document
                .canvases
                .contains_key(canvas)
                .then(|| canvas.clone())
        })
        .or_else(|| document.canvases.keys().next().cloned())
}

fn canvas_bounds(canvas: &Canvas) -> Option<Rect> {
    let nodes = canvas.nodes.values().map(|node| node.rect);
    Rect::around(nodes.chain(canvas.items().map(|item| item.rect())))
}

/// Whether any of `rect` shows in a scene of `width` by `height`.
fn in_view(viewport: CanvasViewport, rect: Rect, width: f64, height: f64) -> bool {
    let from = viewport.canvas_to_screen(Point {
        x: rect.x,
        y: rect.y,
    });
    let to = viewport.canvas_to_screen(Point {
        x: rect.x + rect.width,
        y: rect.y + rect.height,
    });
    from.zip(to)
        .is_some_and(|(from, to)| from.x < width && from.y < height && to.x > 0.0 && to.y > 0.0)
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

/// The terminals showing another screen, when that is all that is new in
/// `next` and nothing else in the window comes from those screens. A title
/// does, so a new one is not among them.
fn changed_frames(shown: &TerminalPanes, next: &TerminalPanes) -> Option<Vec<PanelId>> {
    if shown.len() != next.len() {
        return None;
    }
    let mut changed = Vec::new();
    for ((panel, old), (next_panel, new)) in shown.iter().zip(next.iter()) {
        let (Some(old_frame), Some(new_frame)) = (&old.frame, &new.frame) else {
            if panel != next_panel || old != new {
                return None;
            }
            continue;
        };
        let mut rest = new.clone();
        rest.frame.clone_from(&old.frame);
        if panel != next_panel
            || rest != *old
            || old_frame.metadata.title != new_frame.metadata.title
        {
            return None;
        }
        if !Arc::ptr_eq(old_frame, new_frame) {
            changed.push(panel.clone());
        }
    }
    Some(changed)
}

#[cfg(test)]
mod tests {
    use super::*;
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
            fit_refused: false,
            pending: false,
            foreground: None,
            held: None,
            clipboard: None,
            exit: None,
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
                    scrolled_lines: u64::from(viewport),
                    selection_generation: 0,
                    blocked: false,
                    clipboard_requests_denied: 0,
                },
                cells: vec![Default::default()],
            })),
            writable: true,
            failed: false,
            scrolling: false,
            find: None,
        }
    }

    #[test]
    fn an_update_of_one_screen_repaints_only_that_terminal() {
        let panes = |panes: &[TerminalPane]| -> TerminalPanes {
            Arc::new(
                panes
                    .iter()
                    .map(|pane| (pane.session.id.panel.clone(), pane.clone()))
                    .collect(),
            )
        };
        let first = focus_report_pane("first-terminal", 0);
        let second = focus_report_pane("second-terminal", 0);
        let shown = panes(&[first.clone(), second.clone()]);
        let mut printed = second.clone();
        Arc::make_mut(printed.frame.as_mut().unwrap())
            .cursor
            .revision += 1;
        assert_eq!(
            changed_frames(&shown, &panes(&[first.clone(), printed.clone()])),
            Some(vec![second.session.id.panel.clone()])
        );
        // Anything else that is new shows outside the screen too.
        let mut renamed = printed.clone();
        Arc::make_mut(renamed.frame.as_mut().unwrap())
            .metadata
            .title = "vim".into();
        let mut closed = printed.clone();
        closed.writable = false;
        let mut blank = printed;
        blank.frame = None;
        for other in [renamed, closed, blank] {
            assert_eq!(
                changed_frames(&shown, &panes(&[first.clone(), other])),
                None
            );
        }
        assert_eq!(changed_frames(&shown, &panes(&[first])), None);
    }

    #[test]
    fn terminal_keyboard_view_rejects_a_replacement_frame() {
        let mut pane = terminal_pane(0);
        assert!(terminal_input_view(&pane).is_some());
        pane.scrolling = true;
        assert!(terminal_input_view(&pane).is_none());
        pane.scrolling = false;
        pane.session.terminal = Some(8);
        assert!(terminal_input_view(&pane).is_none());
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
        let (frame, target) = terminal_input_view(&pane).unwrap();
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
    fn a_node_panned_out_of_view_is_not_seen() {
        let viewport = CanvasViewport::new(Point { x: 0.0, y: 0.0 }, 1.0, 200.0, 150.0).unwrap();
        let at = |x, y| Rect {
            x,
            y,
            width: 90.0,
            height: 65.0,
        };
        for rect in [at(0.0, 0.0), at(-89.0, 0.0), at(199.0, 149.0)] {
            assert!(in_view(viewport, rect, 200.0, 150.0));
        }
        // Just beside the scene, it is still drawn but nobody sees it.
        for rect in [
            at(-90.0, 0.0),
            at(200.0, 0.0),
            at(0.0, -65.0),
            at(0.0, 150.0),
        ] {
            assert!(!in_view(viewport, rect, 200.0, 150.0));
        }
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
