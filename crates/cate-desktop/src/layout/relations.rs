use super::{CanvasViewport, center};
use cate_model::{
    Canvas, Dock, DockId, Document, NodeId, PanelId, PanelSize, Point, Rect, Relation, RelationId,
    Side, canvas::PLACEMENT_GAP,
};
use std::collections::BTreeMap;

pub struct CanvasRelation<'a> {
    pub id: &'a RelationId,
    pub relation: &'a Relation,
    pub curve: ConnectionCurve,
}

pub struct ConnectionCurve {
    pub start: Point,
    /// Each segment contains two control points followed by its end point.
    pub segments: [[Point; 3]; 2],
    pub midpoint: Point,
    /// The arrowhead at the target end (tip, then the two back corners)
    /// that shows the relation's direction.
    pub arrow: [Point; 3],
}

impl ConnectionCurve {
    /// Moves the midpoint and its adjacent controls, leaving the endpoint
    /// directions and the midpoint tangent unchanged.
    pub fn move_midpoint(&mut self, to: Point) {
        let dx = to.x - self.midpoint.x;
        let dy = to.y - self.midpoint.y;
        self.segments[0][1].x += dx;
        self.segments[0][1].y += dy;
        self.segments[0][2] = to;
        self.segments[1][0].x += dx;
        self.segments[1][0].y += dy;
        self.midpoint = to;
    }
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

    /// The relations between shown tabs of distinct visible nodes. `shown`
    /// is this client's tab choice for a stack; without one its first tab
    /// shows. A relation addressed to a covered tab has no visible end.
    pub fn projected_relations<'a>(
        self,
        canvas: &'a Canvas,
        document: &'a Document,
        preview: impl Fn(&NodeId) -> Option<Rect> + 'a,
        shown: impl Fn(&DockId) -> Option<&'a PanelId>,
    ) -> impl Iterator<Item = CanvasRelation<'a>> {
        let mut panels = BTreeMap::new();
        if !document.relations.is_empty() && canvas.nodes.len() > 1 {
            for (id, node, rect) in self.projected_node_rects(canvas, preview) {
                index_panels(&node.dock, id, rect, &shown, &mut panels);
            }
        }
        document.relations.iter().filter_map(move |(id, relation)| {
            let &(from_node, from) = panels.get(&relation.from)?;
            let &(to_node, to) = panels.get(&relation.to)?;
            if from_node == to_node {
                return None;
            }
            let curve = self.connection(from, to, relation)?;
            Some(CanvasRelation {
                id,
                relation,
                curve,
            })
        })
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
            // Keep curves representable by the native tessellator even when a
            // half-visible node or an old waypoint spans extreme coordinates.
            Some(Point {
                x: point.x.clamp(-self.width, 2.0 * self.width),
                y: point.y.clamp(-self.height, 2.0 * self.height),
            })
        };
        let gap = |side: Option<Side>| {
            if side.is_some() {
                DECLARED_PORT_GAP
            } else {
                7.0
            }
        };
        let start = project(offset(source.at, source.normal, gap(relation.from_side)))?;
        let end = project(offset(target.at, target.normal, gap(relation.to_side)))?;
        let bend = (distance(start, end) * 0.25).min(80.0 * self.zoom);
        let control_a = offset(start, source.normal, bend);
        let control_b = offset(end, target.normal, bend);
        let before = halfway(start, control_a);
        let inner = halfway(control_a, control_b);
        let after = halfway(control_b, end);
        let midpoint_a = halfway(before, inner);
        let midpoint_b = halfway(inner, after);
        let natural_midpoint = halfway(midpoint_a, midpoint_b);
        let mut curve = ConnectionCurve {
            start,
            segments: [
                [before, midpoint_a, natural_midpoint],
                [midpoint_b, after, end],
            ],
            midpoint: natural_midpoint,
            arrow: arrowhead(end, target.normal, self.zoom),
        };
        if let Some(waypoint) = relation.waypoint {
            curve.move_midpoint(project(waypoint)?);
        }
        Some(curve)
    }
}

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

/// How far beyond the edge a relation's end sits on a declared side.
const DECLARED_PORT_GAP: f64 = 12.0;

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

/// Where a new node of `size` goes so a relation ending on one of its sides
/// ends exactly at `end`, and that side (legacy
/// `panelPlacementAtConnectionEnd`). `preferred` wins when space is equal;
/// overlap with `obstacles`, area outside `visible` and lost clearance make
/// another side the better choice, in that order.
pub fn placement_at_connection_end(
    end: Point,
    size: PanelSize,
    obstacles: &[Rect],
    preferred: Side,
    visible: Option<Rect>,
) -> (Rect, Side) {
    let at = |side: Side| {
        let (x, y) = match side {
            Side::Left => (end.x + DECLARED_PORT_GAP, end.y - size.height / 2.0),
            Side::Right => (
                end.x - size.width - DECLARED_PORT_GAP,
                end.y - size.height / 2.0,
            ),
            Side::Top => (end.x - size.width / 2.0, end.y + DECLARED_PORT_GAP),
            Side::Bottom => (
                end.x - size.width / 2.0,
                end.y - size.height - DECLARED_PORT_GAP,
            ),
        };
        Rect {
            x,
            y,
            width: size.width,
            height: size.height,
        }
    };
    let score = |rect: Rect| {
        let overlap: f64 = obstacles.iter().map(|o| overlap_area(rect, *o, 0.0)).sum();
        let padded: f64 = obstacles
            .iter()
            .map(|o| overlap_area(rect, *o, PLACEMENT_GAP))
            .sum();
        let outside = visible.map_or(0.0, |visible| {
            size.width * size.height - overlap_area(rect, visible, 0.0)
        });
        overlap * 1_000_000.0 + outside * 1_000.0 + (padded - overlap)
    };
    let mut best = (at(preferred), preferred, f64::INFINITY);
    for side in [preferred, Side::Top, Side::Right, Side::Bottom, Side::Left] {
        let rect = at(side);
        let score = score(rect);
        if score < best.2 {
            best = (rect, side, score);
        }
    }
    (best.0, best.1)
}

