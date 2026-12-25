use super::{CanvasViewport, center};
use cate_model::{
    Canvas, Dock, DockId, Document, NodeId, PanelId, PanelSize, Point, Rect, Relation, RelationId,
    Side,
};
use std::collections::{BTreeMap, BTreeSet};

pub struct CanvasRelation<'a> {
    pub id: &'a RelationId,
    pub relation: &'a Relation,
    /// The nodes it joins, from source to target.
    pub nodes: [&'a NodeId; 2],
    pub curve: ConnectionCurve,
}

/// A connection's curve: a cubic from edge to edge, bent through a point by
/// raising it to degree five and moving its two inner controls.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ConnectionCurve {
    controls: [Point; 6],
    pub start: Point,
    /// Each segment contains two control points followed by its end point.
    pub segments: [[Point; 3]; 4],
    pub midpoint: Point,
    /// The arrowhead at the target end (tip, then the two back corners)
    /// that shows the relation's direction.
    pub arrow: [Point; 3],
}

impl ConnectionCurve {
    fn new(controls: [Point; 6], arrow: [Point; 3]) -> Self {
        const STEP: f64 = 0.25;
        let segments = std::array::from_fn(|index| {
            let from = index as f64 * STEP;
            let ((start, leaving), (end, arriving)) =
                (along(&controls, from), along(&controls, from + STEP));
            [
                offset(start, leaving, STEP / 3.0),
                offset(end, arriving, -STEP / 3.0),
                end,
            ]
        });
        Self {
            controls,
            start: controls[0],
            segments,
            midpoint: along(&controls, 0.5).0,
            arrow,
        }
    }

    /// Moves the midpoint, leaving the ends and their directions unchanged.
    pub fn move_midpoint(&mut self, to: Point) {
        // At the middle the two inner controls weigh 20/32 together.
        let way = Point {
            x: (to.x - self.midpoint.x) * 1.6,
            y: (to.y - self.midpoint.y) * 1.6,
        };
        for inner in &mut self.controls[2..4] {
            *inner = offset(*inner, way, 1.0);
        }
        *self = Self::new(self.controls, self.arrow);
        self.midpoint = to;
        self.segments[1][2] = to;
    }

    /// Bends the curve this far to one side of its way.
    fn pass_beside(&mut self, by: f64) {
        let end = self.segments[3][2];
        let (x, y) = (end.x - self.start.x, end.y - self.start.y);
        let aside = Point { x: -y, y: x };
        let length = distance(self.start, end).max(1.0);
        self.move_midpoint(offset(self.midpoint, aside, by / length));
    }

    /// How far `at` is from the curve.
    pub fn distance_to(&self, at: Point) -> f64 {
        const STEPS: u32 = 32;
        let mut nearest = f64::INFINITY;
        let mut last = self.start;
        for step in 1..=STEPS {
            let next = along(&self.controls, f64::from(step) / f64::from(STEPS)).0;
            let (x, y) = (next.x - last.x, next.y - last.y);
            let length = (x * x + y * y).max(f64::MIN_POSITIVE);
            let part = ((at.x - last.x) * x + (at.y - last.y) * y) / length;
            let nearby = offset(last, Point { x, y }, part.clamp(0.0, 1.0));
            nearest = nearest.min(distance(nearby, at));
            last = next;
        }
        nearest
    }

    /// Whether any of it may lie in a view of this size.
    fn meets(&self, width: f64, height: f64) -> bool {
        let within = |value: fn(&Point) -> f64, size: f64| {
            let values = self.controls.iter().map(value);
            values.clone().fold(f64::INFINITY, f64::min) < size
                && values.fold(f64::NEG_INFINITY, f64::max) > 0.0
        };
        within(|point| point.x, width) && within(|point| point.y, height)
    }
}

