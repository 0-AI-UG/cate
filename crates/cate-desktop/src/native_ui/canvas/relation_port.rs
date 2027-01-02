//! The port beside the focused canvas panel (legacy PanelRelationHandle): of
//! four places just outside the middle of each edge only the one nearest to
//! the pointer shows its dot, once the pointer is within reach and no button
//! is held. A press on it starts a connection (`relation_drag`). Every length
//! here is in canvas units, so the port grows and shrinks with its panel.
//! Areas show their two ports always, notes theirs under the pointer.

use super::{WorkspaceCanvas, relation_drag::port_rect, relations::list_targets};
use crate::native_ui::design::{ActiveCateTheme, At, Tipped};
use cate_desktop::{nearest_port, port};
use cate_model::{AreaPort, NodeId, Point, Rect, RelationEnd, Side, canvas::largest_first};
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, Bounds, BoxShadow, ClickEvent, Context, CursorStyle,
    DispatchPhase, ElementTransform, FocusHandle, MouseButton, MouseMoveEvent, Pixels,
    SharedString, StyleRefinement, Window, base::Button, canvas, div, point, prelude::*, px, size,
};
use std::time::Duration;

/// The port's button and the dot in it.
pub(super) const BUTTON: f32 = 20.0;
const DOT: f32 = 8.0;
/// How much larger the dot is under the pointer or with the keyboard on it.
const RAISED: f32 = 1.25;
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
    fn relation_source(&self) -> Option<(NodeId, RelationEnd)> {
        if self.dock_state.only_selected || self.gesture_active() {
            return None;
        }
        let node = self.sole_node()?;
        let panel = self.shown_panel_of(node)?.into();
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
        let at = port(rect, state.side);
        let on_keyboard = focus.is_focused(window) && window.last_input_was_keyboard();
        let hint = if self.connection_targets(&panel).is_empty() {
            "Drag to connect to a panel or empty canvas"
        } else {
            "Drag to connect to a panel or empty canvas, click to pick a panel"
        };
        let accent = cx.cate().app.accent;
        let (button, dot, raised) = (px(BUTTON), px(DOT), px(DOT * RAISED));
        let mark = div()
            .flex_none()
            .size(if on_keyboard { raised } else { dot })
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
                spread_radius: px(2.0),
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
                        .tip(hint)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|view, event, window, cx| {
                                if let Some((node, panel)) = view.relation_source() {
                                    let port = view.port_bounds(&node, window);
                                    view.begin_relation_drag(panel, port, event, window, cx);
                                }
                            }),
                        )
                })
                .on_click(cx.listener(move |view, event: &ClickEvent, window, cx| {
                    if event.is_keyboard()
                        && let Some((node, panel)) = view.relation_source()
                        && let Some(port) = view.port_bounds(&node, window)
                    {
                        cx.stop_propagation();
                        // The place is one in the window.
                        window.with_element_transform(ElementTransform::WINDOW, |window| {
                            view.list_connection_targets(&panel, port, window, cx);
                        });
                    }
                }))
                .child(mark)
                .into_any_element(),
        )
    }

    /// The ports of the areas, over the lines so one with lines can still be
    /// pressed; none while relations are off.
    pub(super) fn render_area_ports(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let Some(canvas) = self.canvas() else {
            return Vec::new();
        };
        let areas = largest_first(&canvas.areas).into_iter();
        areas
            .flat_map(|(id, area)| {
                [AreaPort::In, AreaPort::Out].map(|port| {
                    let end = RelationEnd::Area {
                        id: id.clone(),
                        port,
                    };
                    let label = match port {
                        AreaPort::In => "Context into this area. Drag to or from it to connect",
                        AreaPort::Out => "Context out of this area. Drag to or from it to connect",
                    };
                    let item = cate_model::CanvasItemId::Area { id: id.clone() };
                    let rect = port_rect(self.live_item_rect(&item, area.rect), port);
                    let at = Point {
                        x: rect.x + rect.width / 2.0,
                        y: rect.y + rect.height / 2.0,
                    };
                    self.item_port(end, label, at, at, None, cx)
                })
            })
            .flatten()
            .collect()
    }

    /// A port of an area or a note, its middle at `at` in what it is drawn in
    /// and at `place` on the canvas. Of a note it shows while the pointer is
    /// on `group`.
    pub(super) fn item_port(
        &self,
        end: RelationEnd,
        label: &'static str,
        at: Point,
        place: Point,
        group: Option<SharedString>,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        if !self.may_connect(&end) {
            return None;
        }
        let app = &cx.cate().app;
        let (accent, idle, border) = (app.accent, app.surface[1], app.text_muted);
        let marked = self.relation_drag_marks(&end);
        let name = match &end {
            RelationEnd::Panel { id } => id.as_str().to_owned(),
            RelationEnd::Note { id } => id.as_str().to_owned(),
            RelationEnd::Skill { id } => id.as_str().to_owned(),
            RelationEnd::Area { id, port } => format!("{}-{port:?}", id.as_str()),
        };
        let own = SharedString::from(format!("item-port-{name}"));
        let (button, dot) = (px(BUTTON), px(DOT));
        let raise =
            move |dot: StyleRefinement| dot.size(px(DOT * RAISED)).bg(accent).border_color(accent);
        let mark = div()
            .flex_none()
            .size(dot)
            .rounded_full()
            .border(crate::native_ui::design::HAIRLINE)
            .border_color(border)
            .bg(idle)
            .when(marked, |dot| {
                dot.size(px(DOT * RAISED)).bg(accent).border_color(accent)
            })
            .group_hover(own.clone(), raise);
        let pressed = end.clone();
        Some(
            Button::new(own.clone())
                .accessibility_label(label)
                .group(own)
                .absolute()
                .left(px(at.x as f32) - button / 2.0)
                .top(px(at.y as f32) - button / 2.0)
                .size(button)
                .rounded_full()
                .cursor(CursorStyle::Crosshair)
                .tip(label)
                .when_some(group.filter(|_| !marked), |port, group| {
                    port.opacity(0.0)
                        .group_hover(group, |port| port.opacity(1.0))
                        .hover(|port| port.opacity(1.0))
                        .focus_visible(|port| port.opacity(1.0))
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, event, window, cx| {
                        let port = view.button_bounds(place, window);
                        view.begin_relation_drag(pressed.clone(), port, event, window, cx);
                    }),
                )
                .on_click(cx.listener(move |view, event: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    if event.is_keyboard()
                        && let Some(port) = view.button_bounds(place, window)
                    {
                        // The place is one in the window.
                        window.with_element_transform(ElementTransform::WINDOW, |window| {
                            view.list_connection_targets(&end, port, window, cx);
                        });
                    }
                }))
                .child(mark)
                .into_any_element(),
        )
    }

    /// Lists what `end` can connect to under its port; nothing opens without
    /// anything.
    pub(super) fn list_connection_targets(
        &mut self,
        end: &RelationEnd,
        port: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rows = self.connection_rows(end, cx);
        if !rows.is_empty() {
            list_targets(rows, At::ButtonStart(port), window, cx);
        }
    }

    /// Where the port of `node` is in the window.
    fn port_bounds(&self, node: &NodeId, window: &Window) -> Option<Bounds<Pixels>> {
        let side = self.dock_state.relation_port.as_ref()?.side;
        let rect: Rect = self.canvas()?.nodes.get(node)?.rect;
        self.button_bounds(port(rect, side), window)
    }

    /// Where a port whose middle is at `at` on the canvas is in the window.
    fn button_bounds(&self, at: Point, window: &Window) -> Option<Bounds<Pixels>> {
        let at: Point = self.viewport(window)?.canvas_to_screen(at)?;
        let button = px(BUTTON * self.zoom as f32);
        let origin = self.dock_state.scene.get().origin;
        Some(Bounds::centered_at(
            origin + point(px(at.x as f32), px(at.y as f32)),
            size(button, button),
        ))
    }
}
