//! The window dock: the main window's stacks with their tab bars, the canvas
//! drawn inside the stack that shows it, split dividers and the drag overlays.
//! Ported from the legacy DockView, DockTabStack and DockSplitContainer.

use super::{
    WorkspaceCanvas,
    node_dock::{DockOwner, NodeBodies, WINDOW_TAB_BAR, placeholder},
    scene_rect,
};
use crate::native_ui::WORKSPACE_HEADER;
use cate_desktop::CanvasViewport;
use cate_model::{
    CanvasId, Dock, DockId, Document, NodeId, PanelId, PanelKind, Rect, WindowId,
    canvas::{DockFrames, dock_frames_with},
};
use gpui_kit::{
    AnyElement, AnyWindowHandle, App, Bounds, Context, DisplayId, IntoElement, Pixels, Render,
    Subscription, Task, Window, WindowHandle, canvas, component::ActiveTheme, div, prelude::*,
};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
    sync::Arc,
};

#[cfg(test)]
mod phase2_desktop_dock_projection;

/// A tab drawn in a native window, with its screen bounds on its display.
pub(super) type DrawnTab = (AnyWindowHandle, DockId, PanelId, DisplayBounds);

/// Client-only dock state and the bounds measured at paint.
#[derive(Default)]
pub(super) struct DockState {
    /// The whole dock view, in window coordinates.
    pub root: Rc<Cell<Bounds<Pixels>>>,
    /// The canvas scene, in window coordinates; empty while not drawn.
    pub scene: Rc<Cell<Bounds<Pixels>>>,
    /// Every tab drawn last frame in each native window, in screen
    /// coordinates on its display, for spring-loaded tabs during a drag.
    pub tabs: Rc<RefCell<Vec<DrawnTab>>>,
    /// The main window's content area in screen coordinates.
    pub main_content: DisplayBounds,
    /// Each detached window's content area in screen coordinates.
    pub detached_content: BTreeMap<WindowId, DisplayBounds>,
    /// The active canvas tool and its running drag, client-only.
    pub tool: super::tools::CanvasTool,
    pub background: Option<super::tools::BackgroundDrag>,
    /// Where a new-panel button was dropped, in canvas coordinates; the next
    /// created panel lands centred there.
    pub place_at: Option<cate_model::Point>,
    /// A running eased zoom, glide or pan inertia, and the newest moves of
    /// a right-drag pan.
    pub camera: Option<super::camera::CameraMotion>,
    pub pan_samples: super::camera::PanSamples,
    /// New nodes fading in and closed nodes' frames leaving.
    pub node_motion: super::node_motion::NodeMotion,
    /// Nodes that left the mount margin mid-gesture stay mounted until the
    /// camera settles, and the redraw that then unmounts them.
    pub mount_linger: cate_desktop::MountLinger,
    pub mount_settle: Option<Task<()>>,
    /// The canvas menu's "New Terminal" worktree list is open, and the
    /// checkout picked for a terminal created from a menu (`Some(None)` is
    /// the primary checkout, which binds no worktree).
    pub menu_worktrees: bool,
    pub spawn_worktree: Option<Option<cate_model::WorktreeId>>,
    /// The toolbar's worktree menu is open.
    pub toolbar_worktrees: bool,
    /// The document OS file drops import against, while it takes them.
    pub drop_document: Option<Arc<super::CanvasDocument>>,
    /// The panel the sidebar or palette revealed, with its node; Close
    /// Panel acts on it while that node stays the one selected.
    pub revealed: Option<(NodeId, PanelId)>,
    /// Where the next created panel goes for a file drop.
    pub dropped_at: Option<super::dropped_files::DroppedAt>,
    /// This client's node locks and stacking order, and the open grab-strip
    /// menu.
    pub node_order: super::node_menu::NodeOrder,
    pub node_menu: Option<super::node_menu::NodeMenu>,
    /// A new panel waiting in the placement picker.
    pub placement: Option<super::placement_picker::PendingPlacement>,
    /// The panel picker of a relation grip dropped on empty canvas.
    pub relation_drop: Option<super::relation_drop::RelationDrop>,
    /// The open connection targets or connection options menu.
    pub connection_menu: Option<super::relations::ConnectionMenu>,
    /// A dragged new-panel button does not also click.
    pub suppress_spawn_click: bool,
    pub minimap_corner: super::tools::MinimapCorner,
    /// A drag of the minimap toggle moved the card instead of toggling it.
    pub corner_dragged: bool,
    /// The horizontal toolbar's measured width, and whether the compact
    /// toolbar is held open.
    pub toolbar_width: Rc<Cell<f32>>,
    pub toolbar_pinned: bool,
    /// Where the toolbar or the empty window's chooser painted, for the
    /// first-run tour.
    pub tour_toolbar: crate::native_ui::onboarding::Anchor,
    /// The click ending a marquee keeps its selection.
    pub suppress_click: bool,
    /// Redraws when the main window moves, so `main_content` stays current.
    pub main_moves: Option<Subscription>,
    pub demand: DockDemand,
    /// The canvas view, built before the stack that shows it.
    pub canvas_area: RefCell<Option<AnyElement>>,
    pub canvas_visible: bool,
    pub maximized: Option<DockId>,
    pub maximized_node: Option<NodeId>,
    pub shown_canvas: Option<CanvasId>,
    pub spring: Option<(DockId, PanelId, Task<()>)>,
    /// The tab whose title is being renamed in place.
    pub tab_rename: Option<super::tab_menu::TabRename>,
    /// The surface picker that takes choice keys typed on the canvas.
    pub surface_focus: Option<PanelId>,
    /// The menu of a tab bar's empty area.
    pub bar_menu: Option<super::tab_menu::TabBarMenu>,
    /// Canvases whose minimap is open.
    pub minimap: BTreeSet<CanvasId>,
    pub minimap_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// Where the canvas context menu opened, in scene coordinates.
    pub menu_at: Option<cate_model::Point>,
    /// The camera this client last used on each canvas: origin and zoom.
    pub cameras: BTreeMap<CanvasId, (cate_model::Point, f64)>,
    /// Native windows of detached document windows; `None` while opening.
    pub detached: BTreeMap<WindowId, Option<WindowHandle<super::detached::DetachedWindow>>>,
    /// What each detached window shows.
    pub detached_demand: BTreeMap<WindowId, DockDemand>,
    /// Where a just-detached window opens, in screen coordinates.
    pub detach_bounds: BTreeMap<WindowId, DisplayBounds>,
    /// The agents pop-over of the toolbar's New terminal button.
    pub agent_flyout: super::toolbar::HoverIntent,
    pub agent_flyout_timer: Option<Task<()>>,
    /// The toolbar's Keep Awake button: the runtime's request and its pop-over.
    pub keep_awake: super::keep_awake::KeepAwakeState,
}