/// The point at `t` of the curve with these controls, and its derivative.
fn along(controls: &[Point; 6], t: f64) -> (Point, Point) {
    let mut points = *controls;
    for level in (2..6).rev() {
        for index in 0..level {
            points[index] = between(points[index], points[index + 1], t);
        }
    }
    let [a, b, ..] = points;
    let derivative = Point {
        x: 5.0 * (b.x - a.x),
        y: 5.0 * (b.y - a.y),
    };
    (between(a, b, t), derivative)
}

impl CanvasViewport {
    pub fn visible_relations<'a>(
        self,
        canvas: &'a Canvas,
        document: &'a Document,
    ) -> impl Iterator<Item = CanvasRelation<'a>> {
        self.visible_relations_with_preview(canvas, document, None)
    }

    pub fn visible_relations_with_preview<'a>(
        self,
        canvas: &'a Canvas,
        document: &'a Document,
        preview: Option<(&'a NodeId, Rect)>,
    ) -> impl Iterator<Item = CanvasRelation<'a>> {
        self.projected_relations(
            canvas,
            document,
            move |id| {
                preview
                    .filter(|(moved, _)| *moved == id)
                    .map(|(_, rect)| rect)
            },
            |_| None,
        )
    }

    /// The relations in view between shown tabs of distinct nodes, one for
    /// each pair of nodes and direction. `shown` is this client's tab choice
    /// for a stack; without one its first tab shows. A relation addressed to a
    /// covered tab has no visible end.
    pub fn projected_relations<'a>(
        self,
        canvas: &'a Canvas,
        document: &'a Document,
        preview: impl Fn(&NodeId) -> Option<Rect> + 'a,
        shown: impl Fn(&DockId) -> Option<&'a PanelId>,
    ) -> impl Iterator<Item = CanvasRelation<'a>> {
        let mut panels = BTreeMap::new();
        if !document.relations.is_empty() && canvas.nodes.len() > 1 {
            for (id, node) in &canvas.nodes {
                let rect = preview(id).unwrap_or(node.rect);
                index_panels(&node.dock, id, rect, &shown, &mut panels);
            }
        }
        let shown = document.relations.iter().filter_map(|(id, relation)| {
            let &from = panels.get(relation.from.panel()?)?;
            let &to = panels.get(relation.to.panel()?)?;
            Some((id, relation, from, to))
        });
        let ways: BTreeSet<_> = shown
            .clone()
            .map(|(_, _, (from, _), (to, _))| (from, to))
            .collect();
        let mut pairs = BTreeMap::new();
        for (id, relation, (from_node, from), (to_node, to)) in shown {
            if from_node == to_node {
                continue;
            }
            let Some(mut curve) = self.connection(from, to, relation) else {
                continue;
            };
            if relation.waypoint.is_none() && ways.contains(&(to_node, from_node)) {
                curve.pass_beside(PAIR_BEND * self.zoom);
            }
            if curve.meets(self.width, self.height) {
                let relation = CanvasRelation {
                    id,
                    relation,
                    nodes: [from_node, to_node],
                    curve,
                };
                pairs.insert((from_node, to_node), relation);
            }
        }
        pairs.into_values()
    }

    /// Keeps a point of a curve representable by the native tessellator, also
    /// for a far node or waypoint.
    pub fn drawable(self, point: Point) -> Point {
        Point {
            x: point
                .x
                .clamp(-FARTHEST * self.width, (FARTHEST + 1.0) * self.width),
            y: point
                .y
                .clamp(-FARTHEST * self.height, (FARTHEST + 1.0) * self.height),
        }
    }

    fn connection(self, from: Rect, to: Rect, relation: &Relation) -> Option<ConnectionCurve> {
        if distance(center(from), center(to)) < 1.0 {
            return None;
        }
        let (source, target) = anchors(from, relation.from_side)
            .flat_map(|source| anchors(to, relation.to_side).map(move |target| (source, target)))
            .min_by(|(a, b), (c, d)| distance(a.at, b.at).total_cmp(&distance(c.at, d.at)))?;
        let project = |at| {
            let point = self.canvas_to_screen(at)?;
            Some(self.drawable(point))
        };
        let start = project(source.at)?;
        let end = project(target.at)?;
        let bend = (distance(start, end) * 0.25).min(80.0 * self.zoom);
        let control_a = offset(start, source.normal, bend);
        let control_b = offset(end, target.normal, bend);
        let controls = [
            start,
            between(start, control_a, 0.6),
            blend([(start, 0.1), (control_a, 0.6), (control_b, 0.3)]),
            blend([(control_a, 0.3), (control_b, 0.6), (end, 0.1)]),
            between(end, control_b, 0.6),
            end,
        ];
        let mut curve = ConnectionCurve::new(controls, arrowhead(end, target.normal, self.zoom));
        if let Some(waypoint) = relation.waypoint {
            curve.move_midpoint(project(waypoint)?);
        }
        Some(curve)
    }
}

