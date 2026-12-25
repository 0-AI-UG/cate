//! Canvas connections. Context flows along a relation from a panel, a note or
//! an area's port to another end: the canvas draws a neutral curve with an
//! arrowhead at the one that gets it. A click anywhere on the curve removes
//! it, a drag bends it. Selecting something lights up what flows into and out
//! of it, the pointer the line it is on. A click on a port (`relation_port`)
//! or "Connect to" lists what an end can connect to.

use super::WorkspaceCanvas;
use crate::native_ui::{
    design::{ActiveCateTheme, At, Glyph, Menu, MenuRow, Picked, Tipped, in_window, show_menu},
    relation_session::RelationChange,
    worker::Request,
};
use cate_desktop::{CanvasRelation, ConnectionCurve, LineEnd};
use cate_model::{
    AreaPort, Canvas, CanvasId, CanvasItemId, Dock, DockId, EpochId, NodeId, PanelId, Point, Rect,
    Relation, RelationEnd, RelationId,
    relations::{RelationTarget, relation_targets},
};
use gpui_kit::{
    AnyElement, App, ClickEvent, Context, CursorStyle, DispatchPhase, HitboxBehavior, Hsla,
    IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PathBuilder, Pixels,
    Role, Subscription, Window, canvas, component::Icon, div, point, prelude::*, px,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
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

/// What a canvas lights up for what is selected: what flows into and out of
/// each panel the nodes show and of the items.
pub(super) fn highlighted<'a>(
    document: &cate_model::Document,
    canvas: &'a cate_model::Canvas,
    selection: &BTreeSet<NodeId>,
    items: &BTreeSet<CanvasItemId>,
    shown: impl Fn(&DockId) -> Option<&'a PanelId>,
) -> cate_model::relations::RelationHighlight {
    let mut panels = Vec::new();
    for node in selection.iter().filter_map(|id| canvas.nodes.get(id)) {
        shown_panels(&node.dock, &shown, &mut panels);
    }
    let panels = panels.into_iter().map(|panel| panel.clone().into());
    cate_model::relations::relation_highlight(
        document,
        panels.chain(items.iter().flat_map(ends_of)),
    )
}

