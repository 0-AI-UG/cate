use super::{WorkspaceCanvas, panel_drag::PanelDrop};
use crate::native_ui::{
    design::in_window,
    layout_session::{CanvasArrangementRequest, CanvasGeometryChange, CanvasSharedResize},
    worker::Request,
};
use cate_desktop::{CanvasViewport, ResizeEdge, SharedBorderResize, snap_node_origin};
use cate_model::{
    CanvasId, CanvasRectChange, Dock, DockId, EpochId, NodeId, PanelId, PanelSize, Point, Rect,
    node_minimum,
};
use gpui_kit::{
    AnyElement, App, Context, CursorStyle, DispatchPhase, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Subscription, Window, canvas, div, point, prelude::*, px,
};
use std::{collections::BTreeMap, rc::Rc};

#[cfg(test)]
mod phase2_desktop_drag_move;

const DRAG_THRESHOLD: f64 = 4.0;

pub(super) struct NodeDrag {
    canvas: CanvasId,
    node: NodeId,
    epoch: EpochId,
    expected: Rect,
    viewport: CanvasViewport,
    start: gpui_kit::Point<Pixels>,
    resize: Option<ResizeDrag>,
    shared: Option<SharedBorderResize>,
    snap_to_grid: bool,
    started: bool,
    replacement: Option<DragPreview>,
    /// The lone panel of a stack node, which can join another stack.
    merge: Option<(PanelId, DockId)>,
    pub(super) dock_drop: Option<PanelDrop>,
    /// Every selected node a group move carries, the anchor included, at
    /// its pressed rect and sorted by node; empty for a lone node.
    group: Vec<CanvasRectChange>,
    _activation: Subscription,
}

#[derive(Clone, Copy)]
struct ResizeDrag {
    edge: ResizeEdge,
    minimum: PanelSize,
    anchor: gpui_kit::Point<Pixels>,
}

#[derive(PartialEq)]
enum DragPreview {
    Single(Rect),
    Shared(Vec<Rect>),
}

impl NodeDrag {
    fn target(&mut self, to: gpui_kit::Point<Pixels>, snap: bool) -> Option<DragPreview> {
        let delta = to - self.resize.map_or(self.start, |resize| resize.anchor);
        let delta = Point {
            x: f64::from(delta.x.as_f32()),
            y: f64::from(delta.y.as_f32()),
        };
        let delta = self
            .resize
            .map_or(delta, |resize| resize.edge.constrain_delta(delta));
        if !self.started && delta.x.hypot(delta.y) < DRAG_THRESHOLD {
            return None;
        }
        self.started = true;
        let preview = if let Some(shared) = &self.shared {
            DragPreview::Shared(self.viewport.resize_shared_border(shared, delta, snap)?)
        } else {
            DragPreview::Single(match self.resize {
                Some(resize) if snap => self.viewport.resize_node_to_grid(
                    self.expected,
                    delta,
                    resize.edge,
                    resize.minimum,
                ),
                Some(resize) => {
                    self.viewport
                        .resize_node(self.expected, delta, resize.edge, resize.minimum)
                }
                None if snap => self
                    .viewport
                    .translate_node(self.expected, delta)
                    .and_then(snap_node_origin),
                None => self.viewport.translate_node(self.expected, delta),
            }?)
        };
        let rect = match &preview {
            DragPreview::Single(rect) => *rect,
            DragPreview::Shared(rects) => rects[0],
        };
        if !snap && let Some(resize) = self.resize.as_mut() {
            let applied = self
                .viewport
                .resize_edge_delta(self.expected, rect, resize.edge);
            resize.anchor = to - point(px(applied.x as f32), px(applied.y as f32));
        }
        (rect != self.expected).then_some(preview)
    }

