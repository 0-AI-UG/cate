//! Canvas connections. A relation goes from one panel to another (no kind,
//! no label): the canvas draws a neutral curve with an arrowhead at the
//! target and a midpoint control that bends or removes the connection.
//! Selecting a node lights up the relation graph of
//! each panel it shows. A node's grip click or "Connect to" lists the
//! panels it can connect to.

use super::{WorkspaceCanvas, tab_menu::collect_panels};
use crate::native_ui::{
    design::{ActiveCateTheme, At, Glyph, Menu, MenuRow, Picked, show_menu},
    relation_session::RelationChange,
    worker::Request,
};
use cate_desktop::{CanvasRelation, CanvasViewport, ConnectionCurve};
use cate_model::{CanvasId, EpochId, NodeId, PanelId, Point, Relation, RelationId};
use gpui_kit::{
    AnyElement, App, Bounds, ClickEvent, Context, CursorStyle, DispatchPhase, Hsla, IntoElement,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PathBuilder, Pixels, Role,
    Subscription, Window, canvas,
    component::{ActiveTheme, Icon},
    div, point,
    prelude::*,
    px,
};
use tokio::sync::oneshot;

pub(super) struct RelationBend {
    epoch: EpochId,
    canvas: CanvasId,
    id: RelationId,
    expected: Relation,
    start: gpui_kit::Point<Pixels>,
    origin: Point,
    waypoint: Option<Point>,
    _activation: Subscription,
}

impl RelationBend {
    fn advance(&mut self, position: gpui_kit::Point<Pixels>, zoom: f64) {
        let delta = position - self.start;
        let x = f64::from(delta.x.as_f32());
        let y = f64::from(delta.y.as_f32());
        if self.waypoint.is_some() || x.hypot(y) >= 3.0 {
            self.waypoint = Some(Point {
                x: self.origin.x + x / zoom,
                y: self.origin.y + y / zoom,
            });
        }
    }

    fn matches(&self, view: &WorkspaceCanvas) -> bool {
        view.editable_epoch() == Some(&self.epoch)
            && view.canvas.as_ref() == Some(&self.canvas)
            && view.document.relations.get(&self.id) == Some(&self.expected)
    }

    fn replacement(&self) -> Option<Relation> {
        let waypoint = self.waypoint.filter(|waypoint| *waypoint != self.origin)?;
        Some(Relation {
            waypoint: Some(waypoint),
            ..self.expected.clone()
        })
    }
}

/// The relations a canvas lights up for its selected nodes: the graph of
/// each panel they show, walked from any panel (legacy `relationHighlight`).
pub(super) fn highlighted<'a>(
    document: &cate_model::Document,
    canvas: &'a cate_model::Canvas,
    selection: &std::collections::BTreeSet<NodeId>,
    shown: impl Fn(&cate_model::DockId) -> Option<&'a PanelId>,
) -> std::collections::BTreeSet<RelationId> {
    fn shown_panels<'a>(
        dock: &'a cate_model::Dock,
        shown: &impl Fn(&cate_model::DockId) -> Option<&'a PanelId>,
        out: &mut Vec<&'a PanelId>,
    ) {
        match dock {
            cate_model::Dock::Stack { id, panels } => out.extend(
                shown(id)
                    .and_then(|chosen| panels.iter().find(|panel| *panel == chosen))
                    .or_else(|| panels.first()),
            ),
            cate_model::Dock::Split { children, .. } => {
                for child in children {
                    shown_panels(child, shown, out);
                }
            }
        }
    }
    let mut panels = Vec::new();
    for node in selection.iter().filter_map(|id| canvas.nodes.get(id)) {
        shown_panels(&node.dock, &shown, &mut panels);
    }
    cate_model::relations::relation_highlight(document, panels).relations
}