/// What a line can end at on an item: an area has its two ports.
fn ends_of(item: &CanvasItemId) -> Vec<RelationEnd> {
    match item {
        CanvasItemId::Area { id } => [AreaPort::In, AreaPort::Out]
            .map(|port| RelationEnd::Area {
                id: id.clone(),
                port,
            })
            .into(),
        CanvasItemId::Note { id } => vec![RelationEnd::Note { id: id.clone() }],
        CanvasItemId::Skill { id } => vec![RelationEnd::Skill { id: id.clone() }],
    }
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

/// From a line, what counts as on it, in canvas units like all sizes here.
const LINE_REACH: f64 = 8.0;
/// The mark on a line that shows where a click removes it.
const MARK: f64 = 16.0;
const MARK_ICON: f32 = 10.0;

/// The lines the canvas drew last and what the pointer is on.
#[derive(Default)]
pub(super) struct RelationLines {
    drawn: Vec<(RelationId, ConnectionCurve)>,
    /// The line under the pointer, and the place on it nearest to that.
    hovered: Option<(RelationId, Point)>,
    /// The items at the ends of lit lines.
    connected: BTreeSet<CanvasItemId>,
}

/// A canvas's lines, their marks and the nodes they outline; nothing while
/// relations are off.
#[derive(Default)]
pub(super) struct RelationLayer {
    /// Drawn in the canvas world, as the marks are.
    pub lines: Option<AnyElement>,
    /// Over the whole scene, below the world.
    pub pointer: Option<AnyElement>,
    pub marks: Vec<AnyElement>,
    pub connected: BTreeSet<NodeId>,
}

impl WorkspaceCanvas {
    /// Draws the canvas's relations below its nodes. What is selected lights
    /// up all that flows to and from it, a line under the pointer itself and
    /// the two ends it joins.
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
        let items = &self.dock_state.items.selected;
        let lit = highlighted(&document, canvas_shown, &self.selection, items, shown);
        let mut connected = BTreeSet::new();
        let mut connected_items: BTreeSet<_> =
            lit.ends.iter().filter_map(RelationEnd::item).collect();
        for (id, node) in &canvas_shown.nodes {
            let mut panels = Vec::new();
            shown_panels(&node.dock, &shown, &mut panels);
            let is_lit = |panel: &&PanelId| lit.ends.contains(&RelationEnd::from((*panel).clone()));
            if panels.iter().any(is_lit) {
                connected.insert(id.clone());
            }
        }
        let bend = self
            .dock_state
            .relation_bend
            .as_ref()
            .filter(|bend| bend.matches(self));
        let bent = bend.map(|bend| bend.id.clone());
        let hovered = self.dock_state.relation_lines.hovered.as_ref();
        let hovered = hovered.map(|(id, _)| id.clone());
        let (mut idle, mut emphasized, mut drawn) = (Vec::new(), Vec::new(), Vec::new());
        for CanvasRelation {
            id,
            ends,
            mut curve,
            ..
        } in world.projected_relations(
            canvas_shown,
            &document,
            |id| previews.get(id).copied(),
            |item, rect| self.live_item_rect(item, rect),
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
                for end in ends {
                    match end {
                        LineEnd::Node(node) => _ = connected.insert(node.clone()),
                        LineEnd::Item(end) => connected_items.extend(end.item()),
                    }
                }
            }
            if is_hovered || lit.relations.contains(id) {
                emphasized.push(curve);
            } else {
                idle.push(curve);
            }
            drawn.push((id.clone(), curve));
        }
        let mut marks = Vec::new();
        if self.editable_epoch().is_some() {
            let shown = world.canvas_bounds();
            let hovered = self.dock_state.relation_lines.hovered.as_ref();
            for (id, curve) in &drawn {
                let Some(midpoint) = world.screen_to_canvas(curve.midpoint) else {
                    continue;
                };
                let pointed = hovered.filter(|(hovered, _)| hovered == id);
                if pointed.is_some()
                    || (shown.x..shown.x + shown.width).contains(&midpoint.x)
                        && (shown.y..shown.y + shown.height).contains(&midpoint.y)
                {
                    let at = pointed.map(|(_, at)| *at);
                    let bent = bent.as_ref() == Some(id);
                    marks.push(self.line_mark(id, midpoint, at, bent, cx));
                }
            }
        }
        let lines = &mut self.dock_state.relation_lines;
        lines.drawn = drawn;
        lines.connected = connected_items;
        lines
            .hovered
            .take_if(|(id, _)| !lines.drawn.iter().any(|(drawn, _)| drawn == id));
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
            marks,
            connected,
        }
    }

    /// Whether an item is at the end of a lit line.
    pub(super) fn item_connected(&self, item: &CanvasItemId) -> bool {
        self.dock_state.relation_lines.connected.contains(item)
    }

    /// Notes which line the pointer is on and where. The canvas draws again
    /// only when that changes.
    fn follow_line_pointer(
        &mut self,
        at: &Option<gpui_kit::Point<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dock_state.relation_bend.is_some() {
            return;
        }
        let world = self.world(window);
        let at = at
            .map(|at| self.world_point(at))
            .filter(|_| self.dock_state.relation_drag.is_none())
            .filter(|at| !self.on_a_thing(*at, window));
        let lines = &mut self.dock_state.relation_lines;
        // The last one drawn is on top.
        let hovered = at.zip(world).and_then(|(at, world)| {
            let mut drawn = lines.drawn.iter().rev();
            let (id, curve) = drawn.find(|(_, curve)| curve.distance_to(at) <= LINE_REACH)?;
            Some((id.clone(), world.screen_to_canvas(curve.nearest_to(at))?))
        });
        if lines.hovered != hovered {
            lines.hovered = hovered;
            cx.notify();
        }
    }

    /// Whether a node or a note covers this place.
    fn on_a_thing(&self, at: Point, window: &Window) -> bool {
        let at = self
            .world(window)
            .and_then(|world| world.screen_to_canvas(at));
        self.canvas().zip(at).is_some_and(|(canvas, at)| {
            let nodes = canvas.nodes.values().map(|node| node.rect);
            let mut covers = nodes.chain(canvas.notes.values().map(|note| note.rect));
            covers.any(|rect| {
                (rect.x..=rect.x + rect.width).contains(&at.x)
                    && (rect.y..=rect.y + rect.height).contains(&at.y)
            })
        })
    }

    /// Takes a press on a line, before what lies behind it: a release in
    /// place removes the connection, a drag bends it.
    pub(super) fn press_line(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let lines = &self.dock_state.relation_lines;
        let Some((id, _)) = lines.hovered.clone() else {
            return false;
        };
        let line = lines.drawn.iter().find(|(drawn, _)| drawn == &id);
        let midpoint =
            line.and_then(|(_, curve)| self.world(window)?.screen_to_canvas(curve.midpoint));
        if let Some(midpoint) = midpoint {
            self.begin_relation_bend(&id, midpoint, event, window, cx);
        }
        true
    }

    /// The mark on a line where the pointer is on it, so a press there is one
    /// on the line. The keyboard finds it in the middle.
    fn line_mark(
        &self,
        id: &RelationId,
        midpoint: Point,
        pointed: Option<Point>,
        bent: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        const HINT: &str = "Click to remove, drag to bend";
        let at = pointed.unwrap_or(midpoint);
        let shown = pointed.is_some() && !bent;
        let removed = id.clone();
        div()
            .id(format!("canvas-relation-{}", id.as_str()))
            .role(Role::Button)
            .aria_label("Remove connection")
            .aria_description(HINT)
            .tab_index(0)
            .absolute()
            .left(px((at.x - MARK / 2.0) as f32))
            .top(px((at.y - MARK / 2.0) as f32))
            .size(px(MARK as f32))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .bg(cx.cate().app.accent)
            .text_color(cx.cate().app.text_inverse)
            .shadow_md()
            .when(!shown, |mark| mark.opacity(0.0))
            .focus_visible(|mark| mark.opacity(1.0))
            // Elsewhere the pointer is on what lies over it.
            .when(pointed.is_some(), |mark| {
                mark.cursor(CursorStyle::PointingHand)
                    .when(!bent, |mark| mark.tip(HINT))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, event, window, cx| {
                            view.press_line(event, window, cx);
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
                    .size(px(MARK_ICON)),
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

    /// Captures through release wherever the pointer goes.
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

    /// "Connect to" in a panel's menu; none without anything to connect to.
    pub(super) fn connect_rows(&self, panel: &PanelId, cx: &Context<Self>) -> Vec<MenuRow> {
        let targets = self.connection_rows(&panel.clone().into(), cx);
        if targets.is_empty() {
            return Vec::new();
        }
        vec![MenuRow::submenu(
            "panel-menu-connect",
            "Connect to",
            vec![targets],
        )]
    }

    /// What `end` can connect to, each as a row that connects it.
    pub(super) fn connection_rows(&self, end: &RelationEnd, cx: &Context<Self>) -> Vec<MenuRow> {
        let row = |RelationTarget { end: target, label }| {
            let (source, name) = (
                end.clone(),
                match &target {
                    RelationEnd::Panel { id } => id.as_str(),
                    RelationEnd::Note { id } => id.as_str(),
                    RelationEnd::Skill { id } => id.as_str(),
                    RelationEnd::Area { id, .. } => id.as_str(),
                },
            );
            MenuRow::new(
                format!("connect-{name}"),
                label,
                cx.listener(move |view, _: &Picked, _, cx| {
                    view.connect(source.clone(), target.clone(), None);
                    cx.notify();
                }),
            )
        };
        self.connection_targets(end).into_iter().map(row).collect()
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

    /// Whether relations are on and one can start at `end`: a Surface has no
    /// type yet.
    pub(super) fn may_connect(&self, end: &RelationEnd) -> bool {
        let takes_part = end.panel().is_none_or(|panel| {
            let record = self.document.panels.get(panel);
            record.is_some_and(|record| record.kind.takes_part_in_relations())
        });
        self.relations_enabled && self.editable_epoch().is_some() && takes_part
    }

    /// Whether these ends can be connected, whichever way context flows.
    pub(super) fn may_connect_to(&self, source: &RelationEnd, target: &RelationEnd) -> bool {
        self.may_connect(target) && self.document.relation_way(source, target).is_some()
    }

    /// What `source` can connect to and is not connected to yet.
    pub(super) fn connection_targets(&self, source: &RelationEnd) -> Vec<RelationTarget> {
        if !self.may_connect(source) {
            return Vec::new();
        }
        relation_targets(&self.document, source)
    }

    /// Connects `a` to `b`, through `sides` when a drop chose them, the way
    /// context can flow. Ends already connected that way get those sides.
    pub(super) fn connect(
        &mut self,
        a: RelationEnd,
        b: RelationEnd,
        sides: Option<(cate_model::Side, cate_model::Side)>,
    ) {
        let relation = directed(&self.document, &a, &b, sides);
        if let Some((id, relation)) = new_relation_id().zip(relation) {
            self.send_relation_change(id, None, Some(relation));
        }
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

/// The relation that connects `a` to `b` the way context can flow, through
/// the sides a drop chose for them.
pub(super) fn directed(
    document: &cate_model::Document,
    a: &RelationEnd,
    b: &RelationEnd,
    sides: Option<(cate_model::Side, cate_model::Side)>,
) -> Option<Relation> {
    let (from, to) = document.relation_way(a, b)?;
    let sides = if from == a {
        sides
    } else {
        sides.map(|(a, b)| (b, a))
    };
    Some(Relation {
        from: from.clone(),
        to: to.clone(),
        from_side: sides.map(|(from, _)| from),
        to_side: sides.map(|(_, to)| to),
        waypoint: None,
    })
}

pub(super) fn list_targets(rows: Vec<MenuRow>, at: At, window: &mut Window, cx: &mut App) {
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
