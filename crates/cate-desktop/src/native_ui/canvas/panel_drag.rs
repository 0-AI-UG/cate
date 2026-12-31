//! Dragging a panel out of its stack: onto any stack's tab bar or edge in the
//! window dock or a canvas node, onto a window's edge strip to split its
//! whole dock, or onto empty canvas as a new node. A lone
//! panel's node drag uses the same dock targets. Hovering a tab during a drag
//! shows it after a delay, so a drag can reach another canvas. Ported from
//! the legacy drag resolve, commit and overlay. Hit tests use window
//! coordinates; overlays draw in the dock view's coordinates.

use super::{
    WorkspaceCanvas,
    node_dock::{NODE_RADIUS, offset},
    window_dock::content_bounds,
};
use crate::native_ui::{
    design::{ActiveCateTheme, in_window},
    worker::Request,
};
use cate_desktop::snap_node_origin;
use cate_model::{
    BROWSER_DEFINITION, CANVAS_DEFINITION, DockId, EDITOR_DEFINITION, EpochId, NodeId, Operation,
    PanelDefinition, PanelId, PlacementTarget, Point, REVIEW_DEFINITION, Rect, SURFACE_DEFINITION,
    TERMINAL_DEFINITION, WindowId,
    canvas::{
        DockDropTarget, DropSource, DropStack, dock_frames, drop_indicator, drop_placement,
        resolve_dock_drop, resolve_window_edge, window_edge_drop,
    },
};
use gpui_kit::{
    AnyElement, Bounds, Context, DisplayId, IntoElement, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, Subscription, Window, component::ActiveTheme, div, prelude::*, px,
};
use std::time::Duration;

#[cfg(test)]
mod phase2_desktop_drag_indicator;
#[cfg(test)]
mod phase4_canvas_drag;

const DRAG_THRESHOLD: f64 = 4.0;
/// Hovering a tab this long during a drag shows it; a canvas tab opens sooner.
const SPRING_DELAY: Duration = Duration::from_millis(600);
const CANVAS_SPRING_DELAY: Duration = Duration::from_millis(250);

/// A drawn stack: its canvas node, dock, panels, window rectangle and the
/// visible part of it.
type DrawnStack = (Option<NodeId>, DockId, Vec<PanelId>, Rect, Option<Rect>);

/// A resolved dock target with the target stack's window rectangle.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct PanelDrop {
    pub stack_rect: Rect,
    /// The canvas scene the stack is drawn in, for clipping its indicator.
    pub clip: Option<Rect>,
    pub target: DockDropTarget,
    pub panels: Vec<PanelId>,
    /// The detached window holding the stack; `None` for the main window,
    /// whose coordinates `stack_rect` uses. A detached stack's rect is local
    /// to its window.
    pub window: Option<WindowId>,
}

#[derive(Debug, Clone, PartialEq)]
enum PanelTarget {
    Dock(PanelDrop),
    /// A new node at this canvas rectangle.
    Canvas(Rect),
    /// The main window has no dock: the panel opens a stack there.
    EmptyMain,
}

pub(super) struct PanelDrag {
    epoch: EpochId,
    panel: PanelId,
    stack: DockId,
    node: Option<NodeId>,
    /// The panel is the only one of a detached window, which a release
    /// outside every window leaves where it is.
    lone_detached: bool,
    /// Press position in screen coordinates on `display`.
    start: gpui_kit::Point<Pixels>,
    display: Option<DisplayId>,
    /// Press offset from the ghost's top-left, in screen points.
    grab: Point,
    /// Size of the node the panel lands in, in canvas units.
    size: (f64, f64),
    snap_to_grid: bool,
    started: bool,
    target: Option<PanelTarget>,
    _activation: Subscription,
}

pub(super) fn definition(kind: cate_model::PanelKind) -> &'static PanelDefinition {
    [
        &TERMINAL_DEFINITION,
        &EDITOR_DEFINITION,
        &BROWSER_DEFINITION,
        &REVIEW_DEFINITION,
        &CANVAS_DEFINITION,
        &SURFACE_DEFINITION,
    ]
    .into_iter()
    .find(|definition| definition.kind == kind)
    .unwrap_or(&SURFACE_DEFINITION)
}