pub(super) fn render<'a>(
    relations: impl Iterator<Item = CanvasRelation<'a>>,
    lit: &std::collections::BTreeSet<RelationId>,
    viewport: CanvasViewport,
    (width, height): (f64, f64),
    view: &WorkspaceCanvas,
    cx: &Context<WorkspaceCanvas>,
) -> (Option<AnyElement>, Vec<AnyElement>) {
    let mut curves = Vec::new();
    let mut lit_curves = Vec::new();
    let mut controls = Vec::new();
    let theme = &cx.cate().app;
    let (muted, surface, border) = (theme.text_muted, theme.surface[1], theme.border_subtle);
    let bend = view
        .dock_state
        .relation_bend
        .as_ref()
        .filter(|bend| bend.matches(view));
    for CanvasRelation { id, mut curve, .. } in relations {
        let is_lit = lit.contains(id);
        let preview = bend
            .filter(|bend| &bend.id == id)
            .and_then(|bend| bend.waypoint)
            .and_then(|waypoint| viewport.canvas_to_screen(waypoint));
        if let Some(preview) = preview {
            // Use the same bounds as the confirmed curve's tessellation.
            curve.move_midpoint(Point {
                x: preview.x.clamp(-width, 2.0 * width),
                y: preview.y.clamp(-height, 2.0 * height),
            });
        }
        let Point { x, y } = curve.midpoint;
        if view.editable_epoch().is_some()
            && (0.0..width).contains(&x)
            && (0.0..height).contains(&y)
        {
            let id = id.clone();
            let pressed = id.clone();
            let midpoint = curve.midpoint;
            controls.push(
                div()
                    .id(format!("canvas-relation-{}", id.as_str()))
                    .role(Role::Button)
                    .aria_label("Connection options")
                    .absolute()
                    .left(px(x as f32 - 9.0))
                    .top(px(y as f32 - 9.0))
                    .size(px(18.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_md()
                    .border_1()
                    .border_color(border)
                    .bg(surface)
                    .cursor(if preview.is_some() {
                        CursorStyle::ClosedHand
                    } else {
                        CursorStyle::OpenHand
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, event, window, cx| {
                            view.begin_relation_bend(&pressed, midpoint, event, window, cx);
                        }),
                    )
                    .on_click(cx.listener(move |view, event: &ClickEvent, window, cx| {
                        cx.stop_propagation();
                        if event.is_keyboard() {
                            view.open_connection_options(&id, event.position(), window, cx);
                        }
                    }))
                    .child(
                        Icon::default()
                            .path(Glyph::Link2.path())
                            .size(px(12.0))
                            .text_color(muted),
                    )
                    .into_any_element(),
            );
        }
        if is_lit {
            lit_curves.push(curve);
        } else {
            curves.push(curve);
        }
    }
    if curves.is_empty() && lit_curves.is_empty() {
        return (None, controls);
    }
    let color = cx.theme().muted_foreground;
    let lit_color = cx.cate().app.accent;
    let layer = canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            // GPUI's stroked path uses a 16-bit vertex buffer. Batch nearby
            // work without making one dense canvas exhaust the shared path.
            for (curves, color) in [(&curves, color), (&lit_curves, lit_color)] {
                for batch in curves.chunks(32) {
                    paint_curves(bounds, batch, color, window);
                }
            }
        },
    )
    .absolute()
    .inset_0()
    .into_any_element();
    (Some(layer), controls)
}

impl WorkspaceCanvas {
    fn begin_relation_bend(
        &mut self,
        id: &RelationId,
        midpoint: Point,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        let (Some(epoch), Some(canvas), Some(expected), Some(origin)) = (
            self.editable_epoch().cloned(),
            self.canvas.clone(),
            self.document.relations.get(id).cloned(),
            self.viewport(window)
                .and_then(|viewport| viewport.screen_to_canvas(midpoint)),
        ) else {
            return;
        };
        let activation = cx.observe_window_activation(window, |view, window, cx| {
            if !window.is_window_active() {
                view.cancel_relation_bend(cx);
            }
        });
        self.dock_state.relation_bend = Some(RelationBend {
            epoch,
            canvas,
            id: id.clone(),
            expected,
            start: event.position,
            origin,
            waypoint: None,
            _activation: activation,
        });
        self.stop_camera();
        self.focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn cancel_relation_bend(&mut self, cx: &mut Context<Self>) -> bool {
        if self.dock_state.relation_bend.take().is_none() {
            return false;
        }
        cx.notify();
        true
    }

    fn move_relation_bend(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(mut bend) = self.dock_state.relation_bend.take() else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) || !bend.matches(self) {
            cx.notify();
            return;
        }
        let previous = bend.waypoint;
        bend.advance(event.position, self.zoom);
        if bend.waypoint != previous {
            cx.notify();
        }
        self.dock_state.relation_bend = Some(bend);
        cx.stop_propagation();
    }

