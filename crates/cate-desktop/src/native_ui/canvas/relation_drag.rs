//! A connection dragged from the port of the focused canvas panel (legacy
//! PanelRelationHandle): a curve follows the pointer, and the panel it would
//! connect to is outlined. Dropped there it joins the sides that face each
//! other. Released in place it lists the panels instead.

use super::WorkspaceCanvas;
use crate::native_ui::design::ActiveCateTheme;
use cate_desktop::{CanvasViewport, facing_side, takes_connection};
use cate_model::{CanvasId, EpochId, NodeId, PanelId, Point, Rect};
use gpui_kit::{
    AnyElement, Bounds, Context, CursorStyle, DispatchPhase, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PathBuilder, Pixels, Subscription, Window, canvas, div, point,
    prelude::*, px,
};

/// How far the pointer goes, in points, before a press becomes a drag.
const THRESHOLD: f64 = 4.0;

pub(super) struct RelationDrag {
    epoch: EpochId,
    canvas: CanvasId,
    node: NodeId,
    panel: PanelId,
    /// The pressed port in the window.
    port: Bounds<Pixels>,
    pressed: gpui_kit::Point<Pixels>,
    pointer: gpui_kit::Point<Pixels>,
    moved: bool,
    target: Option<(NodeId, PanelId)>,
    _activation: Subscription,
    _escape: Subscription,
}

impl RelationDrag {
    fn follow(&mut self, pointer: gpui_kit::Point<Pixels>) {
        let way = pointer - self.pressed;
        self.moved |= f64::from(way.x.as_f32()).hypot(f64::from(way.y.as_f32())) > THRESHOLD;
        self.pointer = pointer;
    }
}

impl WorkspaceCanvas {
    pub(super) fn begin_relation_drag(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The canvas keeps the keyboard.
        window.prevent_default();
        cx.stop_propagation();
        let Some((node, panel)) = self.relation_source() else {
            return;
        };
        let (Some(epoch), Some(canvas), Some(port)) = (
            self.editable_epoch().cloned(),
            self.canvas.clone(),
            self.port_bounds(&node, window),
        ) else {
            return;
        };
        let activation = cx.observe_window_activation(window, |view, window, cx| {
            if !window.is_window_active() {
                view.cancel_relation_drag(cx);
            }
        });
        // Whatever has the keyboard, Escape takes the connection back.
        let view = cx.entity().downgrade();
        let escape = cx.intercept_keystrokes(move |event, _, cx| {
            if event.keystroke.key == "escape" {
                let _ = view.update(cx, |view, cx| view.cancel_relation_drag(cx));
                cx.stop_propagation();
            }
        });
        self.stop_camera();
        self.show_port(None, cx);
        self.dock_state.relation_drag = Some(RelationDrag {
            epoch,
            canvas,
            node,
            panel,
            port,
            pressed: event.position,
            pointer: event.position,
            moved: false,
            target: None,
            _activation: activation,
            _escape: escape,
        });
        cx.notify();
    }

    pub(super) fn cancel_relation_drag(&mut self, cx: &mut Context<Self>) -> bool {
        let dragged = self.dock_state.relation_drag.take().is_some();
        if dragged {
            cx.notify();
        }
        dragged
    }

    /// The node a dragged connection would end on.
    pub(super) fn relation_drop_target(&self) -> Option<&NodeId> {
        let drag = self.dock_state.relation_drag.as_ref()?;
        drag.target.as_ref().map(|(node, _)| node)
    }

    fn move_relation_drag(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(mut drag) = self.dock_state.relation_drag.take() else {
            return;
        };
        cx.stop_propagation();
        if event.pressed_button != Some(MouseButton::Left) || !self.still_dragged(&drag) {
            cx.notify();
            return;
        }
        drag.follow(event.position);
        if drag.moved {
            drag.target = self.relation_target_at(&drag, window);
            cx.notify();
        }
        self.dock_state.relation_drag = Some(drag);
    }

