//! The port beside the focused canvas panel (legacy PanelRelationHandle): of
//! four places just outside the middle of each edge only the one nearest to
//! the pointer shows its dot, once the pointer is within reach and no button
//! is held. A press on it starts a connection (`relation_drag`). Every length
//! here is in canvas units, so the port grows and shrinks with its panel.

use super::{WorkspaceCanvas, relations::list_panels};
use crate::native_ui::{
    design::{ActiveCateTheme, At},
    workspace_sections::text_tooltip,
};
use cate_desktop::{CanvasViewport, nearest_port, port};
use cate_model::{NodeId, PanelId, Point, Rect, Side};
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, Bounds, BoxShadow, ClickEvent, Context, CursorStyle,
    DispatchPhase, FocusHandle, MouseButton, MouseMoveEvent, Pixels, Window, base::Button, canvas,
    div, point, prelude::*, px, size,
};
use std::time::Duration;

/// The port's button and the dot in it.
const BUTTON: f64 = 20.0;
const DOT: f64 = 8.0;
/// How much larger the dot is under the pointer or with the keyboard on it.
const RAISED: f64 = 1.25;
const FADE: Duration = Duration::from_millis(150);

/// The port of one focused node.
pub(super) struct RelationPort {
    node: NodeId,
    side: Side,
    shown: bool,
    /// It has shown once, so hiding it fades it out in its last place.
    used: bool,
    focus: FocusHandle,
}

impl WorkspaceCanvas {
    /// The focused node and its panel, when a connection can start there.
    pub(super) fn relation_source(&self) -> Option<(NodeId, PanelId)> {
        if self.selection.len() != 1 || self.dock_state.only_selected || self.gesture_active() {
            return None;
        }
        let node = self.selection.first()?;
        let panel = self.shown_panel_of(node)?;
        self.may_connect(&panel).then(|| (node.clone(), panel))
    }

    /// Shows the port nearest to the pointer. The canvas draws again only when
    /// another one shows or it hides.
    fn follow_port_pointer(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(shown) = self
            .dock_state
            .relation_port
            .as_ref()
            .filter(|_| self.dock_state.relation_drag.is_none())
        else {
            return;
        };
        let side = self
            .canvas()
            .and_then(|canvas| canvas.nodes.get(&shown.node))
            .filter(|_| event.pressed_button.is_none())
            .and_then(|node| {
                let at = self.scene_point(event.position);
                nearest_port(node.rect, self.viewport(window)?.screen_to_canvas(at)?)
            });
        self.show_port(side, cx);
    }

    /// Shows the port on this side, or hides it.
    pub(super) fn show_port(&mut self, side: Option<Side>, cx: &mut Context<Self>) {
        let Some(port) = &mut self.dock_state.relation_port else {
            return;
        };
        if side == port.shown.then_some(port.side) {
            return;
        }
        port.shown = side.is_some();
        port.used |= port.shown;
        port.side = side.unwrap_or(port.side);
        cx.notify();
    }