fn rect_of(bounds: Bounds<Pixels>) -> Rect {
    Rect {
        x: f64::from(bounds.origin.x.as_f32()),
        y: f64::from(bounds.origin.y.as_f32()),
        width: f64::from(bounds.size.width.as_f32()),
        height: f64::from(bounds.size.height.as_f32()),
    }
}

fn point_of(position: gpui_kit::Point<Pixels>) -> Point {
    Point {
        x: f64::from(position.x.as_f32()),
        y: f64::from(position.y.as_f32()),
    }
}

fn intersect(a: Rect, b: Rect) -> Option<Rect> {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    let rect = Rect {
        x,
        y,
        width: (a.x + a.width).min(b.x + b.width) - x,
        height: (a.y + a.height).min(b.y + b.height) - y,
    };
    rect.is_valid().then_some(rect)
}

/// `tab_bar`: the drawn height of the tab bar the indicator stays below.
fn dock_drop_indicator_rect(drop: &PanelDrop, tab_bar: f64) -> Option<Rect> {
    // A tab drop shows its slot in the tab bar instead.
    if matches!(drop.target, DockDropTarget::Tab { .. }) || drop.window.is_some() {
        return None;
    }
    let rect = drop_indicator(drop.stack_rect, &drop.target, tab_bar);
    match drop.clip {
        Some(clip) => intersect(rect, clip),
        None => Some(rect),
    }
}

/// The drop that splits the whole `root` dock laid out in `rect`, while
/// `point` lies in one of its edge strips. Moving a dock's only panel to its
/// own edge is no target.
fn edge_drop(
    root: Option<&cate_model::Dock>,
    rect: Rect,
    point: Point,
    panel: &PanelId,
    window: Option<WindowId>,
) -> Option<PanelDrop> {
    let side = resolve_window_edge(point, rect)?;
    let (target, panels) = window_edge_drop(root?, side);
    if panels.len() <= 1 && panels.contains(panel) {
        return None;
    }
    Some(PanelDrop {
        stack_rect: rect,
        clip: None,
        target,
        panels,
        window,
    })
}

fn contains(rect: Rect, point: Point) -> bool {
    point.x >= rect.x
        && point.y >= rect.y
        && point.x <= rect.x + rect.width
        && point.y <= rect.y + rect.height
}

fn detached_dock_drop(
    id: &WindowId,
    dock: Option<&cate_model::Dock>,
    full: Rect,
    position: Point,
    source: DropSource<'_>,
) -> Option<PanelDrop> {
    let dock = dock?;
    if let Some(drop) = edge_drop(Some(dock), full, position, source.panel, Some(id.clone())) {
        return Some(drop);
    }
    let frames = dock_frames(dock, full);
    let stacks: Vec<_> = frames
        .stacks
        .iter()
        .map(|frame| DropStack {
            node: None,
            stack: frame.stack,
            panels: frame.panels,
            rect: frame.rect,
        })
        .collect();
    let (index, target) = resolve_dock_drop(&stacks, position, source)?;
    Some(PanelDrop {
        stack_rect: stacks[index].rect,
        clip: None,
        target,
        panels: stacks[index].panels.to_vec(),
        window: Some(id.clone()),
    })
}

impl WorkspaceCanvas {
    /// A window position in the canvas scene's coordinates.
    pub(super) fn scene_point(&self, position: gpui_kit::Point<Pixels>) -> Point {
        let origin = self.dock_state.scene.get().origin;
        point_of(position - origin)
    }

    /// A window position in the canvas world, from the camera's corner.
    pub(super) fn world_point(&self, position: gpui_kit::Point<Pixels>) -> Point {
        let Point { x, y } = self.scene_point(position);
        Point {
            x: x / self.zoom,
            y: y / self.zoom,
        }
    }

    /// The drawn canvas scene in window coordinates.
    fn scene_window_rect(&self) -> Option<Rect> {
        let scene = rect_of(self.dock_state.scene.get());
        (self.dock_state.canvas_visible && scene.is_valid()).then_some(scene)
    }