/// A rectangle in screen coordinates. GPUI places windows relative to their
/// display and exposes no global display origins, so a point only compares
/// with bounds on the same display.
#[derive(Clone, Copy, Default, PartialEq)]
pub(super) struct DisplayBounds {
    pub display: Option<DisplayId>,
    pub bounds: Bounds<Pixels>,
}

impl DisplayBounds {
    /// The content area of `window` on its display.
    pub(super) fn content(window: &Window, cx: &App) -> Self {
        Self {
            display: window.display(cx).map(|display| display.id()),
            bounds: content_bounds(window),
        }
    }

    pub(super) fn contains(
        &self,
        display: Option<DisplayId>,
        point: gpui_kit::Point<Pixels>,
    ) -> bool {
        self.display == display && self.bounds.contains(&point)
    }
}

/// What the window dock shows outside the canvas this frame.
#[derive(Default)]
pub(super) struct DockDemand {
    pub terminals: Vec<PanelId>,
    pub review: Vec<PanelId>,
    pub browsers: BTreeSet<PanelId>,
    pub viewed: BTreeSet<PanelId>,
}

fn size_of(bounds: Bounds<Pixels>) -> (f64, f64) {
    (
        f64::from(bounds.size.width.as_f32()),
        f64::from(bounds.size.height.as_f32()),
    )
}

fn node_scene_rect(
    maximized: Option<&NodeId>,
    id: &NodeId,
    viewport: CanvasViewport,
    layout: Rect,
    width: f64,
    height: f64,
) -> Option<Rect> {
    match maximized {
        Some(maximized) if maximized == id => Some(Rect {
            x: 0.0,
            y: 0.0,
            width,
            height,
        }),
        Some(_) => None,
        None => scene_rect(viewport, layout, width, height),
    }
}