    fn request(self, folder: cate_desktop::DesktopWorkspace, replacement: DragPreview) -> Request {
        if let DragPreview::Single(rect) = &replacement
            && !self.group.is_empty()
        {
            return Request::ArrangeCanvas {
                folder,
                request: Box::new(CanvasArrangementRequest {
                    epoch: self.epoch.clone(),
                    canvas: self.canvas.clone(),
                    entire_canvas: false,
                    changes: group_changes(&self, *rect),
                }),
            };
        }
        match replacement {
            DragPreview::Single(replacement) => Request::EditCanvasGeometry {
                folder,
                change: Box::new(CanvasGeometryChange {
                    epoch: self.epoch,
                    canvas: self.canvas,
                    node: self.node,
                    expected: self.expected,
                    replacement,
                    resize: self
                        .resize
                        .map(|resize| (resize.edge.anchors(), resize.minimum)),
                }),
            },
            DragPreview::Shared(rects) => {
                let shared = self.shared.expect("shared drag preview");
                let changes = shared
                    .members()
                    .iter()
                    .zip(rects)
                    .map(|(member, replacement)| CanvasRectChange {
                        node: member.node.clone(),
                        expected: member.rect,
                        replacement,
                        minimum: member.minimum,
                    })
                    .collect();
                Request::ResizeSharedBorder {
                    folder,
                    change: Box::new(CanvasSharedResize {
                        epoch: self.epoch,
                        canvas: self.canvas,
                        node: self.node,
                        side: shared.side(),
                        changes,
                    }),
                }
            }
        }
    }
}

/// Every moved node's change, sorted by node: the group moves by the
/// anchor's offset.
fn group_changes(drag: &NodeDrag, anchor: Rect) -> Vec<CanvasRectChange> {
    moved_group(&drag.group, drag.expected, anchor)
}

fn moved_group(group: &[CanvasRectChange], from: Rect, to: Rect) -> Vec<CanvasRectChange> {
    let (dx, dy) = (to.x - from.x, to.y - from.y);
    group
        .iter()
        .map(|member| CanvasRectChange {
            replacement: Rect {
                x: member.expected.x + dx,
                y: member.expected.y + dy,
                ..member.expected
            },
            ..member.clone()
        })
        .collect()
}

impl WorkspaceCanvas {
    /// Whether a press on `node` leaves the selection: the user works in it
    /// already, or it moves with the other selected nodes.
    fn works_in(&self, node: &NodeId) -> bool {
        self.selection.contains(node)
            && (self.selection_size() > 1 || !self.dock_state.only_selected)
    }