    /// A release inside the drawn canvas.
    pub(super) fn in_scene(&self, position: gpui_kit::Point<Pixels>) -> bool {
        self.scene_window_rect()
            .is_some_and(|scene| contains(scene, point_of(position)))
    }

    /// Every drawn stack with its window rectangle, cut to what is visible.
    fn drop_stacks(&self, window: &Window) -> Vec<DrawnStack> {
        let mut out = Vec::new();
        let root = rect_of(self.dock_state.root.get());
        let root_origin = Point {
            x: root.x,
            y: root.y,
        };
        if let Some(frames) = self.window_frames(window) {
            for frame in frames.stacks {
                let rect = Rect {
                    x: frame.rect.x + root_origin.x,
                    y: frame.rect.y + root_origin.y,
                    ..frame.rect
                };
                if rect.is_valid() {
                    out.push((None, frame.stack.clone(), frame.panels.to_vec(), rect, None));
                }
            }
        }
        let (Some(scene), Some(canvas), Some(viewport)) = (
            self.scene_window_rect(),
            self.canvas(),
            self.viewport(window),
        ) else {
            return out;
        };
        for (id, state, layout) in viewport.projected_node_rects(canvas, |_| None) {
            let corner = viewport.canvas_to_screen(Point {
                x: layout.x,
                y: layout.y,
            });
            let Some(corner) = corner else {
                continue;
            };
            let zoom = self.zoom;
            for frame in self.node_frames(state, layout.width, layout.height).stacks {
                let stack = offset(frame.rect, Point { x: 0.0, y: 0.0 });
                let drawn = Rect {
                    x: scene.x + corner.x + stack.x * zoom,
                    y: scene.y + corner.y + stack.y * zoom,
                    width: stack.width * zoom,
                    height: stack.height * zoom,
                };
                if let Some(visible) = intersect(drawn, scene) {
                    out.push((
                        Some(id.clone()),
                        frame.stack.clone(),
                        frame.panels.to_vec(),
                        visible,
                        Some(scene),
                    ));
                }
            }
        }
        out
    }

    /// The dock target under a window position for `panel`, if any.
    pub(super) fn resolve_panel_drop(
        &self,
        window: &Window,
        position: gpui_kit::Point<Pixels>,
        panel: &PanelId,
        stack: &DockId,
        node: Option<&NodeId>,
        whole_node: bool,
    ) -> Option<PanelDrop> {
        // The window's edge strips split its whole dock; a maximized stack
        // hides the rest of it.
        if self.dock_state.maximized.is_none()
            && let Some(drop) = edge_drop(
                self.main_dock(),
                rect_of(self.dock_state.root.get()),
                point_of(position),
                panel,
                None,
            )
        {
            return Some(drop);
        }
        let owned = self.drop_stacks(window);
        let stacks: Vec<_> = owned
            .iter()
            .map(|(node, stack, panels, rect, _)| DropStack {
                node: node.as_ref(),
                stack,
                panels,
                rect: *rect,
            })
            .collect();
        let canvas_panel = self
            .document
            .panels
            .get(panel)
            .is_none_or(|record| !definition(record.kind).can_live_on_canvas);
        let (index, target) = resolve_dock_drop(
            &stacks,
            point_of(position),
            DropSource {
                panel,
                stack,
                node,
                whole_node,
                canvas_panel,
            },
        )?;
        let (_, _, panels, rect, clip) = &owned[index];
        Some(PanelDrop {
            stack_rect: *rect,
            clip: *clip,
            target,
            panels: panels.clone(),
            window: None,
        })
    }

    /// The dock target under a point local to detached window `id`.
    fn resolve_detached_drop(
        &self,
        id: &WindowId,
        position: Point,
        drag: &PanelDrag,
    ) -> Option<PanelDrop> {
        self.document.windows.get(id)?;
        let dock = self.windows.get(id);
        let size = self.dock_state.detached_content.get(id)?.bounds.size;
        let full = Rect {
            x: 0.0,
            y: 0.0,
            width: f64::from(size.width.as_f32()),
            height: f64::from(size.height.as_f32()),
        };
        detached_dock_drop(
            id,
            dock,
            full,
            position,
            DropSource {
                panel: &drag.panel,
                stack: &drag.stack,
                node: None,
                whole_node: false,
                canvas_panel: self
                    .document
                    .panels
                    .get(&drag.panel)
                    .is_none_or(|record| !definition(record.kind).can_live_on_canvas),
            },
        )
    }