fn window_stack_frames<'a>(
    dock: &'a Dock,
    full: Rect,
    preview: Option<(&DockId, &'a [f64])>,
    maximized: Option<&DockId>,
) -> DockFrames<'a> {
    let mut frames = dock_frames_with(dock, full, preview);
    if let Some(maximized) = maximized
        && let Some(mut stack) = frames
            .stacks
            .iter()
            .find(|frame| frame.stack == maximized)
            .cloned()
    {
        stack.rect = full;
        frames.stacks = vec![stack];
        frames.handles.clear();
    }
    frames
}

fn canvas_host_stack(document: &Document, canvas: Option<&CanvasId>) -> Option<(DockId, usize)> {
    fn find(dock: &Dock, panel: &PanelId) -> Option<(DockId, usize)> {
        match dock {
            Dock::Stack { id, panels } => panels
                .iter()
                .position(|candidate| candidate == panel)
                .map(|index| (id.clone(), index)),
            Dock::Split { children, .. } => children.iter().find_map(|child| find(child, panel)),
        }
    }
    let panel = document
        .panels
        .iter()
        .find(|(_, record)| record.canvas.is_some() && record.canvas.as_ref() == canvas)?
        .0;
    find(
        document.windows.get(&WindowId::main())?.dock.as_ref()?,
        panel,
    )
}

impl WorkspaceCanvas {
    fn root_size(&self, window: &Window) -> (f64, f64) {
        let (width, height) = size_of(self.dock_state.root.get());
        if width > 0.0 && height > 0.0 {
            return (width, height);
        }
        let viewport = window.viewport_size();
        (
            f64::from(viewport.width.as_f32()),
            f64::from(viewport.height.as_f32() - WORKSPACE_HEADER),
        )
    }

    /// The measured canvas scene size, or an estimate before its first paint.
    pub(super) fn scene_dimensions(&self, window: &Window) -> (f64, f64) {
        let (width, height) = size_of(self.dock_state.scene.get());
        if width > 0.0 && height > 0.0 {
            return (width, height);
        }
        let (width, height) = self.root_size(window);
        let chrome = if self.main_dock().is_some() {
            WINDOW_TAB_BAR
        } else {
            0.0
        };
        (width, (height - chrome).max(1.0))
    }

    pub(super) fn main_dock(&self) -> Option<&Dock> {
        self.document
            .windows
            .get(&WindowId::main())
            .and_then(|window| window.dock.as_ref())
    }

