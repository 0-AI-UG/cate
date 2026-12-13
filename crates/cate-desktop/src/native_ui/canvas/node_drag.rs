use super::{WorkspaceCanvas, panel_drag::PanelDrop};
use crate::native_ui::{
    layout_session::{CanvasArrangementRequest, CanvasGeometryChange, CanvasSharedResize},
    worker::Request,
};
use cate_desktop::{CanvasViewport, ResizeEdge, SharedBorderResize, snap_node_origin};
use cate_model::{
    CanvasId, CanvasRectChange, Dock, DockId, EpochId, NodeId, PanelId, PanelSize, Point, Rect,
    node_minimum,
};
use gpui_kit::{
    AnyElement, Context, CursorStyle, DispatchPhase, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Subscription, Window, canvas, component::ActiveTheme,
    div, point, prelude::*, px,
};
use std::collections::BTreeMap;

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
    /// Pressed on the body of an unfocused node: a release in place gives its
    /// panel the keyboard.
    activates: bool,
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
    /// The node, its only panel, that panel's stack and where the press was,
    /// for a started move of a lone-panel node.
    pub(super) fn lone_panel(&self) -> Option<(NodeId, PanelId, DockId, gpui_kit::Point<Pixels>)> {
        let (panel, stack) = self.merge.as_ref().filter(|_| self.started)?;
        Some((self.node.clone(), panel.clone(), stack.clone(), self.start))
    }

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
            && (self.selection.len() > 1 || !self.dock_state.only_selected)
    }

    /// A press on the body of a node that is not the active one (legacy
    /// `data-unfocused-overlay`). The content never sees it.
    pub(super) fn press_unfocused(
        &mut self,
        node: &NodeId,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.button != MouseButton::Left {
            return;
        }
        cx.stop_propagation();
        if event.modifiers.shift {
            if !self.selection.remove(node) {
                self.selection.insert(node.clone());
            }
            self.dock_state.only_selected = true;
            self.terminal_focus = None;
            self.focus.focus(window, cx);
            cx.notify();
            return;
        }
        self.begin_node_drag(node, None, event, window, cx);
        match &mut self.node_drag {
            Some(drag) => drag.activates = true,
            // Locked, or a read-only workspace.
            None => {
                self.go_to_node(node);
                self.activate_node(node, window, cx);
                cx.notify();
            }
        }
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
            .filter(|shared| {
                !shared
                    .members()
                    .iter()
                    .any(|member| self.node_locked(&member.node))
            });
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
            anchor: event.position,
        });
        let activation = cx.observe_window_activation(window, |view, window, cx| {
            if !window.is_window_active() {
                view.cancel_node_drag(cx);
            }
        });
        self.node_drag = Some(NodeDrag {
            canvas,
            node: node.clone(),
            epoch,
            expected,
            viewport,
            start: event.position,
            resize,
            shared,
            snap_to_grid: self.snap_to_grid,
            started: false,
            activates: false,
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

    /// A node, panel or divider drag holds the pointer.
    pub(super) fn gesture_active(&self) -> bool {
        self.node_drag.is_some() || self.panel_drag.is_some() || self.split_drag.is_some()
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

    pub(super) fn cancel_node_drag(&mut self, cx: &mut Context<Self>) -> bool {
        self.dock_state.spring = None;
        let panel = self.panel_drag.take().is_some();
        let split = self.split_drag.take().is_some();
        if self.node_drag.take().is_none() && !panel && !split {
            return false;
        }
        cx.notify();
        true
    }

    pub(super) fn preview_node_rects(&self) -> BTreeMap<&NodeId, Rect> {
        let Some(canvas) = self.canvas() else {
            return BTreeMap::new();
        };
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
        if !self.gesture_active() {
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            self.cancel_node_drag(cx);
            return;
        }
        cx.stop_propagation();
        if self.move_panel_drag(event, window, cx) {
            return;
        }
        if self.split_drag.is_some() {
            self.move_split_drag(event, cx);
            return;
        }
        if self.node_drag_to_panel(event, window, cx) {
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

    fn finish_node_drag(
        &mut self,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.button != MouseButton::Left {
            return;
        }
        if self.finish_panel_drag(event, window, cx) {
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
        let pressed = (drag.activates && !drag.started).then(|| drag.node.clone());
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
        if let Some(node) = pressed {
            // One of several selected nodes becomes the only one.
            self.go_to_node(&node);
            self.activate_node(&node, window, cx);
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
            (None, None) => CursorStyle::ClosedHand,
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
                    window.refresh();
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
        screen: Rect,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        if self.editable_epoch().is_none() || self.node_locked(id) {
            return Vec::new();
        }
        use ResizeEdge::*;
        let corner_side = (screen.width.min(screen.height) as f32 / 3.0).min(13.0);
        let border = px(corner_side.min(5.0));
        let corner = px(corner_side);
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
            let node = id.clone();
            let handle = div()
                .id(format!("resize-node-{}-{name}", id.as_str()))
                .absolute()
                .cursor(resize_cursor(edge))
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, event, window, cx| {
                        view.begin_node_drag(&node, Some(edge), event, window, cx);
                    }),
                );
            match edge {
                Top => handle.top_0().left(corner).right(corner).h(border),
                Right => handle.right_0().top(corner).bottom(corner).w(border),
                Bottom => handle.bottom_0().left(corner).right(corner).h(border),
                Left => handle.left_0().top(corner).bottom(corner).w(border),
                // Like legacy, the top corners stay off the tab bar: a full
                // corner square there hid the centre of its rightmost control
                // (Lock) and first tab from presses.
                TopLeft => handle.top_0().left_0().w(corner).h(border),
                TopRight => handle.top_0().right_0().w(corner).h(border),
                BottomLeft => handle.bottom_0().left_0().size(corner),
                BottomRight => handle.bottom_0().right_0().size(corner).child(
                    div()
                        .absolute()
                        .right(px(corner_side * 0.15))
                        .bottom(px(corner_side * 0.15))
                        .size(px(corner_side * 0.45))
                        .border_r_1()
                        .border_b_1()
                        .border_color(cx.theme().muted_foreground),
                ),
            }
            .into_any_element()
        })
        .collect()
    }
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
            activates: false,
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
        let folder = cate_desktop::DesktopWorkspace::Direct { scope: [1; 32] };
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