    /// The point lies in one of this workspace's windows.
    pub(super) fn over_window(
        &self,
        display: Option<DisplayId>,
        screen: gpui_kit::Point<Pixels>,
    ) -> bool {
        self.dock_state.main_content.contains(display, screen)
            || self
                .dock_state
                .detached_content
                .values()
                .any(|bounds| bounds.contains(display, screen))
    }

    /// Sends the placement of a dock drop; `false` for a no-op.
    pub(super) fn submit_panel_drop(
        &mut self,
        epoch: EpochId,
        panel: &PanelId,
        drop: PanelDrop,
    ) -> bool {
        let Some((new_stack, split)) = fresh_ids() else {
            return false;
        };
        let Some(target) =
            drop_placement(panel, &drop.panels, &drop.target, new_stack.clone(), split)
        else {
            return false;
        };
        let shown = match &target {
            PlacementTarget::Split { .. } => new_stack,
            _ => drop.target.stack().clone(),
        };
        self.active_tabs.insert(shown, panel.clone());
        self.send_move(epoch, panel, target)
    }

    pub(super) fn send_move(
        &mut self,
        epoch: EpochId,
        panel: &PanelId,
        target: PlacementTarget,
    ) -> bool {
        self.layout_send_failed = self
            .requests
            .try_send(Request::DockLayout {
                folder: self.folder.clone(),
                epoch,
                operation: Box::new(Operation::MovePanel {
                    id: panel.clone(),
                    target,
                }),
            })
            .is_err();
        !self.layout_send_failed
    }

    pub(super) fn begin_panel_drag(
        &mut self,
        node: Option<&NodeId>,
        stack: &DockId,
        panel: &PanelId,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.gesture_active() {
            return;
        }
        let Some(epoch) = self.editable_epoch().cloned() else {
            return;
        };
        let Some(record) = self.document.panels.get(panel) else {
            return;
        };
        let zoom = self.zoom;
        let node_rect = node.and_then(|node| Some(self.canvas()?.nodes.get(node)?.rect));
        let (size, grab) = match (node_rect, self.viewport(window)) {
            (Some(rect), Some(viewport)) => {
                let Some(corner) = viewport.canvas_to_screen(Point {
                    x: rect.x,
                    y: rect.y,
                }) else {
                    return;
                };
                let press = self.scene_point(in_window(event.position, window));
                (
                    (rect.width, rect.height),
                    Point {
                        x: (press.x - corner.x).clamp(0.0, rect.width * zoom),
                        y: (press.y - corner.y).clamp(0.0, self.dock_state.bars.node_tabs * zoom),
                    },
                )
            }
            _ => {
                let size = definition(record.kind).drop_size;
                (
                    (size.width, size.height),
                    Point {
                        x: 24.0f64.min(size.width * zoom),
                        y: 12.0,
                    },
                )
            }
        };
        let activation = cx.observe_window_activation(window, |view, window, cx| {
            if !window.is_window_active() {
                view.cancel_node_drag(cx);
            }
        });
        let lone_detached = self.document.windows.iter().any(|(id, record)| {
            *id != WindowId::main() && record.panels == std::slice::from_ref(panel)
        });
        self.panel_drag = Some(PanelDrag {
            epoch,
            panel: panel.clone(),
            stack: stack.clone(),
            node: node.cloned(),
            lone_detached,
            start: screen_point(window, in_window(event.position, window)),
            display: window.display(cx).map(|display| display.id()),
            grab,
            size,
            snap_to_grid: self.snap_to_grid,
            started: false,
            target: None,
            _activation: activation,
        });
        if let Some(node) = node {
            self.select_node(Some(node.clone()));
        }
        self.terminal_focus = None;
        self.focus.focus(window, cx);
        cx.stop_propagation();
    }