    fn finish_relation_bend(
        &mut self,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(mut bend) = self.dock_state.relation_bend.take() else {
            return;
        };
        cx.stop_propagation();
        cx.notify();
        if !bend.matches(self) {
            return;
        }
        bend.advance(event.position, self.zoom);
        if let Some(replacement) = bend.replacement() {
            self.send_relation_change(bend.id, Some(bend.expected), Some(replacement));
        } else if bend.waypoint.is_none() && self.in_scene(event.position) {
            self.open_connection_options(&bend.id, event.position, window, cx);
        }
    }

    /// Capture through release even when the pointer leaves the moving chip.
    pub(super) fn relation_bend_capture(&self, cx: &Context<Self>) -> AnyElement {
        let move_pointer = cx.listener(Self::move_relation_bend);
        let release_pointer = cx.listener(Self::finish_relation_bend);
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
        .inset_0()
        .into_any_element()
    }

    /// Lists the panels `panel` can connect to (the grip's click).
    pub(super) fn open_connection_targets(
        &mut self,
        panel: &PanelId,
        at: gpui_kit::Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rows = self.connection_rows(panel, cx);
        show_connection_menu(rows, at, window, cx);
    }

    /// "Connect to" in a panel's menu; none without a panel to connect to.
    pub(super) fn connect_rows(&self, panel: &PanelId, cx: &Context<Self>) -> Vec<MenuRow> {
        let targets = self.connection_rows(panel, cx);
        if targets.is_empty() {
            return Vec::new();
        }
        vec![MenuRow::submenu(
            "panel-menu-connect",
            "Connect to",
            vec![targets],
        )]
    }

    fn connection_rows(&self, panel: &PanelId, cx: &Context<Self>) -> Vec<MenuRow> {
        let node = self.canvas().and_then(|canvas| {
            canvas.nodes.iter().find_map(|(id, node)| {
                let mut panels = Vec::new();
                collect_panels(&node.dock, &mut panels);
                panels.contains(panel).then_some(id)
            })
        });
        let Some(node) = node.filter(|_| self.relations_enabled && self.editable_epoch().is_some()) else {
            return Vec::new();
        };
        self.connection_targets(node, panel)
            .into_iter()
            .map(|(target, title)| {
                let source = panel.clone();
                MenuRow::new(
                    format!("connect-{}", target.as_str()),
                    title,
                    cx.listener(move |view, _: &Picked, _, cx| {
                        view.connect_panels(source.clone(), target.clone(), None);
                        cx.notify();
                    }),
                )
            })
            .collect()
    }

    fn open_connection_options(
        &mut self,
        id: &RelationId,
        at: gpui_kit::Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editable_epoch().is_none() {
            return;
        }
        let id = id.clone();
        let remove = MenuRow::new(
            "remove-connection",
            "Remove connection",
            cx.listener(move |view, _: &Picked, _, cx| {
                view.remove_connection(&id);
                cx.notify();
            }),
        );
        show_connection_menu(vec![remove], at, window, cx);
    }

    /// The panels on this canvas's other nodes that `source` can connect
    /// to: they take part in relations and are not connected to it yet.
    fn connection_targets(&self, node: &NodeId, source: &PanelId) -> Vec<(PanelId, String)> {
        let Some(canvas) = self.canvas() else {
            return Vec::new();
        };
        let mut targets = Vec::new();
        for (other, entry) in &canvas.nodes {
            if other == node {
                continue;
            }
            let mut panels = Vec::new();
            collect_panels(&entry.dock, &mut panels);
            for panel in panels {
                let Some(record) = self.document.panels.get(&panel) else {
                    continue;
                };
                if record.kind.takes_part_in_relations()
                    && self.document.relation_between(source, &panel).is_none()
                {
                    let title = if record.title.is_empty() {
                        panel.as_str().to_owned()
                    } else {
                        record.title.clone()
                    };
                    targets.push((panel, title));
                }
            }
        }
        targets
    }

    /// Connects `from` to `to`, through `sides` when a drop chose them. A
    /// pair shares one connection, so a pair already connected either way
    /// is updated instead.
    pub(super) fn connect_panels(
        &mut self,
        from: PanelId,
        to: PanelId,
        sides: Option<(cate_model::Side, cate_model::Side)>,
    ) {
        let Some(id) = new_relation_id() else {
            return;
        };
        let relation = Relation {
            from,
            to,
            from_side: sides.map(|(from, _)| from),
            to_side: sides.map(|(_, to)| to),
            waypoint: None,
        };
        self.send_relation_change(id, None, Some(relation));
    }