/// How many views away a curve may reach.
const FARTHEST: f64 = 8.0;

/// How far each of two curves between the same nodes, one each way, passes
/// beside the straight one, in canvas units.
const PAIR_BEND: f64 = 24.0;

const ARROW_LENGTH: f64 = 8.0;
const ARROW_HALF_WIDTH: f64 = 4.0;

/// An arrowhead whose tip is `end`, pointing into the side the curve enters
/// by (the curve leaves `end` along that side's `normal`).
fn arrowhead(end: Point, normal: Point, zoom: f64) -> [Point; 3] {
    let back = offset(end, normal, ARROW_LENGTH * zoom);
    let across = Point {
        x: -normal.y,
        y: normal.x,
    };
    [
        end,
        offset(back, across, ARROW_HALF_WIDTH * zoom),
        offset(back, across, -ARROW_HALF_WIDTH * zoom),
    ]
}

/// From a panel's edge to the end of a connection being dragged.
const DRAG_GAP: f64 = 8.0;
/// Around a panel, what still counts as dropping a connection on it.
const TARGET_SLOP: f64 = 16.0;

/// Whether a connection dropped at `at` ends on `rect`.
pub fn takes_connection(rect: Rect, at: Point) -> bool {
    at.x >= rect.x - TARGET_SLOP
        && at.y >= rect.y - TARGET_SLOP
        && at.x <= rect.x + rect.width + TARGET_SLOP
        && at.y <= rect.y + rect.height + TARGET_SLOP
}

/// The side across from `side`.
pub fn opposite(side: Side) -> Side {
    match side {
        Side::Top => Side::Bottom,
        Side::Right => Side::Left,
        Side::Bottom => Side::Top,
        Side::Left => Side::Right,
    }
}

impl CanvasViewport {
    /// The curve of a connection dragged from `source` to `pointer`, or to
    /// the facing side of the `target` it would drop on: its start, two
    /// controls and end on the screen.
    pub fn dragged_connection(
        self,
        source: Rect,
        target: Option<Rect>,
        pointer: Point,
    ) -> Option<[Point; 4]> {
        let end = target.unwrap_or(Rect {
            x: pointer.x,
            y: pointer.y,
            width: 0.0,
            height: 0.0,
        });
        let from_side = facing_side(source, end);
        let to_side = target.map_or(opposite(from_side), |target| facing_side(target, source));
        let start = self.canvas_to_screen(beside(source, from_side, DRAG_GAP))?;
        let end = self
            .canvas_to_screen(target.map_or(pointer, |target| beside(target, to_side, DRAG_GAP)))?;
        let bend = (distance(start, end) * 0.25).min(80.0);
        Some([
            start,
            offset(start, normal(from_side), bend),
            offset(end, normal(to_side), bend),
            end,
        ])
    }
}

/// The direction out of a rect through `side`.
fn normal(side: Side) -> Point {
    let (x, y) = match side {
        Side::Left => (-1.0, 0.0),
        Side::Top => (0.0, -1.0),
        Side::Right => (1.0, 0.0),
        Side::Bottom => (0.0, 1.0),
    };
    Point { x, y }
}