    pub(super) fn begin_node_drag(
        &mut self,
        node: &NodeId,
        edge: Option<ResizeEdge>,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.gesture_active() || (edge.is_none() && event.modifiers.shift) {
            return;
        }
        // Selected with items, they all move together.
        if edge.is_none()
            && self.selection.contains(node)
            && self.selection_size() > self.selection.len()
            && !self.node_locked(node)
        {
            self.terminal_focus = None;
            self.focus.focus(window, cx);
            self.press_selection(node, event, window, cx);
            cx.stop_propagation();
            return;
        }
        // A node locked on this client only takes the selection.
        if self.node_locked(node) {
            if edge.is_none() {
                if !self.works_in(node) {
                    self.go_to_node(node);
                }
                self.terminal_focus = None;
                self.focus.focus(window, cx);
                cx.stop_propagation();
                cx.notify();
            }
            return;
        }
        let Some(epoch) = self.editable_epoch().cloned() else {
            return;
        };
        let Some(canvas) = self.canvas.clone() else {
            return;
        };
        let Some(model) = self.canvas() else {
            return;
        };
        let Some(state) = model.nodes.get(node) else {
            return;
        };
        let Some(viewport) = self.viewport(window) else {
            return;
        };
        let expected = state.rect;
        // Locked neighbors keep their border.
        let shared = edge
            .and_then(|edge| SharedBorderResize::new(&self.document, model, node, edge))
            .and_then(|shared| shared.without(|neighbor| self.node_locked(neighbor)));
        // A press on one of several selected nodes moves them together, only
        // on their own canvas.
        let group: Vec<_> =
            if edge.is_none() && self.selection.len() > 1 && self.selection.contains(node) {
                self.selection
                    .iter()
                    .filter(|member| *member == node || !self.node_locked(member))
                    .filter_map(|member| {
                        let state = model.nodes.get(member)?;
                        Some(CanvasRectChange {
                            node: member.clone(),
                            expected: state.rect,
                            replacement: state.rect,
                            minimum: node_minimum(&self.document.panels, &state.dock),
                        })
                    })
                    .collect()
            } else {
                Vec::new()
            };
        let merge = match &state.dock {
            Dock::Stack { id, panels }
                if group.is_empty() && edge.is_none() && panels.len() == 1 =>
            {
                Some((panels[0].clone(), id.clone()))
            }
            _ => None,
        };
        let resize = edge.map(|edge| ResizeDrag {
            edge,
            minimum: node_minimum(&self.document.panels, &state.dock),
            anchor: in_window(event.position, window),
        });
        let activation = cx.observe_window_activation(window, |view, window, cx| {
            if !window.is_window_active() {
                view.leave_node_drag(cx);
            }
        });
        self.node_drag = Some(NodeDrag {
            canvas,
            node: node.clone(),
            epoch,
            expected,
            viewport,
            start: in_window(event.position, window),
            resize,
            shared,
            snap_to_grid: self.snap_to_grid,
            started: false,
            replacement: None,
            merge,
            dock_drop: None,
            group,
            _activation: activation,
        });
        if !self.works_in(node) {
            self.go_to_node(node);
        }
        self.terminal_focus = None;
        self.focus.focus(window, cx);
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn reconcile_node_drag(&mut self) {
        if self.node_drag.as_ref().is_some_and(|drag| {
            self.canvas.as_ref() != Some(&drag.canvas)
                || self.editable_epoch() != Some(&drag.epoch)
                || self.canvas().is_none_or(|canvas| {
                    drag.shared
                        .as_ref()
                        .is_some_and(|shared| !shared.matches(&self.document, canvas))
                        || canvas.nodes.get(&drag.node).is_none_or(|node| {
                            drag.resize.is_some_and(|resize| {
                                node_minimum(&self.document.panels, &node.dock) != resize.minimum
                            })
                        })
                })
        }) {
            self.node_drag = None;
        }
    }

    /// A node, item, panel or divider drag holds the pointer.
    pub(super) fn gesture_active(&self) -> bool {
        self.node_drag.is_some()
            || self.panel_drag.is_some()
            || self.split_drag.is_some()
            || self.dock_state.items.held()
            || self.skill_dragged()
    }

    /// Cancels whichever drag is running.
    /// A lone-panel node released outside every window detaches into a new
    /// window there, like a dragged tab; a group never leaves its canvas.
    fn detach_dragged_node(
        &mut self,
        event: &MouseUpEvent,
        window: &Window,
        cx: &Context<Self>,
    ) -> bool {
        let Some(drag) = self.node_drag.as_ref() else {
            return false;
        };
        let Some((panel, _)) = drag.merge.as_ref() else {
            return false;
        };
        let screen = super::panel_drag::screen_point(window, event.position);
        let display = window.display(cx).map(|display| display.id());
        if !drag.started
            || drag.resize.is_some()
            || self.over_window(display, screen)
            || self.editable_epoch() != Some(&drag.epoch)
        {
            return false;
        }
        let (panel, size) = (panel.clone(), (drag.expected.width, drag.expected.height));
        let grab = gpui_kit::point(px(24.0), px(12.0));
        self.detach_panel(&panel, display, screen - grab, size)
    }

    /// The window lost focus: a resize keeps the size it last showed, as
    /// legacy does; a move is given up.
    fn leave_node_drag(&mut self, cx: &mut Context<Self>) {
        let current = self.editable_epoch().cloned();
        if let Some(mut drag) = self
            .node_drag
            .take_if(|drag| drag.resize.is_some() && current.as_ref() == Some(&drag.epoch))
            && let Some(replacement) = drag.replacement.take()
        {
            self.layout_send_failed = self
                .requests
                .try_send(drag.request(self.folder.clone(), replacement))
                .is_err();
            cx.notify();
        }
        self.cancel_node_drag(cx);
    }

    pub(super) fn cancel_node_drag(&mut self, cx: &mut Context<Self>) -> bool {
        self.dock_state.spring = None;
        let panel = self.panel_drag.take().is_some();
        let split = self.split_drag.take().is_some();
        let items = self.dock_state.items.let_go();
        if self.node_drag.take().is_none() && !panel && !split && !items {
            return false;
        }
        cx.notify();
        true
    }

    /// The one node a running drag moves by itself, and where it would land.
    /// It shows as a ghost there, as legacy hides the node meanwhile.
    pub(super) fn lone_node_move(&self) -> Option<(&NodeId, Rect)> {
        let drag = self.node_drag.as_ref()?;
        match &drag.replacement {
            Some(DragPreview::Single(rect))
                if drag.started && drag.resize.is_none() && drag.group.is_empty() =>
            {
                Some((&drag.node, *rect))
            }
            _ => None,
        }
    }

    pub(super) fn preview_node_rects(&self) -> BTreeMap<&NodeId, Rect> {
        let Some(canvas) = self.canvas() else {
            return BTreeMap::new();
        };
        if let Some((carried, by)) = self.dock_state.items.moves() {
            let nodes = canvas.nodes.iter();
            let carried = nodes.filter(|(id, _)| carried.nodes.contains(*id));
            return carried
                .map(|(id, node)| (id, node.rect.moved(by)))
                .collect();
        }
        let Some(drag) = self.node_drag.as_ref() else {
            return BTreeMap::new();
        };
        match &drag.replacement {
            Some(DragPreview::Single(replacement)) if !drag.group.is_empty() => {
                group_changes(drag, *replacement)
                    .into_iter()
                    .filter_map(|change| {
                        let (node, _) = canvas.nodes.get_key_value(&change.node)?;
                        Some((node, change.replacement))
                    })
                    .collect()
            }
            Some(DragPreview::Single(replacement)) => canvas
                .nodes
                .get(&drag.node)
                .map(|node| {
                    (
                        &drag.node,
                        node.rect.resize_matching(
                            drag.expected,
                            *replacement,
                            drag.resize
                                .map_or_else(Default::default, |resize| resize.edge.anchors()),
                        ),
                    )
                })
                .into_iter()
                .collect(),
            Some(DragPreview::Shared(rects)) => drag
                .shared
                .as_ref()
                .expect("shared drag preview")
                .members()
                .iter()
                .zip(rects)
                .filter_map(|(member, replacement)| {
                    let current = canvas.nodes.get(&member.node)?.rect;
                    Some((
                        &member.node,
                        current.resize_matching(member.rect, *replacement, member.edge.anchors()),
                    ))
                })
                .collect(),
            None => BTreeMap::new(),
        }
    }

    pub(super) fn move_node_drag(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A dragged skill follows the pointer itself.
        if !self.gesture_active() || self.skill_dragged() {
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            self.cancel_node_drag(cx);
            return;
        }
        cx.stop_propagation();
        if self.move_item_gesture(event, window, cx) || self.move_panel_drag(event, window, cx) {
            return;
        }
        if self.split_drag.is_some() {
            self.move_split_drag(event, cx);
            return;
        }
        let dock_drop = self.node_drag.as_ref().and_then(|drag| {
            let (panel, stack) = drag.merge.as_ref()?;
            self.resolve_panel_drop(window, event.position, panel, stack, Some(&drag.node), true)
        });
        if let Some(drag) = &mut self.node_drag {
            let mut replacement = drag.target(
                event.position,
                drag.snap_to_grid && drag.resize.is_none() && !event.modifiers.alt,
            );
            if dock_drop.is_some() {
                replacement = None;
            }
            if drag.replacement != replacement || drag.dock_drop != dock_drop {
                drag.replacement = replacement;
                drag.dock_drop = dock_drop;
                cx.notify();
            }
        }
    }

    pub(super) fn finish_node_drag(
        &mut self,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.button != MouseButton::Left {
            return;
        }
        if self.finish_item_gesture(!event.modifiers.alt, window, cx)
            || self.finish_panel_drag(event, window, cx)
        {
            cx.stop_propagation();
            return;
        }
        if self.split_drag.is_some() {
            self.finish_split_drag(cx);
            cx.stop_propagation();
            return;
        }
        let Some(mut drag) = self.node_drag.take() else {
            return;
        };
        if let Some(drop) = drag.dock_drop.take() {
            if self.canvas.as_ref() == Some(&drag.canvas)
                && self.editable_epoch() == Some(&drag.epoch)
                && let Some((panel, _)) = drag.merge.take()
            {
                self.submit_panel_drop(drag.epoch.clone(), &panel, drop);
            }
        } else if self.canvas.as_ref() == Some(&drag.canvas)
            && self.editable_epoch() == Some(&drag.epoch)
            && self.in_scene(event.position)
            && let Some(replacement) =
                drag.target(event.position, drag.snap_to_grid && !event.modifiers.alt)
        {
            self.layout_send_failed = self
                .requests
                .try_send(drag.request(self.folder.clone(), replacement))
                .is_err();
        }
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn node_drag_overlay(&self) -> Option<AnyElement> {
        if !self.gesture_active() {
            return None;
        }
        let cursor = match (&self.node_drag, &self.split_drag) {
            (Some(drag), _) => drag
                .resize
                .map_or(CursorStyle::ClosedHand, |resize| resize_cursor(resize.edge)),
            (None, Some(split)) => match split.axis() {
                cate_model::Axis::Horizontal => CursorStyle::ResizeLeftRight,
                cate_model::Axis::Vertical => CursorStyle::ResizeUpDown,
            },
            (None, None) => match self.dock_state.items.resizes() {
                Some(edge) => resize_cursor(edge),
                None => CursorStyle::ClosedHand,
            },
        };
        Some(
            div()
                .id("canvas-node-drag-capture")
                .absolute()
                .inset_0()
                .occlude()
                .cursor(cursor)
                .into_any_element(),
        )
    }

    pub(super) fn node_drag_capture(&self, cx: &Context<Self>) -> AnyElement {
        let move_pointer = cx.listener(Self::move_node_drag);
        let release_pointer = cx.listener(Self::finish_node_drag);
        let cancel_pointer = cx.listener(|view, event: &MouseUpEvent, window, cx| {
            // A tab released outside the dock may land in a detached window
            // or detach into its own.
            let dropped = view.finish_panel_drag(event, window, cx);
            let detached = !dropped && view.detach_dragged_node(event, window, cx);
            if view.cancel_node_drag(cx) || dropped || detached {
                cx.stop_propagation();
            }
        });
        let root = std::rc::Rc::clone(&self.dock_state.root);
        canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                if root.replace(bounds) != bounds {
                    // A window that draws ignores a refresh.
                    window.on_next_frame(|window, _| window.refresh());
                }
                let bounds = bounds.intersect(&window.content_mask().bounds);
                // Keep capture installed in the mouse-down frame and use actual
                // bounds, independent of occlusion and keyboard input modality.
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                        if bounds.contains(&event.position) {
                            release_pointer(event, window, cx);
                        } else {
                            cancel_pointer(event, window, cx);
                        }
                    }
                });
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture {
                        move_pointer(event, window, cx);
                    }
                });
            },
        )
        .absolute()
        .inset_0()
        .into_any_element()
    }

    pub(super) fn node_resize_handles(
        &self,
        id: &NodeId,
        rect: Rect,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        if self.editable_epoch().is_none() || self.node_locked(id) {
            return Vec::new();
        }
        let node = id.clone();
        resize_handles(
            &format!("resize-node-{}", id.as_str()),
            rect,
            cx.listener(
                move |view, (edge, event): &(ResizeEdge, MouseDownEvent), window, cx| {
                    view.begin_node_drag(&node, Some(*edge), event, window, cx);
                },
            ),
            cx,
        )
    }
}