    /// Follows the pointer in the whole window, also over a panel's content.
    pub(super) fn relation_port_pointer(&self, cx: &Context<Self>) -> AnyElement {
        let follow = cx.listener(Self::follow_port_pointer);
        canvas(
            |_, _, _| (),
            move |_, (), window, _| {
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture {
                        follow(event, window, cx);
                    }
                });
            },
        )
        .absolute()
        .into_any_element()
    }

    /// The focused node's port, over the nodes.
    pub(super) fn render_relation_port(
        &mut self,
        viewport: CanvasViewport,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let Some((node, panel)) = self.relation_source() else {
            self.dock_state.relation_port = None;
            return None;
        };
        let rect = self.canvas()?.nodes.get(&node)?.rect;
        if self
            .dock_state
            .relation_port
            .as_ref()
            .is_none_or(|port| port.node != node)
        {
            // Until it shows it waits beside the right edge, where the
            // keyboard reaches it.
            self.dock_state.relation_port = Some(RelationPort {
                node,
                side: Side::Right,
                shown: false,
                used: false,
                focus: cx.focus_handle(),
            });
        }
        let state = self.dock_state.relation_port.as_mut()?;
        // A window in the background follows no pointer.
        state.shown &= window.is_window_active();
        let (shown, used, focus) = (state.shown, state.used, state.focus.clone());
        let at = viewport.canvas_to_screen(port(rect, state.side))?;
        let on_keyboard = focus.is_focused(window) && window.last_input_was_keyboard();
        let hint = if self.connection_targets(&panel).is_empty() {
            "Drag to connect to a panel or empty canvas"
        } else {
            "Drag to connect to a panel or empty canvas, click to pick a panel"
        };
        let accent = cx.cate().app.accent;
        let (button, dot) = (px((BUTTON * self.zoom) as f32), DOT * self.zoom);
        let raised = px((dot * RAISED) as f32);
        let mark = div()
            .flex_none()
            .size(if on_keyboard { raised } else { px(dot as f32) })
            .rounded_full()
            .bg(accent)
            .shadow_sm()
            .when(shown, |dot| {
                dot.group_hover("relation-port", |dot| dot.size(raised).shadow_md())
            });
        let mark = if on_keyboard {
            let ring = BoxShadow {
                color: accent.opacity(0.3),
                offset: point(px(0.0), px(0.0)),
                blur_radius: px(0.0),
                spread_radius: px((2.0 * self.zoom) as f32),
                inset: false,
            };
            mark.shadow(vec![ring]).into_any_element()
        } else if used {
            mark.with_animation(
                ("relation-port-fade", usize::from(shown)),
                Animation::new(FADE).with_easing(|time| 1.0 - (1.0 - time).powi(3)),
                move |dot, done| dot.opacity(if shown { done } else { 1.0 - done }),
            )
            .into_any_element()
        } else {
            mark.opacity(0.0).into_any_element()
        };
        Some(
            Button::new("canvas-relation-port")
                .accessibility_label("Connect panel")
                .aria_description(hint)
                .track_focus(&focus)
                .group("relation-port")
                .absolute()
                .left(px(at.x as f32) - button / 2.0)
                .top(px(at.y as f32) - button / 2.0)
                .size(button)
                .rounded_full()
                // Hidden, it leaves the pointer to what is below it.
                .when(shown, |port| {
                    port.occlude()
                        .cursor(CursorStyle::Crosshair)
                        .tooltip(text_tooltip(hint))
                        .on_mouse_down(MouseButton::Left, cx.listener(Self::begin_relation_drag))
                })
                .on_click(cx.listener(move |view, event: &ClickEvent, window, cx| {
                    if event.is_keyboard()
                        && let Some((node, panel)) = view.relation_source()
                        && let Some(port) = view.port_bounds(&node, window)
                    {
                        cx.stop_propagation();
                        view.list_connection_targets(&panel, port, window, cx);
                    }
                }))
                .child(mark)
                .into_any_element(),
        )
    }

    /// Lists the panels `panel` can connect to under its port; nothing opens
    /// without one.
    pub(super) fn list_connection_targets(
        &mut self,
        panel: &PanelId,
        port: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rows = self.connection_rows(panel, cx);
        if !rows.is_empty() {
            list_panels(rows, At::ButtonStart(port), window, cx);
        }
    }

    /// Where the port of `node` is in the window.
    pub(super) fn port_bounds(&self, node: &NodeId, window: &Window) -> Option<Bounds<Pixels>> {
        let side = self.dock_state.relation_port.as_ref()?.side;
        let rect: Rect = self.canvas()?.nodes.get(node)?.rect;
        let at: Point = self.viewport(window)?.canvas_to_screen(port(rect, side))?;
        let button = px((BUTTON * self.zoom) as f32);
        let origin = self.dock_state.scene.get().origin;
        Some(Bounds::centered_at(
            origin + point(px(at.x as f32), px(at.y as f32)),
            size(button, button),
        ))
    }
}
