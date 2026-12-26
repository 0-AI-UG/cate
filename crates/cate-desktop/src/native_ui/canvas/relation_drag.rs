//! A connection dragged from the port of the focused canvas panel (legacy
//! PanelRelationHandle): a curve follows the pointer, and the panel it would
//! connect to is outlined. Dropped there it joins the sides that face each
//! other; dropped on empty canvas it opens a surface there, whose type is
//! picked in it. Released in place it lists the panels instead.

use super::{
    WorkspaceCanvas,
    relations::new_relation_id,
    surface_picker::{fresh_panel, nonce},
};
use crate::native_ui::{
    design::{ActiveCateTheme, in_window},
    worker::Request,
};
use cate_desktop::{facing_side, node_at_connection_end, opposite, takes_connection};
use cate_model::{
    CanvasId, DockId, EpochId, NodeId, Operation, PanelId, PlacementTarget, Point, Rect, Relation,
    SURFACE_DEFINITION,
};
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
            pressed: in_window(event.position, window),
            pointer: in_window(event.position, window),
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
        } else {
            self.open_connected_surface(drag, source, window, cx);
        }
    }

    /// Opens a surface where the connection was dropped, connected to the
    /// dragged panel, and gives it the keys that pick its type. The line turns
    /// round when the type gives context and receives none.
    fn open_connected_surface(
        &mut self,
        drag: RelationDrag,
        source: Rect,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let at = self.scene_point(drag.pointer);
        let Some(end) = self
            .viewport(window)
            .and_then(|viewport| viewport.screen_to_canvas(at))
        else {
            return;
        };
        let pointer = Rect {
            x: end.x,
            y: end.y,
            width: 0.0,
            height: 0.0,
        };
        let from_side = facing_side(source, pointer);
        let to_side = opposite(from_side);
        let Some(suffix) = nonce() else {
            return;
        };
        // Like any new panel: a bound area's worktree before the source's.
        let rect = node_at_connection_end(end, SURFACE_DEFINITION.default_size, to_side);
        let worktree = self
            .ready_area_worktree(&drag.canvas, rect)
            .or_else(|| self.ready_worktree(&drag.panel));
        let (Ok(surface), Ok(node), Ok(stack), Some(relation), Some(record)) = (
            PanelId::new(format!("surface-{suffix:032x}")),
            NodeId::new(format!("surface-node-{suffix:032x}")),
            DockId::new(format!("surface-stack-{suffix:032x}")),
            new_relation_id(),
            fresh_panel(&SURFACE_DEFINITION, worktree),
        ) else {
            return;
        };
        let create = Operation::CreatePanel {
            id: surface.clone(),
            panel: record,
            target: PlacementTarget::CanvasNode {
                canvas: drag.canvas,
                node: node.clone(),
                stack,
                rect,
            },
        };
        let connection = Relation {
            from: drag.panel.into(),
            to: surface.clone().into(),
            from_side: Some(from_side),
            to_side: Some(to_side),
            waypoint: None,
        };
        let request = Request::CreateConnectedSurface {
            folder: self.folder.clone(),
            epoch: drag.epoch,
            create: Box::new(create),
            relation: Box::new((relation, connection)),
        };
        self.layout_send_failed = self.requests.try_send(request).is_err();
        if self.layout_send_failed {
            return;
        }
        self.select_node(Some(node));
        self.terminal_focus = None;
        self.dock_state.surface_focus = Some(surface);
        self.focus.focus(window, cx);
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
                self.may_connect_to(&drag.panel, &panel)
                    .then(|| (id.clone(), panel))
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
        window: &Window,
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
        let world = self.world(window)?;
        let pointer = world.screen_to_canvas(self.world_point(drag.pointer))?;
        let curve = world.dragged_connection(rect(&drag.node)?, target, pointer)?;
        let color = cx.cate().app.accent.opacity(0.8);
        let camera = self.origin;
        let line = canvas(
            |_, _, _| (),
            move |world, (), window, _| {
                let [start, a, b, end] = curve.map(|Point { x, y }| {
                    world.origin + point(px((camera.x + x) as f32), px((camera.y + y) as f32))
                });
                let mut path = PathBuilder::stroke(px(1.75));
                path.move_to(start);
                path.cubic_bezier_to(end, a, b);
                if let Ok(path) = path.build() {
                    window.paint_path(path, color);
                }
            },
        )
        .absolute()
        .size_0()
        .into_any_element();
        Some(
            div()
                .id("canvas-relation-drag")
                .absolute()
                .inset_0()
                .occlude()
                .cursor(CursorStyle::Crosshair)
                .child(self.in_world([line]))
                .into_any_element(),
        )
    }
}