const RESIZE_BAND: f32 = 8.0;
const RESIZE_CORNER: f32 = 16.0;

/// The edges and corners around what is at `rect`, which `press` resizes.
pub(super) fn resize_handles(
    id: &str,
    rect: Rect,
    press: impl Fn(&(ResizeEdge, MouseDownEvent), &mut Window, &mut App) + 'static,
    _: &App,
) -> Vec<AnyElement> {
    use ResizeEdge::*;
    let press = Rc::new(press);
    // Legacy `NodeResizeOverlay`: a band outside the border, so that the
    // inside, a scrollbar at its edge included, never resizes.
    let band = px(RESIZE_BAND);
    let out = -band;
    let inset = px((rect.width.min(rect.height) as f32 / 3.0).min(RESIZE_CORNER));
    let corner = inset + band;
    [
        ("top", Top),
        ("right", Right),
        ("bottom", Bottom),
        ("left", Left),
        ("top-left", TopLeft),
        ("top-right", TopRight),
        ("bottom-left", BottomLeft),
        ("bottom-right", BottomRight),
    ]
    .into_iter()
    .map(|(name, edge)| {
        let press = Rc::clone(&press);
        let handle = div()
            .id(format!("{id}-{name}"))
            .absolute()
            .cursor(resize_cursor(edge))
            .occlude()
            .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                press(&(edge, event.clone()), window, cx)
            });
        match edge {
            Top => handle.top(out).left(inset).right(inset).h(band),
            Right => handle.right(out).top(inset).bottom(inset).w(band),
            Bottom => handle.bottom(out).left(inset).right(inset).h(band),
            Left => handle.left(out).top(inset).bottom(inset).w(band),
            TopLeft => handle.top(out).left(out).size(corner),
            TopRight => handle.top(out).right(out).size(corner),
            BottomLeft => handle.bottom(out).left(out).size(corner),
            BottomRight => handle.bottom(out).right(out).size(corner),
        }
        .into_any_element()
    })
    .collect()
}

