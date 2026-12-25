//! Canvas connections. Context flows along a relation from one panel to
//! another: the canvas draws a neutral curve with an arrowhead at the one that
//! gets it and a control in the middle that removes or bends it. Selecting a
//! node lights up what flows into and out of each panel it shows, the pointer
//! the line it is on. A click on the port (`relation_port`) or "Connect
//! to" lists the panels a panel can connect to.

use super::WorkspaceCanvas;
use crate::native_ui::{
    design::{ActiveCateTheme, At, Glyph, Menu, MenuRow, Picked, Tipped, in_window, show_menu},
    relation_session::RelationChange,
    worker::Request,
};
use cate_desktop::{CanvasRelation, ConnectionCurve};
use cate_model::{
    Canvas, CanvasId, Dock, DockId, EpochId, NodeId, PanelId, Point, Rect, Relation, RelationEnd,
    RelationId,
};
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, App, BoxShadow, ClickEvent, Context, CursorStyle,
    DispatchPhase, HitboxBehavior, Hsla, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, PathBuilder, Pixels, Role, Subscription, Window, canvas, component::Icon, div,
    hsla, point, prelude::*, px,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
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

/// What a canvas lights up for its selected nodes: what flows into and out of
/// each panel they show.
pub(super) fn highlighted<'a>(
    document: &cate_model::Document,
    canvas: &'a cate_model::Canvas,
    selection: &BTreeSet<NodeId>,
    shown: impl Fn(&DockId) -> Option<&'a PanelId>,
) -> cate_model::relations::RelationHighlight {
    let mut panels = Vec::new();
    for node in selection.iter().filter_map(|id| canvas.nodes.get(id)) {
        shown_panels(&node.dock, &shown, &mut panels);
    }
    cate_model::relations::relation_highlight(document, panels)
}

fn shown_panels<'a>(
    dock: &'a Dock,
    shown: &impl Fn(&DockId) -> Option<&'a PanelId>,
    out: &mut Vec<&'a PanelId>,
) {
    match dock {
        Dock::Stack { id, panels } => out.extend(
            shown(id)
                .and_then(|chosen| panels.iter().find(|panel| *panel == chosen))
                .or_else(|| panels.first()),
        ),
        Dock::Split { children, .. } => {
            for child in children {
                shown_panels(child, shown, out);
            }
        }
    }
}

/// From a line, what counts as on it, and the radius around its midpoint that
/// shows the control there instead. In canvas units, like all sizes here.
const LINE_REACH: f64 = 7.0;
const MIDPOINT_REACH: f64 = 24.0;
const CONTROL: f64 = 18.0;
const CONTROL_ICON: f32 = 12.0;
const CONTROL_FADE: Duration = Duration::from_millis(150);

/// The lines the canvas drew last and what the pointer is on.
#[derive(Default)]
pub(super) struct RelationLines {
    drawn: Vec<(RelationId, ConnectionCurve)>,
    hovered: Option<RelationId>,
    /// The line whose midpoint is under the pointer, and the one before it,
    /// whose control fades out.
    midpoint: Option<RelationId>,
    left: Option<RelationId>,
}

/// A canvas's lines, their midpoint controls and the nodes they outline;
/// nothing while relations are off.
#[derive(Default)]
pub(super) struct RelationLayer {
    /// Drawn in the canvas world, as the controls are.
    pub lines: Option<AnyElement>,
    /// Over the whole scene, below the world.
    pub pointer: Option<AnyElement>,
    pub controls: Vec<AnyElement>,
    pub connected: BTreeSet<NodeId>,
}