    /// The target under a screen point: a detached window's stack, or a
    /// main window stack or canvas.
    fn panel_target(
        &self,
        drag: &PanelDrag,
        screen: gpui_kit::Point<Pixels>,
        snap: bool,
        window: &Window,
    ) -> Option<PanelTarget> {
        // Detached windows usually float above the main window.
        if let Some((id, bounds)) = self
            .dock_state
            .detached_content
            .iter()
            .find(|(_, bounds)| bounds.contains(drag.display, screen))
        {
            return self
                .resolve_detached_drop(id, point_of(screen - bounds.bounds.origin), drag)
                .map(PanelTarget::Dock);
        }
        let main = self.dock_state.main_content;
        if !main.contains(drag.display, screen) {
            return None;
        }
        let position = screen - main.bounds.origin;
        if let Some(drop) = self.resolve_panel_drop(
            window,
            position,
            &drag.panel,
            &drag.stack,
            drag.node.as_ref(),
            false,
        ) {
            return Some(PanelTarget::Dock(drop));
        }
        if self.main_dock().is_none() {
            return Some(PanelTarget::EmptyMain);
        }
        if !self.in_scene(position)
            || self
                .document
                .panels
                .get(&drag.panel)
                .is_none_or(|record| !definition(record.kind).can_live_on_canvas)
        {
            return None;
        }
        let point = self.scene_point(position);
        let origin = self.viewport(window)?.screen_to_canvas(Point {
            x: point.x - drag.grab.x,
            y: point.y - drag.grab.y,
        })?;
        let rect = Rect {
            x: origin.x,
            y: origin.y,
            width: drag.size.0,
            height: drag.size.1,
        };
        let rect = if snap { snap_node_origin(rect)? } else { rect };
        rect.is_valid().then_some(PanelTarget::Canvas(rect))
    }

    /// Returns `false` when no panel drag is running.
    pub(super) fn move_panel_drag(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(drag) = self.panel_drag.as_ref() else {
            return false;
        };
        let screen = screen_point(window, event.position);
        let moved = screen - drag.start;
        if !drag.started
            && f64::from(moved.x.as_f32()).hypot(f64::from(moved.y.as_f32())) < DRAG_THRESHOLD
        {
            return true;
        }
        let target = self.panel_target(
            drag,
            screen,
            drag.snap_to_grid && !event.modifiers.alt,
            window,
        );
        let drag = self.panel_drag.as_mut().expect("panel drag");
        drag.started = true;
        if drag.target != target {
            drag.target = target;
            cx.notify();
        }
        self.spring_tab(screen, window, cx);
        true
    }

    /// Shows a hovered tab after a delay while a panel drag runs.
    fn spring_tab(
        &mut self,
        screen: gpui_kit::Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((dragged, display)) = self
            .panel_drag
            .as_ref()
            .map(|drag| (drag.panel.clone(), drag.display))
        else {
            return;
        };
        let hovered = hovered_tab(&self.dock_state.tabs.borrow(), &dragged, display, screen);
        let Some((stack, panel)) = hovered else {
            self.dock_state.spring = None;
            return;
        };
        let shown = self
            .active_tabs
            .get(&stack)
            .is_some_and(|active| *active == panel);
        if shown
            || self
                .dock_state
                .spring
                .as_ref()
                .is_some_and(|(s, p, _)| *s == stack && *p == panel)
        {
            return;
        }
        let delay = if self
            .document
            .panels
            .get(&panel)
            .is_some_and(|record| record.canvas.is_some())
        {
            CANVAS_SPRING_DELAY
        } else {
            SPRING_DELAY
        };
        let timer = cx.background_executor().timer(delay);
        let (spring_stack, spring_panel) = (stack.clone(), panel.clone());
        let task = cx.spawn_in(window, async move |view, cx| {
            timer.await;
            let _ = view.update(cx, |view, cx| {
                if view.panel_drag.is_some()
                    && view
                        .dock_state
                        .spring
                        .as_ref()
                        .is_some_and(|(s, p, _)| *s == spring_stack && *p == spring_panel)
                {
                    view.dock_state.spring = None;
                    view.show_tab(&spring_stack, &spring_panel);
                    cx.notify();
                }
            });
        });
        self.dock_state.spring = Some((stack, panel, task));
    }

