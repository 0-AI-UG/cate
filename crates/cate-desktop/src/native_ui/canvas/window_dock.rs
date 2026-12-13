//! The window dock: the main window's stacks with their tab bars, the canvas
//! drawn inside the stack that shows it, split dividers and the drag overlays.
//! Ported from the legacy DockView, DockTabStack and DockSplitContainer.

use super::{
    WorkspaceCanvas,
    node_dock::{BarHeights, DockOwner, NodeBodies, placeholder},
};
use crate::native_ui::WORKSPACE_HEADER;
use cate_model::{
    CanvasId, Dock, DockId, Document, NodeId, PanelId, PanelKind, Rect, WindowId,
    canvas::{DockFrames, dock_frames_with},
};
use gpui_kit::{
    AnyElement, AnyWindowHandle, App, Bounds, Context, DisplayId, IntoElement, Pixels, Render,
    Subscription, Task, Window, WindowHandle, canvas,
    component::{ActiveTheme, input::SelectAll},
    div,
    prelude::*,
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
    /// Where each detached window is, with its title bar.
    pub detached_frames: BTreeMap<WindowId, DisplayBounds>,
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
    pub screenshots: super::screenshots::Shelf,
    /// Nodes that left the mount margin mid-gesture stay mounted until the
    /// camera settles, and the redraw that then unmounts them.
    pub mount_linger: cate_desktop::MountLinger,
    pub mount_settle: Option<Task<()>>,
    /// The checkout picked for a terminal created from a menu (`Some(None)`
    /// is the primary checkout, which binds no worktree).
    pub spawn_worktree: Option<Option<cate_model::WorktreeId>>,
    /// The checkout whose declared Pull Request panels are still to open.
    pub pull_request_panels: Option<cate_model::WorktreeId>,
    /// The toolbar's worktree menu is open, and its rows' state.
    pub toolbar_worktrees: bool,
    pub worktree_menu: super::worktree_menu::WorktreeMenu,
    pub worktree_lens: super::worktree_lens::WorktreeLens,
    /// The document OS file drops import against, while it takes them.
    pub drop_document: Option<Arc<super::CanvasDocument>>,
    /// The panel the sidebar or palette revealed, with its node; Close
    /// Panel acts on it while that node stays the one selected.
    pub revealed: Option<(NodeId, PanelId)>,
    /// The panel last pressed in each node: the first pane of a split node is
    /// not always the one the user works in.
    pub pressed_panes: BTreeMap<NodeId, PanelId>,
    /// The selection came from an arrow key, a marquee, Shift or Select All,
    /// so the user does not work in the selected node yet.
    pub only_selected: bool,
    /// The panel a sidebar thread shows for the moment.
    pub peek: Option<super::peek::Peek>,
    /// Where the next created panel goes for a file drop.
    pub dropped_at: Option<super::dropped_files::DroppedAt>,
    pub terminal_drops: super::drop_hint::TerminalDrops,
    /// This client's node locks and stacking order, and the open grab-strip
    /// menu.
    pub node_order: super::node_menu::NodeOrder,
    /// A new panel waiting in the placement picker.
    pub placement: Option<super::placement_picker::PendingPlacement>,
    /// The panel picker of a relation grip dropped on empty canvas.
    pub relation_drop: Option<super::relation_drop::RelationDrop>,
    /// The open connection targets or connection options menu.
    pub relation_bend: Option<super::relations::RelationBend>,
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
    /// The bars as this client draws them.
    pub bars: BarHeights,
    pub demand: DockDemand,
    /// The canvas view, built before the stack that shows it.
    pub canvas_area: RefCell<Option<AnyElement>>,
    /// The other canvases shown now, built the same way.
    pub second_areas: RefCell<BTreeMap<CanvasId, AnyElement>>,
    pub canvas_visible: bool,
    /// The stack each window shows alone.
    pub maximized: BTreeMap<WindowId, DockId>,
    pub shown_canvas: Option<CanvasId>,
    pub spring: Option<(DockId, PanelId, Task<()>)>,
    /// The tab whose title is being renamed in place.
    pub tab_rename: Option<super::tab_menu::TabRename>,
    /// The surface picker that takes choice keys typed on the canvas.
    pub surface_focus: Option<PanelId>,
    /// Canvases whose minimap is open.
    pub minimap: BTreeSet<CanvasId>,
    pub minimap_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// The camera this client last used on each canvas: origin and zoom.
    pub cameras: BTreeMap<CanvasId, (cate_model::Point, f64)>,
    pub stored_cameras: super::view_memory::StoredCameras,
    /// Native windows of detached document windows; `None` while opening.
    pub detached: BTreeMap<WindowId, Option<WindowHandle<super::detached::DetachedWindow>>>,
    /// What each detached window shows.
    pub detached_demand: BTreeMap<WindowId, DockDemand>,
    /// Where a just-detached window opens, in screen coordinates.
    pub detach_bounds: BTreeMap<WindowId, DisplayBounds>,
    /// The agents menu of the toolbar's New terminal button.
    pub agent_flyout: super::menu_flyout::FlyoutState,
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

    /// All of `window` on its display.
    pub(super) fn frame(window: &Window, cx: &App) -> Self {
        Self {
            display: window.display(cx).map(|display| display.id()),
            bounds: window.bounds(),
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
            self.dock_state.bars.window_tabs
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
            self.dock_state.maximized.get(&WindowId::main()),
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

    /// Maximizing applies to a stack among others in the main window, or the
    /// maximized one.
    pub(super) fn can_toggle_maximized(&self, stack: &DockId) -> bool {
        self.window_of_stack(stack)
            .is_some_and(|(_, dock)| matches!(dock, Dock::Split { .. }) || self.is_maximized(stack))
    }

    pub(super) fn is_maximized(&self, stack: &DockId) -> bool {
        self.dock_state
            .maximized
            .values()
            .any(|shown| shown == stack)
    }

    /// The window whose dock has `stack`, and that dock.
    fn window_of_stack(&self, stack: &DockId) -> Option<(&WindowId, &Dock)> {
        self.document.windows.iter().find_map(|(id, window)| {
            let dock = window.dock.as_ref()?;
            find_stack(dock, stack).map(|_| (id, dock))
        })
    }

    /// The stacks and dividers of any window's dock, at `full`, with the
    /// ratios of the split being dragged.
    pub(super) fn dock_frames_of<'a>(
        &self,
        id: &WindowId,
        dock: &'a Dock,
        full: Rect,
        preview: Option<(&DockId, &'a [f64])>,
    ) -> DockFrames<'a> {
        window_stack_frames(dock, full, preview, self.dock_state.maximized.get(id))
    }

    pub(super) fn toggle_stack_maximized(&mut self, stack: &DockId, cx: &mut Context<Self>) {
        let Some(window) = self.window_of_stack(stack).map(|(id, _)| id.clone()) else {
            return;
        };
        if self.is_maximized(stack) {
            self.dock_state.maximized.remove(&window);
        } else {
            self.dock_state.maximized.insert(window, stack.clone());
        }
        cx.notify();
    }

    /// Forgets maximized stacks that no longer exist.
    fn reconcile_maximized(&mut self) {
        let windows = &self.document.windows;
        self.dock_state.maximized.retain(|id, stack| {
            windows
                .get(id)
                .and_then(|window| window.dock.as_ref())
                .is_some_and(|dock| find_stack(dock, stack).is_some())
        });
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

    pub(super) fn window_stack_controls(
        &self,
        stack: &DockId,
        splits: bool,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let maximized = self.is_maximized(stack);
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
        self.clear_terminal_drops(window);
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
            .on_action(cx.listener(|view, _: &SelectAll, _, cx| {
                if !view.select_all_in_terminal(cx) {
                    cx.propagate();
                }
            }))
            .on_key_up(cx.listener(Self::key_up))
            .on_drop(Self::file_drop_listener(cx))
            .on_drop(Self::files_rows_listener(cx))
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
        let seconds = self.second_canvases(window);
        for second in &seconds {
            self.demand_second_canvas(second, &mut demand, window);
        }
        for second in &seconds {
            let area = self.render_second_canvas(second, &demand, window, cx);
            self.dock_state
                .second_areas
                .borrow_mut()
                .insert(second.0.clone(), area);
        }
        let terminals: BTreeSet<_> = demand.terminals.iter().cloned().collect();
        let browsers = demand.browsers.clone();
        self.dock_state.canvas_visible = canvas_shown;
        if canvas_shown {
            self.dock_state.demand = demand;
            let area = self.render_canvas_area(window, cx);
            *self.dock_state.canvas_area.borrow_mut() = Some(area);
        } else {
            self.cancel_relation_bend(cx);
            self.prepare_browser_surfaces(browsers.iter(), &browsers, window, cx);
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
        self.dock_state.second_areas.borrow_mut().clear();
        root.child(self.dock_drop_hint(Rc::clone(&self.dock_state.scene), cx))
            .children(self.panel_drop_overlay(cx))
            .children(self.node_drag_overlay())
            .into_any_element()
    }
}