/// From a panel's edge to the centre of its port, clear of the resize band.
const PORT_GAP: f64 = 14.0;
/// How near the pointer comes to a port that then shows.
const PORT_REACH: f64 = 80.0;

/// Where a port or a connection's end sits: `gap` outside the middle of
/// `rect`'s edge on `side`.
pub fn beside(rect: Rect, side: Side, gap: f64) -> Point {
    let Point { x, y } = center(rect);
    match side {
        Side::Top => Point { x, y: rect.y - gap },
        Side::Right => Point {
            x: rect.x + rect.width + gap,
            y,
        },
        Side::Bottom => Point {
            x,
            y: rect.y + rect.height + gap,
        },
        Side::Left => Point { x: rect.x - gap, y },
    }
}

/// The centre of `rect`'s port on `side`.
pub fn port(rect: Rect, side: Side) -> Point {
    beside(rect, side, PORT_GAP)
}

/// The side whose port a pointer at `at` shows: the closest of the four, once
/// the pointer is within reach of it (legacy `nearestPort`).
pub fn nearest_port(rect: Rect, at: Point) -> Option<Side> {
    let away = |side| distance(port(rect, side), at);
    let mut best = Side::Top;
    for side in [Side::Right, Side::Bottom, Side::Left] {
        if away(side) < away(best) {
            best = side;
        }
    }
    (away(best) <= PORT_REACH).then_some(best)
}

/// The side of `from` that faces `to` (a point is an empty rect): the axis
/// on which they are further apart relative to their sizes (legacy
/// `facingSide`).
pub fn facing_side(from: Rect, to: Rect) -> Side {
    let (a, b) = (center(from), center(to));
    let dx = (b.x - a.x) / ((from.width + to.width) / 2.0).max(1.0);
    let dy = (b.y - a.y) / ((from.height + to.height) / 2.0).max(1.0);
    if dx.abs() >= dy.abs() {
        if dx >= 0.0 { Side::Right } else { Side::Left }
    } else if dy >= 0.0 {
        Side::Bottom
    } else {
        Side::Top
    }
}

/// Where a new node of `size` goes so a connection entering it by `side` ends
/// exactly at `end` (legacy `panelPlacementAtConnectionEnd`).
pub fn node_at_connection_end(end: Point, size: PanelSize, side: Side) -> Rect {
    let PanelSize { width, height } = size;
    let (x, y) = match side {
        Side::Left => (end.x, end.y - height / 2.0),
        Side::Right => (end.x - width, end.y - height / 2.0),
        Side::Top => (end.x - width / 2.0, end.y),
        Side::Bottom => (end.x - width / 2.0, end.y - height),
    };
    Rect {
        x,
        y,
        width,
        height,
    }
}