impl WorkspaceCanvas {
    /// Draws the canvas's relations below its nodes. A selected node lights
    /// up the graph of each panel it shows, a line under the pointer itself
    /// and the two panels it joins.
    pub(super) fn render_relations(
        &mut self,
        canvas_shown: &Canvas,
        previews: &BTreeMap<NodeId, Rect>,
        window: &Window,
        cx: &Context<Self>,
    ) -> RelationLayer {
        if !self.relations_enabled {
            self.dock_state.relation_lines = RelationLines::default();
            return RelationLayer::default();
        }
        let Some(world) = self.world(window) else {
            return RelationLayer::default();
        };
        let document = Arc::clone(&self.document);
        let shown = |stack: &DockId| self.active_tabs.get(stack);
        let lit = highlighted(&document, canvas_shown, &self.selection, shown);
        let mut connected = BTreeSet::new();
        for (id, node) in &canvas_shown.nodes {
            let mut panels = Vec::new();
            shown_panels(&node.dock, &shown, &mut panels);
            if panels.iter().any(|panel| lit.panels.contains(*panel)) {
                connected.insert(id.clone());
            }
        }
        let bend = self
            .dock_state
            .relation_bend
            .as_ref()
            .filter(|bend| bend.matches(self));
        let bent = bend.map(|bend| bend.id.clone());
        let hovered = self.dock_state.relation_lines.hovered.clone();
        let (mut idle, mut emphasized, mut drawn) = (Vec::new(), Vec::new(), Vec::new());
        for CanvasRelation {
            id,
            nodes,
            mut curve,
            ..
        } in world.projected_relations(
            canvas_shown,
            &document,
            |id| previews.get(id).copied(),
            shown,
        ) {
            if let Some(waypoint) = bend
                .filter(|bend| &bend.id == id)
                .and_then(|bend| bend.waypoint)
                .and_then(|waypoint| world.canvas_to_screen(waypoint))
            {
                curve.move_midpoint(world.drawable(waypoint));
            }
            let is_hovered = hovered.as_ref() == Some(id);
            if is_hovered {
                connected.extend(nodes.map(Clone::clone));
            }
            if is_hovered || lit.relations.contains(id) {
                emphasized.push(curve);
            } else {
                idle.push(curve);
            }
            drawn.push((id.clone(), curve));
        }
        let mut controls = Vec::new();
        if self.editable_epoch().is_some() {
            let shown = world.canvas_bounds();
            for (id, curve) in &drawn {
                let Some(midpoint) = world.screen_to_canvas(curve.midpoint) else {
                    continue;
                };
                if (shown.x..shown.x + shown.width).contains(&midpoint.x)
                    && (shown.y..shown.y + shown.height).contains(&midpoint.y)
                {
                    controls.push(self.midpoint_control(id, midpoint, bent.as_ref(), cx));
                }
            }
        }
        let lines = &mut self.dock_state.relation_lines;
        lines.drawn = drawn;
        for of in [&mut lines.hovered, &mut lines.midpoint, &mut lines.left] {
            of.take_if(|id| !lines.drawn.iter().any(|(drawn, _)| drawn == id));
        }
        let layer = (!lines.drawn.is_empty()).then(|| {
            let theme = &cx.cate().app;
            let groups = [
                (idle, theme.text_muted, 1.25),
                (emphasized, theme.accent, 1.75),
            ];
            let camera = self.origin;
            let follow = cx.listener(Self::follow_line_pointer);
            let lines = canvas(
                |_, _, _| (),
                move |world, (), window, _| {
                    // GPUI's stroked path uses a 16-bit vertex buffer. Batch
                    // nearby work without making one dense canvas exhaust the
                    // shared path.
                    for (curves, color, stroke) in &groups {
                        for batch in curves.chunks(8) {
                            paint_curves(world.origin, camera, batch, px(*stroke), *color, window);
                        }
                    }
                },
            )
            .absolute()
            .size_0();
            let pointer = canvas(
                |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
                move |_, hitbox, window, _| {
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                        if phase == DispatchPhase::Capture {
                            // The toolbar and other cover takes the pointer.
                            let at = hitbox.is_hovered(window).then_some(event.position);
                            let at = at.filter(|_| event.pressed_button.is_none());
                            follow(&at, window, cx);
                        }
                    });
                },
            )
            .absolute()
            .inset_0();
            (lines.into_any_element(), pointer.into_any_element())
        });
        let (lines, pointer) = layer.unzip();
        RelationLayer {
            lines,
            pointer,
            controls,
            connected,
        }
    }

    /// Notes which line or midpoint the pointer is on. The canvas draws again
    /// only when that changes.
    fn follow_line_pointer(
        &mut self,
        at: &Option<gpui_kit::Point<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let at = at
            .map(|at| self.world_point(at))
            .filter(|_| self.dock_state.relation_drag.is_none())
            .filter(|at| !self.on_a_node(*at, window));
        let lines = &self.dock_state.relation_lines;
        // The last one drawn is on top.
        let find = |on: &dyn Fn(Point, &ConnectionCurve) -> bool| {
            let mut lines = lines.drawn.iter().rev();
            let (id, _) = lines.find(|(_, curve)| at.is_some_and(|at| on(at, curve)))?;
            Some(id.clone())
        };
        let midpoint = find(&|at, curve| {
            (at.x - curve.midpoint.x).hypot(at.y - curve.midpoint.y) <= MIDPOINT_REACH
        });
        let hovered = midpoint
            .is_none()
            .then(|| find(&|at, curve| curve.distance_to(at) <= LINE_REACH))
            .flatten();
        if lines.hovered == hovered && lines.midpoint == midpoint {
            return;
        }
        let lines = &mut self.dock_state.relation_lines;
        if lines.midpoint != midpoint {
            lines.left = std::mem::replace(&mut lines.midpoint, midpoint);
        }
        lines.hovered = hovered;
        cx.notify();
    }

    fn on_a_node(&self, at: Point, window: &Window) -> bool {
        let at = self
            .world(window)
            .and_then(|world| world.screen_to_canvas(at));
        self.canvas().zip(at).is_some_and(|(canvas, at)| {
            canvas.nodes.values().any(|node| {
                let Rect {
                    x,
                    y,
                    width,
                    height,
                } = node.rect;
                (x..=x + width).contains(&at.x) && (y..=y + height).contains(&at.y)
            })
        })
    }

    /// A press on a line does nothing to the canvas behind it.
    pub(super) fn on_a_line(&self) -> bool {
        self.dock_state.relation_lines.hovered.is_some()
    }

    /// The control in the middle of a line: a click removes the connection, a
    /// drag bends it. It shows only near the pointer, with the keyboard on it
    /// and while it is dragged.
    fn midpoint_control(
        &self,
        id: &RelationId,
        midpoint: Point,
        bent: Option<&RelationId>,
        cx: &Context<Self>,
    ) -> AnyElement {
        const HINT: &str = "Click to remove, drag to bend";
        let lines = &self.dock_state.relation_lines;
        let dragged = bent == Some(id);
        let near = dragged || lines.midpoint.as_ref() == Some(id);
        let faded = near || lines.left.as_ref() == Some(id);
        let theme = &cx.cate().app;
        let ring = BoxShadow {
            color: hsla(0.0, 0.0, 1.0, 0.06),
            offset: point(px(0.0), px(0.0)),
            blur_radius: px(0.0),
            spread_radius: px(1.0),
            inset: false,
        };
        let (primary, pressed, removed) = (theme.text_primary, id.clone(), id.clone());
        let control = div()
            .id(format!("canvas-relation-{}", id.as_str()))
            .role(Role::Button)
            .aria_label("Remove connection")
            .aria_description(HINT)
            .tab_index(0)
            .absolute()
            .left(px((midpoint.x - CONTROL / 2.0) as f32))
            .top(px((midpoint.y - CONTROL / 2.0) as f32))
            .size(px(CONTROL as f32))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.0))
            .bg(theme.surface[1].opacity(0.8))
            .shadow(vec![ring])
            .text_color(theme.text_secondary)
            .focus_visible(|control| control.opacity(1.0))
            // Elsewhere the pointer is on what lies over it.
            .when(near, |control| {
                control
                    .cursor(if dragged {
                        CursorStyle::ClosedHand
                    } else {
                        CursorStyle::OpenHand
                    })
                    .hover(move |control| control.text_color(primary))
                    .when(!dragged, |control| control.tip(HINT))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, event, window, cx| {
                            view.begin_relation_bend(&pressed, midpoint, event, window, cx);
                        }),
                    )
            })
            .on_click(cx.listener(move |view, event: &ClickEvent, _, cx| {
                if event.is_keyboard() {
                    cx.stop_propagation();
                    view.remove_connection(&removed);
                }
            }))
            .child(
                Icon::default()
                    .path(Glyph::Close.path())
                    .size(px(CONTROL_ICON)),
            );
        if !faded {
            return control.opacity(0.0).into_any_element();
        }
        control
            .with_animation(
                format!("canvas-relation-fade-{}-{near}", id.as_str()),
                Animation::new(CONTROL_FADE),
                move |control, done| control.opacity(if near { done } else { 1.0 - done }),
            )
            .into_any_element()
    }

    fn begin_relation_bend(
        &mut self,
        id: &RelationId,
        midpoint: Point,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        let (Some(epoch), Some(canvas), Some(expected)) = (
            self.editable_epoch().cloned(),
            self.canvas.clone(),
            self.document.relations.get(id).cloned(),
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
            start: in_window(event.position, window),
            origin: midpoint,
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
        _: &mut Window,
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
        } else if bend.waypoint.is_none() {
            self.remove_connection(&bend.id);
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

    /// The panels `panel` can connect to, each as a row that connects it.
    pub(super) fn connection_rows(&self, panel: &PanelId, cx: &Context<Self>) -> Vec<MenuRow> {
        self.connection_targets(panel)
            .into_iter()
            .map(|(target, title)| {
                let (source, picked) = (panel.clone(), target.clone());
                MenuRow::new(
                    format!("connect-{}", target.as_str()),
                    title.to_owned(),
                    cx.listener(move |view, _: &Picked, _, cx| {
                        view.connect_panels(source.clone(), picked.clone(), None);
                        cx.notify();
                    }),
                )
            })
            .collect()
    }

    pub(in crate::native_ui) fn update_relations_enabled(
        &mut self,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        if self.relations_enabled != enabled {
            self.relations_enabled = enabled;
            cx.notify();
        }
    }

    /// Whether relations are on and `panel` takes part in them.
    pub(super) fn may_connect(&self, panel: &PanelId) -> bool {
        let record = self.document.panels.get(panel);
        self.relations_enabled
            && self.editable_epoch().is_some()
            && record.is_some_and(|record| record.kind.takes_part_in_relations())
    }

    /// The way context would flow between two panels, when either can get it.
    fn relation_way(&self, a: &PanelId, b: &PanelId) -> Option<(RelationEnd, RelationEnd)> {
        let (a, b) = (a.clone().into(), b.clone().into());
        let (from, to) = self.document.relation_way(&a, &b)?;
        Some((from.clone(), to.clone()))
    }

    /// Whether these panels can be connected.
    pub(super) fn may_connect_to(&self, source: &PanelId, target: &PanelId) -> bool {
        self.may_connect(target) && self.relation_way(source, target).is_some()
    }

    /// Every panel of the workspace that `source` can connect to and is not
    /// connected to that way yet, with its title.
    pub(super) fn connection_targets(&self, source: &PanelId) -> Vec<(&PanelId, &str)> {
        if !self.may_connect(source) {
            return Vec::new();
        }
        let others = self.document.panels.iter().filter(|(panel, _)| {
            self.may_connect_to(source, panel)
                && self
                    .relation_way(source, panel)
                    .is_some_and(|(from, to)| self.document.relation_between(&from, &to).is_none())
        });
        others
            .map(|(panel, record)| {
                let title = record.title.as_str();
                (
                    panel,
                    if title.is_empty() {
                        panel.as_str()
                    } else {
                        title
                    },
                )
            })
            .collect()
    }

    /// Connects `a` to `b`, through `sides` when a drop chose them, the way
    /// context can flow. Panels already connected that way get those sides.
    pub(super) fn connect_panels(
        &mut self,
        a: PanelId,
        b: PanelId,
        sides: Option<(cate_model::Side, cate_model::Side)>,
    ) {
        let (Some(id), Some((from, to))) = (new_relation_id(), self.relation_way(&a, &b)) else {
            return;
        };
        let sides = if from.panel() == Some(&a) {
            sides
        } else {
            sides.map(|(a, b)| (b, a))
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
        let Some(epoch) = self.editable_epoch().cloned() else {
            return;
        };
        let (reply, _) = oneshot::channel();
        let request = Request::Relation {
            folder: self.folder.clone(),
            change: Box::new(RelationChange {
                epoch,
                id,
                expected,
                replacement,
            }),
            reply,
        };
        self.layout_send_failed = self.requests.try_send(request).is_err();
    }
}

pub(super) fn list_panels(rows: Vec<MenuRow>, at: At, window: &mut Window, cx: &mut App) {
    let menu = Menu {
        id: "canvas-connection-menu".into(),
        label: "Connection Menu".into(),
        groups: vec![rows],
        at,
    };
    show_menu(menu, window, cx);
}

pub(super) fn new_relation_id() -> Option<RelationId> {
    let mut nonce = [0u8; 16];
    cate_foundation::fill_random(&mut nonce).ok()?;
    RelationId::new(format!("relation-{:032x}", u128::from_le_bytes(nonce))).ok()
}

fn paint_curves(
    world: gpui_kit::Point<Pixels>,
    camera: Point,
    curves: &[ConnectionCurve],
    stroke: Pixels,
    color: Hsla,
    window: &mut Window,
) {
    // A neutral curve with an arrowhead at its target.
    let place =
        |at: Point| world + point(px((camera.x + at.x) as f32), px((camera.y + at.y) as f32));
    let mut path = PathBuilder::stroke(stroke);
    for curve in curves {
        path.move_to(place(curve.start));
        for [a, b, end] in curve.segments {
            path.cubic_bezier_to(place(end), place(a), place(b));
        }
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
    let mut arrows = PathBuilder::fill();
    for curve in curves {
        let [tip, left, right] = curve.arrow;
        arrows.move_to(place(tip));
        arrows.line_to(place(left));
        arrows.line_to(place(right));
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
                from: PanelId::new("source").unwrap().into(),
                to: PanelId::new("target").unwrap().into(),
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