    fn finish_relation_drag(
        &mut self,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(mut drag) = self.dock_state.relation_drag.take() else {
            return;
        };
        cx.stop_propagation();
        cx.notify();
        if !self.still_dragged(&drag) {
            return;
        }
        drag.follow(event.position);
        if !drag.moved {
            self.list_connection_targets(&drag.panel, drag.port, window, cx);
            return;
        }
        let rect = |node: &NodeId| self.canvas()?.nodes.get(node).map(|node| node.rect);
        let Some(source) = rect(&drag.node) else {
            return;
        };
        if let Some((node, panel)) = self.relation_target_at(&drag, window)
            && let Some(target) = rect(&node)
        {
            let sides = (facing_side(source, target), facing_side(target, source));
            self.connect_panels(drag.panel, panel, Some(sides));
        }
    }

    fn still_dragged(&self, drag: &RelationDrag) -> bool {
        self.editable_epoch() == Some(&drag.epoch)
            && self.canvas.as_ref() == Some(&drag.canvas)
            && self.shown_panel_of(&drag.node).as_ref() == Some(&drag.panel)
    }

    /// The frontmost panel at the pointer that the connection may end on,
    /// also one it is connected to already: that moves the line to the sides
    /// that face each other now.
    fn relation_target_at(
        &self,
        drag: &RelationDrag,
        window: &Window,
    ) -> Option<(NodeId, PanelId)> {
        let at = self
            .viewport(window)?
            .screen_to_canvas(self.scene_point(drag.pointer))?;
        let mut nodes = self.canvas()?.nodes_by_creation();
        self.dock_state.node_order.sort(&mut nodes);
        nodes
            .into_iter()
            .rev()
            .filter(|(_, node)| takes_connection(node.rect, at))
            .find_map(|(id, _)| {
                let panel = self.shown_panel_of(id)?;
                (panel != drag.panel && self.may_connect(&panel)).then(|| (id.clone(), panel))
            })
    }

    /// Follows the drag wherever the pointer goes, until its release.
    pub(super) fn relation_drag_capture(&self, cx: &Context<Self>) -> AnyElement {
        let move_pointer = cx.listener(Self::move_relation_drag);
        let release_pointer = cx.listener(Self::finish_relation_drag);
        canvas(
            |_, _, _| (),
            move |_, (), window, _| {
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture {
                        move_pointer(event, window, cx);
                    }
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                        release_pointer(event, window, cx);
                    }
                });
            },
        )
        .absolute()
        .into_any_element()
    }

    /// The curve of a running drag, over everything on the canvas.
    pub(super) fn render_relation_drag(
        &self,
        viewport: CanvasViewport,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let drag = self.dock_state.relation_drag.as_ref()?;
        if !drag.moved {
            return None;
        }
        let rect = |node: &NodeId| -> Option<Rect> {
            self.canvas()?.nodes.get(node).map(|node| node.rect)
        };
        let target = drag.target.as_ref().and_then(|(node, _)| rect(node));
        let pointer = viewport.screen_to_canvas(self.scene_point(drag.pointer))?;
        let curve = viewport.dragged_connection(rect(&drag.node)?, target, pointer)?;
        let color = cx.cate().app.accent.opacity(0.8);
        let width = px((1.75 * self.zoom) as f32);
        let line = canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                let [start, a, b, end] =
                    curve.map(|Point { x, y }| bounds.origin + point(px(x as f32), px(y as f32)));
                let mut path = PathBuilder::stroke(width);
                path.move_to(start);
                path.cubic_bezier_to(end, a, b);
                if let Ok(path) = path.build() {
                    window.paint_path(path, color);
                }
            },
        );
        Some(
            div()
                .id("canvas-relation-drag")
                .absolute()
                .inset_0()
                .occlude()
                .cursor(CursorStyle::Crosshair)
                .child(line.size_full())
                .into_any_element(),
        )
    }
}