    pub(super) fn remove_connection(&mut self, id: &RelationId) {
        if let Some(relation) = self.document.relations.get(id).cloned() {
            self.send_relation_change(id.clone(), Some(relation), None);
        }
    }

    /// Queues the change; the confirmed document shows its outcome.
    fn send_relation_change(
        &mut self,
        id: RelationId,
        expected: Option<Relation>,
        replacement: Option<Relation>,
    ) {
        let (Some(epoch), Some(canvas)) = (self.editable_epoch().cloned(), self.canvas.clone())
        else {
            return;
        };
        let (reply, _) = oneshot::channel();
        let request = Request::Relation {
            folder: self.folder.clone(),
            change: Box::new(RelationChange {
                epoch,
                canvas,
                id,
                expected,
                replacement,
            }),
            reply,
        };
        self.layout_send_failed = self.requests.try_send(request).is_err();
    }
}

fn show_connection_menu(
    rows: Vec<MenuRow>,
    at: gpui_kit::Point<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let menu = Menu {
        id: "canvas-connection-menu".into(),
        label: "Connection Menu".into(),
        groups: vec![rows],
        at: At::Pointer(at),
    };
    show_menu(menu, window, cx);
}

fn new_relation_id() -> Option<RelationId> {
    let mut nonce = [0u8; 16];
    cate_foundation::fill_random(&mut nonce).ok()?;
    RelationId::new(format!("relation-{:032x}", u128::from_le_bytes(nonce))).ok()
}

fn paint_curves(
    bounds: Bounds<Pixels>,
    curves: &[ConnectionCurve],
    color: Hsla,
    window: &mut Window,
) {
    // A neutral curve with an arrowhead at its target.
    let screen = |at: Point| bounds.origin + point(px(at.x as f32), px(at.y as f32));
    let mut path = PathBuilder::stroke(px(1.5));
    for curve in curves {
        path.move_to(screen(curve.start));
        for [a, b, end] in curve.segments {
            path.cubic_bezier_to(screen(end), screen(a), screen(b));
        }
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
    let mut arrows = PathBuilder::fill();
    for curve in curves {
        let [tip, left, right] = curve.arrow;
        arrows.move_to(screen(tip));
        arrows.line_to(screen(left));
        arrows.line_to(screen(right));
        arrows.close();
    }
    if let Ok(arrows) = arrows.build() {
        window.paint_path(arrows, color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::Side;

    fn bend() -> RelationBend {
        RelationBend {
            epoch: EpochId::new("epoch").unwrap(),
            canvas: CanvasId::new("canvas").unwrap(),
            id: RelationId::new("edge").unwrap(),
            expected: Relation {
                from: PanelId::new("source").unwrap(),
                to: PanelId::new("target").unwrap(),
                from_side: Some(Side::Right),
                to_side: Some(Side::Left),
                waypoint: None,
            },
            start: point(px(600.0), px(120.0)),
            origin: Point { x: 300.0, y: 60.0 },
            waypoint: None,
            _activation: Subscription::new(|| {}),
        }
    }

    #[test]
    fn bending_uses_canvas_coordinates_and_preserves_endpoints() {
        let mut drag = bend();
        drag.advance(point(px(601.0), px(121.0)), 2.0);
        assert!(drag.replacement().is_none());
        drag.advance(point(px(620.0), px(130.0)), 2.0);
        assert_eq!(drag.waypoint, Some(Point { x: 310.0, y: 65.0 }));
        drag.advance(point(px(640.0), px(140.0)), 2.0);
        assert_eq!(
            drag.replacement(),
            Some(Relation {
                waypoint: Some(Point { x: 320.0, y: 70.0 }),
                ..drag.expected
            })
        );
    }

    #[test]
    fn a_bend_back_to_the_start_neither_changes_the_relation_nor_clicks() {
        let mut drag = bend();
        drag.advance(point(px(640.0), px(140.0)), 2.0);
        drag.advance(drag.start, 2.0);
        assert_eq!(drag.waypoint, Some(drag.origin));
        assert!(drag.replacement().is_none());
    }
}