fn index_panels<'a>(
    dock: &'a Dock,
    node: &'a NodeId,
    rect: Rect,
    shown: &impl Fn(&DockId) -> Option<&'a PanelId>,
    panels: &mut BTreeMap<&'a PanelId, (&'a NodeId, Rect)>,
) {
    match dock {
        Dock::Stack { id, panels: ids } => {
            let tab = shown(id)
                .and_then(|chosen| ids.iter().find(|panel| *panel == chosen))
                .or_else(|| ids.first());
            panels.extend(tab.map(|id| (id, (node, rect))));
        }
        Dock::Split { children, .. } => {
            for child in children {
                index_panels(child, node, rect, shown, panels);
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Anchor {
    at: Point,
    normal: Point,
}

fn anchors(rect: Rect, side: Option<Side>) -> impl Iterator<Item = Anchor> {
    [Side::Left, Side::Top, Side::Right, Side::Bottom]
        .into_iter()
        .filter(move |candidate| side.is_none_or(|side| side == *candidate))
        .map(move |side| Anchor {
            at: beside(rect, side, 0.0),
            normal: normal(side),
        })
}

fn distance(a: Point, b: Point) -> f64 {
    (a.x - b.x).hypot(a.y - b.y)
}

fn offset(point: Point, direction: Point, magnitude: f64) -> Point {
    Point {
        x: point.x + direction.x * magnitude,
        y: point.y + direction.y * magnitude,
    }
}

fn between(a: Point, b: Point, t: f64) -> Point {
    Point {
        x: a.x + (b.x - a.x) * t,
        y: a.y + (b.y - a.y) * t,
    }
}

fn blend(parts: [(Point, f64); 3]) -> Point {
    let origin = Point { x: 0.0, y: 0.0 };
    parts
        .into_iter()
        .fold(origin, |sum, (point, weight)| offset(sum, point, weight))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::{CanvasNode, DockId};

    fn node(id: &str, x: f64, panels: &[&str]) -> (NodeId, CanvasNode) {
        let dock = Dock::Stack {
            id: DockId::new(id).unwrap(),
            panels: panels.iter().map(|id| PanelId::new(*id).unwrap()).collect(),
        };
        (
            NodeId::new(id).unwrap(),
            CanvasNode {
                creation: 0,
                rect: Rect {
                    x,
                    y: 0.0,
                    width: 40.0,
                    height: 40.0,
                },
                dock,
            },
        )
    }

    fn relation(to: &str) -> Relation {
        Relation {
            from: PanelId::new("a").unwrap().into(),
            to: PanelId::new(to).unwrap().into(),
            from_side: None,
            to_side: None,
            waypoint: None,
        }
    }

    #[test]
    fn a_dropped_connection_ends_where_its_new_node_begins() {
        let end = Point { x: 300.0, y: 300.0 };
        let size = PanelSize {
            width: 100.0,
            height: 80.0,
        };
        for side in [Side::Left, Side::Top, Side::Right, Side::Bottom] {
            let rect = node_at_connection_end(end, size, side);
            assert_eq!((rect.width, rect.height), (100.0, 80.0));
            assert_eq!(beside(rect, side, 0.0), end, "{side:?}");
        }
    }

    #[test]
    fn a_pointer_shows_the_nearest_port_within_reach() {
        let rect = Rect {
            x: 100.0,
            y: 100.0,
            width: 200.0,
            height: 100.0,
        };
        for (x, y, side) in [
            (320.0, 130.0, Some(Side::Right)),
            (290.0, 150.0, Some(Side::Right)),
            (170.0, 80.0, Some(Side::Top)),
            (60.0, 160.0, Some(Side::Left)),
            (200.0, 214.0, Some(Side::Bottom)),
            (394.0, 150.0, Some(Side::Right)),
            (395.0, 150.0, None),
        ] {
            assert_eq!(nearest_port(rect, Point { x, y }), side, "({x}, {y})");
        }
        assert_eq!(port(rect, Side::Right), Point { x: 314.0, y: 150.0 });
        assert_eq!(port(rect, Side::Top), Point { x: 200.0, y: 86.0 });
        // The middle of a large panel is out of reach of every port.
        let large = Rect {
            x: 0.0,
            y: 0.0,
            width: 600.0,
            height: 400.0,
        };
        assert_eq!(nearest_port(large, Point { x: 300.0, y: 200.0 }), None);
    }

    #[test]
    fn a_dragged_connection_ends_at_the_pointer_or_the_side_facing_its_source() {
        let rect = |x| Rect {
            x,
            y: 100.0,
            width: 200.0,
            height: 100.0,
        };
        let viewport = CanvasViewport::new(Point { x: 0.0, y: 0.0 }, 2.0, 2000.0, 800.0).unwrap();
        let (source, target) = (rect(100.0), rect(700.0));
        let point = |x, y| Point { x, y };
        assert_eq!(
            viewport.dragged_connection(source, None, point(408.0, 150.0)),
            Some([
                point(616.0, 300.0),
                point(666.0, 300.0),
                point(766.0, 300.0),
                point(816.0, 300.0)
            ])
        );
        assert_eq!(
            viewport.dragged_connection(source, Some(target), point(800.0, 120.0)),
            Some([
                point(616.0, 300.0),
                point(696.0, 300.0),
                point(1304.0, 300.0),
                point(1384.0, 300.0)
            ])
        );
        assert!(takes_connection(target, point(684.0, 84.0)));
        assert!(!takes_connection(target, point(683.0, 150.0)));
    }

    #[test]
    fn the_facing_side_follows_the_wider_relative_gap() {
        let source = Rect {
            x: 0.0,
            y: 0.0,
            width: 100.0,
            height: 100.0,
        };
        let point = |x, y| Rect {
            x,
            y,
            width: 0.0,
            height: 0.0,
        };
        assert_eq!(facing_side(source, point(300.0, 60.0)), Side::Right);
        assert_eq!(facing_side(source, point(-200.0, 40.0)), Side::Left);
        assert_eq!(facing_side(source, point(60.0, 400.0)), Side::Bottom);
        assert_eq!(facing_side(source, point(40.0, -300.0)), Side::Top);
    }

    #[test]
    fn projects_one_line_in_view_for_each_pair_of_nodes_and_direction() {
        let canvas = Canvas {
            nodes: [
                node("first", 0.0, &["a", "sibling"]),
                node("second", 100.0, &["b"]),
                node("third", 500.0, &["offscreen"]),
            ]
            .into_iter()
            .collect(),
            ..Default::default()
        };
        let mut document = Document::default();
        for id in ["b", "sibling", "offscreen", "other-canvas"] {
            document
                .relations
                .insert(RelationId::new(id).unwrap(), relation(id));
        }
        let again = Relation {
            from: PanelId::new("sibling").unwrap().into(),
            ..relation("b")
        };
        let id = RelationId::new("again").unwrap();
        document.relations.insert(id, again);
        let back = Relation {
            from: PanelId::new("b").unwrap().into(),
            ..relation("a")
        };
        document
            .relations
            .insert(RelationId::new("c-back").unwrap(), back);
        // A line from an area is not drawn yet, and hides no other.
        let area = Relation {
            from: cate_model::RelationEnd::Area {
                id: cate_model::AreaId::new("area").unwrap(),
                port: cate_model::AreaPort::Out,
            },
            ..relation("b")
        };
        document
            .relations
            .insert(RelationId::new("z").unwrap(), area);
        let viewport = CanvasViewport::new(Point { x: 0.0, y: 0.0 }, 1.0, 200.0, 150.0).unwrap();
        let visible: Vec<_> = viewport.visible_relations(&canvas, &document).collect();
        // The line to a node out of view leaves the view.
        let ids: Vec<_> = visible.iter().map(|line| line.id.as_str()).collect();
        assert_eq!(ids, ["b", "offscreen", "c-back"]);
        let nodes = visible[0].nodes.map(NodeId::as_str);
        assert_eq!(nodes, ["first", "second"]);
        assert_eq!(visible[0].curve.start, Point { x: 40.0, y: 20.0 });
        assert_eq!(visible[0].curve.segments[3][2], Point { x: 100.0, y: 20.0 });
        // Lines both ways pass beside each other.
        assert_eq!(visible[0].curve.midpoint, Point { x: 70.0, y: 44.0 });
        assert_eq!(visible[2].curve.midpoint, Point { x: 70.0, y: -4.0 });
    }

    #[test]
    fn honors_explicit_sides_and_waypoint_under_pan_and_zoom() {
        let viewport =
            CanvasViewport::new(Point { x: -10.0, y: -20.0 }, 2.0, 400.0, 200.0).unwrap();
        let relation = Relation {
            from_side: Some(Side::Bottom),
            to_side: Some(Side::Left),
            waypoint: Some(Point { x: 66.0, y: 70.0 }),
            ..relation("b")
        };
        let curve = viewport
            .connection(
                node("first", 0.0, &["a"]).1.rect,
                node("second", 100.0, &["b"]).1.rect,
                &relation,
            )
            .unwrap();
        assert_eq!(curve.start, Point { x: 60.0, y: 120.0 });
        assert_eq!(curve.midpoint, Point { x: 152.0, y: 180.0 });
        assert_eq!(curve.segments[1][2], curve.midpoint);
        assert_eq!(curve.segments[3][2], Point { x: 220.0, y: 80.0 });
        assert_eq!(curve.segments[0][0].x, curve.start.x);
        assert!(curve.segments[0][0].y > curve.start.y);
        assert_eq!(curve.segments[3][1].y, curve.segments[3][2].y);
        assert!(curve.segments[3][1].x < curve.segments[3][2].x);
        // It is a smooth curve through that point.
        assert!(curve.distance_to(curve.midpoint) < 0.5);
        assert!(curve.distance_to(Point { x: 152.0, y: 200.0 }) > 10.0);
    }

    #[test]
    fn the_arrowhead_points_into_the_side_the_target_is_entered_by() {
        let [tip, left, right] =
            arrowhead(Point { x: 100.0, y: 50.0 }, Point { x: -1.0, y: 0.0 }, 2.0);
        assert_eq!(tip, Point { x: 100.0, y: 50.0 });
        assert_eq!(left, Point { x: 84.0, y: 42.0 });
        assert_eq!(right, Point { x: 84.0, y: 58.0 });
    }

    #[test]
    fn coincident_nodes_do_not_have_a_direction() {
        let viewport = CanvasViewport::new(Point { x: 0.0, y: 0.0 }, 1.0, 200.0, 150.0).unwrap();
        let first = node("first", 20.0, &["a"]).1;
        let second = node("second", 20.0, &["b"]).1;
        assert!(
            viewport
                .connection(first.rect, second.rect, &relation("b"))
                .is_none()
        );
    }

    #[test]
    fn node_drag_preview_moves_the_link_and_leaves_the_document_intact() {
        let (source, first) = node("first", 0.0, &["a"]);
        let original = first.rect;
        let canvas = Canvas {
            nodes: [(source.clone(), first), node("second", 100.0, &["b"])]
                .into_iter()
                .collect(),
            ..Default::default()
        };
        let mut document = Document::default();
        document
            .relations
            .insert(RelationId::new("link").unwrap(), relation("b"));
        let viewport = CanvasViewport::new(Point { x: 0.0, y: 0.0 }, 2.0, 360.0, 200.0).unwrap();
        let moved = viewport
            .translate_node(original, Point { x: 40.0, y: 0.0 })
            .unwrap();
        assert_eq!(
            moved,
            Rect {
                x: 20.0,
                ..original
            }
        );
        let preview = Some((&source, moved));
        let link = viewport
            .visible_relations_with_preview(&canvas, &document, preview)
            .next()
            .unwrap();
        assert_eq!(link.curve.start, Point { x: 120.0, y: 40.0 });
        assert_eq!(canvas.nodes[&source].rect, original);
    }

    #[test]
    #[ignore = "gap: canvas-relation-obscured-tab"]
    fn relation_appears_only_when_the_addressed_tab_is_shown() {
        let mut canvas = Canvas {
            nodes: [
                node("first", 0.0, &["a"]),
                node("second", 100.0, &["cover", "b"]),
            ]
            .into_iter()
            .collect(),
            ..Default::default()
        };
        let mut document = Document::default();
        document
            .relations
            .insert(RelationId::new("link").unwrap(), relation("b"));
        let viewport = CanvasViewport::new(Point { x: 0.0, y: 0.0 }, 1.0, 200.0, 150.0).unwrap();
        assert!(
            viewport
                .visible_relations(&canvas, &document)
                .next()
                .is_none(),
            "a relation addressed to an obscured tab has no visible endpoint"
        );
        let Dock::Stack { panels, .. } = &mut canvas
            .nodes
            .get_mut(&NodeId::new("second").unwrap())
            .unwrap()
            .dock
        else {
            panic!("target stack");
        };
        panels.swap(0, 1);
        assert!(
            viewport
                .visible_relations(&canvas, &document)
                .next()
                .is_some()
        );
    }
}