    /// The main window's stacks in dock-local coordinates.
    pub(super) fn window_frames(&self, window: &Window) -> Option<DockFrames<'_>> {
        let dock = self.main_dock()?;
        let (width, height) = self.root_size(window);
        let full = Rect {
            x: 0.0,
            y: 0.0,
            width,
            height,
        };
        let preview = self
            .split_drag
            .as_ref()
            .map(|drag| (&drag.split, drag.live.as_slice()));
        Some(window_stack_frames(
            dock,
            full,
            preview,
            self.dock_state.maximized.as_ref(),
        ))
    }

    /// The panel shows the canvas this client draws.
    pub(super) fn shows_canvas(&self, panel: &PanelId) -> bool {
        self.canvas.is_some()
            && self
                .document
                .panels
                .get(panel)
                .is_some_and(|record| record.canvas == self.canvas)
    }

    /// The window stack holding the drawn canvas, and the canvas's index in it.
    pub(super) fn canvas_host_stack(&self) -> Option<(DockId, usize)> {
        canvas_host_stack(&self.document, self.canvas.as_ref())
    }

    /// A newly selected canvas becomes the shown tab of its stack.
    fn sync_shown_canvas(&mut self) {
        if self.dock_state.shown_canvas == self.canvas {
            return;
        }
        self.dock_state.shown_canvas = self.canvas.clone();
        if let Some((stack, index)) = self.canvas_host_stack()
            && let Some(Dock::Stack { panels, .. }) =
                self.main_dock().and_then(|dock| find_stack(dock, &stack))
        {
            let panel = panels[index].clone();
            self.active_tabs.insert(stack, panel);
        }
    }

    /// Moves a canvas panel into the dock beside the canvas, as its shown tab.
    pub(super) fn move_into_dock(&mut self, panel: &PanelId, cx: &mut Context<Self>) {
        let (Some(epoch), Some((stack, index))) =
            (self.editable_epoch().cloned(), self.canvas_host_stack())
        else {
            return;
        };
        let target = cate_model::PlacementTarget::Tab {
            stack: stack.clone(),
            index: index + 1,
        };
        if self.send_move(epoch, panel, target) {
            self.active_tabs.insert(stack, panel.clone());
        }
        cx.notify();
    }

    pub(super) fn toggle_node_maximized(&mut self, node: &NodeId, cx: &mut Context<Self>) {
        let maximized = &mut self.dock_state.maximized_node;
        *maximized = (maximized.as_ref() != Some(node)).then(|| node.clone());
        cx.notify();
    }

    fn toggle_stack_maximized(&mut self, stack: &DockId, cx: &mut Context<Self>) {
        let maximized = &mut self.dock_state.maximized;
        *maximized = (maximized.as_ref() != Some(stack)).then(|| stack.clone());
        cx.notify();
    }

    /// A node's drawn rectangle: the whole scene while it is maximized, and
    /// nothing for the other nodes then.
    pub(super) fn node_scene_rect(
        &self,
        id: &NodeId,
        viewport: CanvasViewport,
        layout: Rect,
        width: f64,
        height: f64,
    ) -> Option<Rect> {
        node_scene_rect(
            self.dock_state.maximized_node.as_ref(),
            id,
            viewport,
            layout,
            width,
            height,
        )
    }

    /// Forgets maximized stacks and nodes that no longer exist.
    fn reconcile_maximized(&mut self) {
        if let Some(stack) = &self.dock_state.maximized
            && self
                .main_dock()
                .is_none_or(|dock| find_stack(dock, stack).is_none())
        {
            self.dock_state.maximized = None;
        }
        if let Some(node) = &self.dock_state.maximized_node
            && self
                .canvas()
                .is_none_or(|canvas| !canvas.nodes.contains_key(node))
        {
            self.dock_state.maximized_node = None;
        }
    }

    /// Measures the canvas scene; place it inside the scene element.
    pub(super) fn measure_scene(&self) -> AnyElement {
        let scene = Rc::clone(&self.dock_state.scene);
        canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                if scene.replace(bounds) != bounds {
                    window.refresh();
                }
            },
        )
        .absolute()
        .inset_0()
        .into_any_element()
    }

    fn window_stack_controls(
        &self,
        stack: &DockId,
        splits: bool,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let maximized = self.dock_state.maximized.as_ref() == Some(stack);
        if !splits && !maximized {
            return Vec::new();
        }
        let stack = stack.clone();
        vec![
            div()
                .id(format!("dock-maximize-{}", stack.as_str()))
                .role(gpui_kit::Role::Button)
                .aria_label(if maximized { "Restore" } else { "Maximize" })
                .flex_none()
                .px_1()
                .rounded_md()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .cursor_pointer()
                .hover(|button| button.opacity(0.7))
                .child(if maximized { "⤡" } else { "⤢" })
                .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation()
                })
                .on_click(cx.listener(move |view, _, _, cx| {
                    cx.stop_propagation();
                    view.toggle_stack_maximized(&stack, cx);
                }))
                .into_any_element(),
        ]
    }
}

/// A window's content area in screen coordinates: below its title bar.
pub(super) fn content_bounds(window: &Window) -> Bounds<Pixels> {
    let frame = window.bounds();
    let content = window.viewport_size();
    let origin =
        frame.origin + gpui_kit::point(gpui_kit::px(0.0), frame.size.height - content.height);
    Bounds::new(origin, content)
}

pub(super) fn find_stack<'a>(dock: &'a Dock, stack: &DockId) -> Option<&'a Dock> {
    match dock {
        Dock::Stack { id, .. } if id == stack => Some(dock),
        Dock::Stack { .. } => None,
        Dock::Split { children, .. } => children.iter().find_map(|child| find_stack(child, stack)),
    }
}