fn resize_cursor(edge: ResizeEdge) -> CursorStyle {
    use ResizeEdge::*;
    match edge {
        Left | Right => CursorStyle::ResizeLeftRight,
        Top | Bottom => CursorStyle::ResizeUpDown,
        TopLeft | BottomRight => CursorStyle::ResizeUpLeftDownRight,
        TopRight | BottomLeft => CursorStyle::ResizeUpRightDownLeft,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64) -> Rect {
        Rect {
            x,
            y,
            width: 300.0,
            height: 200.0,
        }
    }

    fn member(node: &str, at: Rect) -> CanvasRectChange {
        CanvasRectChange {
            node: NodeId::new(node.to_owned()).expect("node id"),
            expected: at,
            replacement: at,
            minimum: PanelSize {
                width: 100.0,
                height: 80.0,
            },
        }
    }

    #[test]
    fn a_group_moves_every_selected_node_by_the_anchor_offset() {
        let group = [member("a", rect(0.0, 0.0)), member("b", rect(500.0, 40.0))];
        let moved = moved_group(&group, rect(500.0, 40.0), rect(520.0, 10.0));
        assert_eq!(moved[0].expected, rect(0.0, 0.0));
        assert_eq!(moved[0].replacement, rect(20.0, -30.0));
        assert_eq!(moved[1].replacement, rect(520.0, 10.0));
        assert!(moved.windows(2).all(|pair| pair[0].node < pair[1].node));
    }

    pub(super) fn single_node_drag() -> NodeDrag {
        NodeDrag {
            canvas: CanvasId::new("canvas").unwrap(),
            node: NodeId::new("a").unwrap(),
            epoch: EpochId::new("fixture-epoch").unwrap(),
            expected: rect(100.0, 100.0),
            viewport: CanvasViewport::new(Point { x: 0.0, y: 0.0 }, 2.0, 800.0, 600.0).unwrap(),
            start: point(px(200.0), px(200.0)),
            resize: None,
            shared: None,
            snap_to_grid: false,
            started: false,
            replacement: None,
            merge: None,
            dock_drop: None,
            group: Vec::new(),
            _activation: Subscription::new(|| {}),
        }
    }

    #[test]
    fn a_canvas_drag_previews_the_same_panel_without_moving_its_document_node() {
        use cate_model::{Canvas, CanvasNode, Dock};

        let mut drag = single_node_drag();
        let panel = PanelId::new("shown-panel").unwrap();
        let original = CanvasNode {
            creation: 0,
            rect: drag.expected,
            dock: Dock::Stack {
                id: DockId::new("source-stack").unwrap(),
                panels: vec![panel],
            },
        };
        let canvas = Canvas {
            nodes: [(drag.node.clone(), original.clone())].into(),
            ..Default::default()
        };
        let pointer = drag.start + point(px(160.0), px(120.0));
        let Some(DragPreview::Single(preview)) = drag.target(pointer, false) else {
            panic!("a moved pointer must preview the source node");
        };
        let [(id, node, shown)] = drag
            .viewport
            .projected_node_rects(&canvas, |id| (id == &drag.node).then_some(preview))
            .collect::<Vec<_>>()[..]
        else {
            panic!("the preview must keep one projected node");
        };
        assert_eq!(id, &drag.node);
        assert_eq!(node, &original);
        assert_eq!(shown, rect(180.0, 160.0));
        assert_eq!(canvas.nodes[&drag.node], original);
    }

    #[test]
    fn successive_move_previews_commit_only_the_final_guarded_rect() {
        let mut drag = single_node_drag();
        let initial = drag.expected;
        let Some(DragPreview::Single(first)) = drag.target(point(px(220.0), px(220.0)), false)
        else {
            panic!("first move preview");
        };
        assert_eq!(first, rect(110.0, 110.0));
        let folder = cate_desktop::DesktopWorkspace::Direct {
            scope: [1; 32],
            workspace: None,
        };
        let preview = drag.target(point(px(240.0), px(260.0)), false).unwrap();
        let Request::EditCanvasGeometry {
            folder: actual,
            change,
        } = drag.request(folder.clone(), preview)
        else {
            panic!("one move request");
        };
        assert_eq!(actual, folder);
        assert_eq!(change.canvas.as_str(), "canvas");
        assert_eq!(change.node.as_str(), "a");
        assert_eq!(change.expected, initial);
        assert_eq!(change.replacement, rect(120.0, 130.0));
        assert!(change.resize.is_none());
    }

    #[test]
    fn a_drag_released_at_its_start_has_no_commit_target() {
        let mut drag = single_node_drag();
        let start = drag.start;
        assert!(drag.target(start, false).is_none());
        assert!(drag.target(point(px(240.0), px(260.0)), false).is_some());
        assert!(drag.target(start, false).is_none());
    }
}