    /// Ends a panel drag released in `window`: drops it on the target under
    /// the pointer, or detaches it into a new window outside every window.
    pub(super) fn finish_panel_drag(
        &mut self,
        event: &MouseUpEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(drag) = self.panel_drag.take() else {
            return false;
        };
        self.dock_state.spring = None;
        let screen = screen_point(window, event.position);
        if drag.started && self.editable_epoch() == Some(&drag.epoch) {
            match self.panel_target(
                &drag,
                screen,
                drag.snap_to_grid && !event.modifiers.alt,
                window,
            ) {
                Some(PanelTarget::Dock(drop)) => {
                    self.submit_panel_drop(drag.epoch, &drag.panel, drop);
                }
                Some(PanelTarget::Canvas(rect)) => {
                    if let Some(canvas) = self.canvas.clone()
                        && let Some((stack, _)) = fresh_ids()
                        && let Some(node) = fresh_node()
                    {
                        let target = PlacementTarget::CanvasNode {
                            canvas,
                            node: node.clone(),
                            stack,
                            rect,
                        };
                        if self.send_move(drag.epoch, &drag.panel, target) {
                            self.select_node(Some(node));
                        }
                    }
                }
                Some(PanelTarget::EmptyMain) => {
                    if let Some((stack, _)) = fresh_ids() {
                        let target = PlacementTarget::window(WindowId::main());
                        if self.send_move(drag.epoch, &drag.panel, target) {
                            self.active_tabs.insert(stack, drag.panel.clone());
                        }
                    }
                }
                None if !self.over_window(drag.display, screen)
                    && !over_another_window(window, drag.display, screen, cx)
                    && !drag.lone_detached =>
                {
                    let grab = gpui_kit::point(px(drag.grab.x as f32), px(drag.grab.y as f32));
                    self.detach_panel(&drag.panel, drag.display, screen - grab, drag.size);
                }
                None => {}
            }
        }
        cx.notify();
        true
    }

    pub(super) fn reconcile_panel_drag(&mut self) {
        if self.panel_drag.as_ref().is_some_and(|drag| {
            self.editable_epoch() != Some(&drag.epoch)
                || !self.document.panels.contains_key(&drag.panel)
        }) {
            self.panel_drag = None;
            self.dock_state.spring = None;
        }
    }

    /// The panel a started drag carries; its tab is hidden meanwhile.
    pub(super) fn dragged_panel(&self) -> Option<&PanelId> {
        self.panel_drag
            .as_ref()
            .filter(|drag| drag.started)
            .map(|drag| &drag.panel)
    }

    fn dock_drop(&self) -> Option<&PanelDrop> {
        let panel = self
            .panel_drag
            .as_ref()
            .and_then(|drag| match drag.target.as_ref()? {
                PanelTarget::Dock(drop) => Some(drop),
                PanelTarget::Canvas(_) | PanelTarget::EmptyMain => None,
            });
        self.node_drag
            .as_ref()
            .and_then(|drag| drag.dock_drop.as_ref())
            .or(panel)
    }

    /// The stack a drag would join as a tab, for its "+ new tab" slot.
    pub(super) fn dock_tab_target(&self) -> Option<&DockId> {
        match &self.dock_drop()?.target {
            DockDropTarget::Tab { stack } => Some(stack),
            DockDropTarget::Split { .. } => None,
        }
    }