/// The area `a` shares with `b` grown by `padding` on every side.
fn overlap_area(a: Rect, b: Rect, padding: f64) -> f64 {
    let left = a.x.max(b.x - padding);
    let top = a.y.max(b.y - padding);
    let right = (a.x + a.width).min(b.x + b.width + padding);
    let bottom = (a.y + a.height).min(b.y + b.height + padding);
    (right - left).max(0.0) * (bottom - top).max(0.0)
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

fn halfway(a: Point, b: Point) -> Point {
    Point {
        x: (a.x + b.x) / 2.0,
        y: (a.y + b.y) / 2.0,
    }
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
            from: PanelId::new("a").unwrap(),
            to: PanelId::new(to).unwrap(),
            from_side: None,
            to_side: None,
            waypoint: None,
        }
    }

    #[test]
    fn a_dropped_connection_end_places_the_port_there_and_avoids_obstacles_and_edges() {
        let end = Point { x: 300.0, y: 300.0 };
        let size = PanelSize {
            width: 100.0,
            height: 80.0,
        };
        let rect = |x, y, width, height| Rect {
            x,
            y,
            width,
            height,
        };
        let open = placement_at_connection_end(end, size, &[], Side::Left, None);
        assert_eq!(open, (rect(312.0, 260.0, 100.0, 80.0), Side::Left));
        let obstacle = rect(300.0, 200.0, 200.0, 200.0);
        let obstructed = placement_at_connection_end(end, size, &[obstacle], Side::Left, None);
        assert_eq!(obstructed, (rect(188.0, 260.0, 100.0, 80.0), Side::Right));
        let visible = rect(0.0, 0.0, 340.0, 600.0);
        let edge = placement_at_connection_end(end, size, &[], Side::Left, Some(visible));
        assert_eq!(edge, (rect(188.0, 260.0, 100.0, 80.0), Side::Right));
        // The port lands on the drop point once the relation is drawn.
        let viewport = CanvasViewport::new(Point { x: 0.0, y: 0.0 }, 1.0, 800.0, 600.0).unwrap();
        let relation = Relation {
            from_side: Some(Side::Right),
            to_side: Some(open.1),
            ..relation("b")
        };
        let curve = viewport
            .connection(rect(0.0, 260.0, 100.0, 80.0), open.0, &relation)
            .unwrap();
        assert_eq!(curve.segments[1][2], end);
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
    fn projects_only_relations_between_distinct_visible_nodes() {
        let canvas = Canvas {
            nodes: [
                node("first", 0.0, &["a", "sibling"]),
                node("second", 100.0, &["b"]),
                node("third", 500.0, &["offscreen"]),
            ]
            .into_iter()
            .collect(),
        };
        let mut document = Document::default();
        for id in ["b", "sibling", "offscreen", "other-canvas"] {
            document
                .relations
                .insert(RelationId::new(id).unwrap(), relation(id));
        }
        let viewport = CanvasViewport::new(Point { x: 0.0, y: 0.0 }, 1.0, 200.0, 150.0).unwrap();
        let visible: Vec<_> = viewport.visible_relations(&canvas, &document).collect();
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].id.as_str(), "b");
        assert_eq!(visible[0].curve.start, Point { x: 47.0, y: 20.0 });
        assert_eq!(visible[0].curve.segments[1][2], Point { x: 93.0, y: 20.0 });
        assert_eq!(visible[0].curve.midpoint, Point { x: 70.0, y: 20.0 });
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
        assert_eq!(curve.start, Point { x: 60.0, y: 144.0 });
        assert_eq!(curve.midpoint, Point { x: 152.0, y: 180.0 });
        assert_eq!(curve.segments[0][2], curve.midpoint);
        assert_eq!(curve.segments[1][2], Point { x: 196.0, y: 80.0 });
        assert_eq!(curve.segments[0][0].x, curve.start.x);
        assert!(curve.segments[0][0].y > curve.start.y);
        assert_eq!(curve.segments[1][1].y, curve.segments[1][2].y);
        assert!(curve.segments[1][1].x < curve.segments[1][2].x);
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
        assert_eq!(link.curve.start, Point { x: 134.0, y: 40.0 });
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