impl Render for WorkspaceCanvas {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let handle = window.window_handle();
        self.dock_state
            .tabs
            .borrow_mut()
            .retain(|(owner, ..)| *owner != handle);
        self.dock_state.main_content = DisplayBounds::content(window, cx);
        if self.dock_state.main_moves.is_none() {
            self.dock_state.main_moves =
                Some(cx.observe_window_bounds(window, |_, _, cx| cx.notify()));
        }
        self.render_prelude(window, cx);
        self.reconcile_detached_windows(cx);
        self.reconcile_maximized();
        let background = cx.theme().background;
        let mut root = div()
            .id("workspace-dock")
            .flex_1()
            .relative()
            .min_h_0()
            .overflow_hidden()
            .bg(background)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .on_key_up(cx.listener(Self::key_up))
            .on_drop(Self::file_drop_listener(cx))
            .child(self.node_drag_capture(cx));
        let document = Arc::clone(&self.document);
        let Some(dock) = document
            .windows
            .get(&WindowId::main())
            .and_then(|window| window.dock.as_ref())
        else {
            self.dock_state.demand = DockDemand::default();
            self.dock_state.canvas_visible = self.canvas().is_some();
            if !self.dock_state.canvas_visible {
                self.dock_state.scene.set(Bounds::default());
            }
            let area = self.render_canvas_area(window, cx);
            return root
                .child(div().absolute().inset_0().flex().flex_col().child(area))
                .children(self.panel_drop_overlay(cx))
                .children(self.node_drag_overlay())
                .into_any_element();
        };
        self.sync_shown_canvas();
        let mut shown = Vec::new();
        self.active_panels(dock, &mut shown);
        let mut demand = DockDemand::default();
        let mut canvas_shown = false;
        for panel in &shown {
            let Some(record) = document.panels.get(*panel) else {
                continue;
            };
            demand.viewed.insert((*panel).clone());
            match record.kind {
                PanelKind::Terminal if demand.terminals.len() < cate_client::MAX_CLIENT_SCREENS => {
                    demand.terminals.push((*panel).clone());
                }
                PanelKind::Review => {
                    demand.review.push((*panel).clone());
                }
                PanelKind::Browser if self.browser_target(panel).is_some() => {
                    demand.browsers.insert((*panel).clone());
                }
                PanelKind::Canvas if self.shows_canvas(panel) => canvas_shown = true,
                _ => {}
            }
        }
        let terminals: BTreeSet<_> = demand.terminals.iter().cloned().collect();
        let browsers = demand.browsers.clone();
        self.dock_state.canvas_visible = canvas_shown;
        if canvas_shown {
            self.dock_state.demand = demand;
            let area = self.render_canvas_area(window, cx);
            *self.dock_state.canvas_area.borrow_mut() = Some(area);
        } else {
            self.prepare_browser_surfaces(browsers.iter(), window, cx);
            self.dock_state.scene.set(Bounds::default());
            let active = self.focus.is_focused(window) && window.is_window_active();
            self.publish_canvas_demand(
                demand.terminals.clone(),
                demand.review.clone(),
                browsers.iter().next(),
            );
            let focused = active
                .then(|| {
                    self.terminal_focus
                        .as_ref()
                        .filter(|panel| demand.viewed.contains(*panel))
                        .cloned()
                })
                .flatten();
            self.publish_presence(demand.viewed, focused);
        }
        let bodies = NodeBodies {
            terminals: &terminals,
            browsers: &browsers,
            window,
            clip: (0.0, 0.0),
        };
        let editable = self.editable_epoch().is_some();
        if let Some(frames) = self.window_frames(window) {
            let splits = matches!(dock, Dock::Split { .. });
            for frame in &frames.stacks {
                let controls = self.window_stack_controls(frame.stack, splits, cx);
                root =
                    root.child(self.render_stack(DockOwner::Window, frame, &bodies, controls, cx));
            }
            for handle in &frames.handles {
                root = root.child(self.render_divider(None, handle, editable, cx));
            }
        }
        if shown.is_empty() {
            root = root.child(placeholder("No panel", cx.theme().muted_foreground));
        }
        self.dock_state.canvas_area.borrow_mut().take();
        root.children(self.panel_drop_overlay(cx))
            .children(self.node_drag_overlay())
            .into_any_element()
    }
}