    /// The split indicator or landing ghost of the running drag, in the
    /// dock view's coordinates.
    pub(super) fn panel_drop_overlay(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme();
        let blue = cx.cate().app.border_focus;
        // Legacy `--drop-fill` and `--drop-outline`.
        let (fill, edge) = (blue.opacity(0.12), blue.opacity(0.7));
        let (title_bg, title_fg, border) = (theme.tab_bar, theme.foreground, theme.border);
        let root = rect_of(self.dock_state.root.get());
        let local = |rect: Rect| Rect {
            x: rect.x - root.x,
            y: rect.y - root.y,
            ..rect
        };
        if let Some(drop) = self.dock_drop() {
            // A clipped target is on the canvas.
            let zoom = drop.clip.map_or(1.0, |_| self.zoom);
            let rect = dock_drop_indicator_rect(drop, self.dock_state.bars.node_tabs * zoom)?;
            return Some(
                positioned(local(rect))
                    .id("dock-drop-indicator")
                    .rounded(px(6.0))
                    .border_2()
                    .border_color(edge)
                    .bg(fill)
                    .into_any_element(),
            );
        }
        let drag = self.panel_drag.as_ref()?;
        let Some(PanelTarget::Canvas(rect)) = &drag.target else {
            return None;
        };
        let scene = self.scene_window_rect()?;
        let corner = self.viewport_for_overlay()?.canvas_to_screen(Point {
            x: rect.x,
            y: rect.y,
        })?;
        let zoom = self.zoom;
        let ghost = local(Rect {
            x: corner.x + scene.x,
            y: corner.y + scene.y,
            width: rect.width * zoom,
            height: rect.height * zoom,
        });
        let title = self
            .document
            .panels
            .get(&drag.panel)
            .map_or(String::new(), |record| record.title.clone());
        Some(
            positioned(ghost)
                .id("canvas-drop-ghost")
                .flex()
                .flex_col()
                .overflow_hidden()
                .rounded(px(NODE_RADIUS - 1.0))
                .border(px(1.5))
                .border_color(edge)
                .bg(fill)
                .shadow_lg()
                .child(
                    div()
                        .h(px(24.0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .px_2()
                        .text_size(crate::native_ui::design::ui_px(11.0))
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .bg(title_bg)
                        .border_b(crate::native_ui::design::HAIRLINE)
                        .border_color(border)
                        .text_color(title_fg)
                        .child(title),
                )
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(crate::native_ui::design::ui_px(11.0))
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(blue)
                        .child("Drop to place"),
                )
                .into_any_element(),
        )
    }

    /// The split indicator of a drag over detached window `id`.
    pub(super) fn detached_drop_overlay(
        &self,
        id: &WindowId,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let drop = self.dock_drop()?;
        if drop.window.as_ref() != Some(id) || matches!(drop.target, DockDropTarget::Tab { .. }) {
            return None;
        }
        let blue = cx.cate().app.border_focus;
        Some(
            positioned(drop_indicator(
                drop.stack_rect,
                &drop.target,
                self.dock_state.bars.node_tabs,
            ))
            .id("dock-drop-indicator")
            .rounded(px(6.0))
            .border_2()
            .border_color(blue.opacity(0.7))
            .bg(blue.opacity(0.12))
            .into_any_element(),
        )
    }

    fn viewport_for_overlay(&self) -> Option<cate_desktop::CanvasViewport> {
        let scene = rect_of(self.dock_state.scene.get());
        cate_desktop::CanvasViewport::new(self.origin, self.zoom, scene.width, scene.height)
    }
}

/// A position in `window` in screen coordinates.
/// The tab under a dragged panel's pointer, other than its own. Screen
/// points only compare on one display, so a tab of a window on another
/// display never matches.
fn hovered_tab<W>(
    tabs: &[(W, DockId, PanelId, super::window_dock::DisplayBounds)],
    dragged: &PanelId,
    display: Option<DisplayId>,
    screen: gpui_kit::Point<Pixels>,
) -> Option<(DockId, PanelId)> {
    tabs.iter()
        .find(|(_, _, panel, bounds)| panel != dragged && bounds.contains(display, screen))
        .map(|(_, stack, panel, _)| (stack.clone(), panel.clone()))
}

/// Whether the pointer is over another window of this app, where a drop is
/// given up instead of opening a window on top of it.
fn over_another_window(
    window: &Window,
    display: Option<DisplayId>,
    screen: gpui_kit::Point<Pixels>,
    cx: &mut gpui_kit::App,
) -> bool {
    let own = window.window_handle();
    cx.windows()
        .into_iter()
        .filter(|other| *other != own)
        .any(|other| {
            other
                .update(cx, |_, other, cx| {
                    other.display(cx).map(|shown| shown.id()) == display
                        && other.bounds().contains(&screen)
                })
                .unwrap_or(false)
        })
}

pub(super) fn screen_point(
    window: &Window,
    position: gpui_kit::Point<Pixels>,
) -> gpui_kit::Point<Pixels> {
    content_bounds(window).origin + position
}

fn positioned(rect: Rect) -> gpui_kit::Div {
    div()
        .absolute()
        .left(px(rect.x as f32))
        .top(px(rect.y as f32))
        .w(px(rect.width as f32))
        .h(px(rect.height as f32))
}

fn nonce() -> Option<u128> {
    let mut nonce = [0; 16];
    cate_foundation::fill_random(&mut nonce).ok()?;
    Some(u128::from_le_bytes(nonce))
}

pub(super) fn fresh_ids() -> Option<(DockId, DockId)> {
    let suffix = nonce()?;
    Some((
        DockId::new(format!("stack-{suffix:032x}")).ok()?,
        DockId::new(format!("split-{suffix:032x}")).ok()?,
    ))
}

pub(super) fn fresh_node() -> Option<NodeId> {
    NodeId::new(format!("node-{:032x}", nonce()?)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn window_bounds_only_contain_points_on_their_display() {
        use super::super::window_dock::DisplayBounds;
        let bounds = DisplayBounds {
            display: Some(DisplayId::new(1)),
            bounds: Bounds::new(
                gpui_kit::point(px(100.0), px(100.0)),
                gpui_kit::size(px(400.0), px(300.0)),
            ),
        };
        let inside = gpui_kit::point(px(150.0), px(150.0));
        assert!(bounds.contains(Some(DisplayId::new(1)), inside));
        // The same coordinates on another display are another place.
        assert!(!bounds.contains(Some(DisplayId::new(2)), inside));
        assert!(!bounds.contains(None, inside));
        assert!(!bounds.contains(
            Some(DisplayId::new(1)),
            gpui_kit::point(px(50.0), px(150.0))
        ));
    }

    #[test]
    fn hover_to_switch_ignores_tabs_of_windows_on_another_display() {
        use super::super::window_dock::DisplayBounds;
        let at = |display| DisplayBounds {
            display: Some(DisplayId::new(display)),
            bounds: Bounds::new(
                gpui_kit::point(px(100.0), px(10.0)),
                gpui_kit::size(px(120.0), px(24.0)),
            ),
        };
        let (stack, other) = (DockId::new("stack").unwrap(), DockId::new("other").unwrap());
        let (dragged, there, here) = (
            PanelId::new("dragged").unwrap(),
            PanelId::new("there").unwrap(),
            PanelId::new("here").unwrap(),
        );
        // A window on display 2 draws a tab at the same coordinates first.
        let tabs = vec![
            ((), other, there, at(2)),
            ((), stack.clone(), dragged.clone(), at(1)),
            ((), stack.clone(), here.clone(), at(1)),
        ];
        let pointer = gpui_kit::point(px(150.0), px(20.0));
        assert_eq!(
            hovered_tab(&tabs, &dragged, Some(DisplayId::new(1)), pointer),
            Some((stack, here))
        );
        assert_eq!(
            hovered_tab(&tabs[..2], &dragged, Some(DisplayId::new(1)), pointer),
            None
        );
        assert_eq!(
            hovered_tab(&tabs, &dragged, Some(DisplayId::new(3)), pointer),
            None
        );
    }

    #[test]
    fn node_stacks_clip_to_the_drawn_scene() {
        let scene = rect(100.0, 50.0, 400.0, 300.0);
        // A node hanging off the left edge keeps only its visible part.
        assert_eq!(
            intersect(rect(60.0, 80.0, 100.0, 100.0), scene),
            Some(rect(100.0, 80.0, 60.0, 100.0))
        );
        assert_eq!(intersect(rect(0.0, 0.0, 50.0, 50.0), scene), None);
        assert!(contains(scene, Point { x: 100.0, y: 350.0 }));
        assert!(!contains(scene, Point { x: 99.0, y: 60.0 }));
    }

    #[test]
    fn dock_tab_drops_use_each_kinds_drop_size() {
        let terminal = definition(cate_model::PanelKind::Terminal);
        assert_eq!(terminal.kind, cate_model::PanelKind::Terminal);
        assert!(!definition(cate_model::PanelKind::Canvas).can_live_on_canvas);
    }
}
