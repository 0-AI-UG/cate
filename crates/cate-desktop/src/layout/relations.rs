use super::{CanvasViewport, center};
use cate_model::canvas::{ConnectionCurve, PAIR_BEND, beside, normal, opposite};
use cate_model::{
    Canvas, CanvasItemId, Dock, DockId, Document, NodeId, PanelId, PanelSize, Point, Rect,
    Relation, RelationEnd, RelationId, Side,
};
use std::collections::{BTreeMap, BTreeSet};

pub struct CanvasRelation<'a> {
    pub id: &'a RelationId,
    pub relation: &'a Relation,
    /// What it joins, from source to target.
    pub ends: [LineEnd<'a>; 2],
    pub curve: ConnectionCurve,
}

/// What a line ends at on the canvas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LineEnd<'a> {
    /// The node that shows the panel.
    Node(&'a NodeId),
    /// A note, a skill or an area's port.
    Item(&'a RelationEnd),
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
            |_, rect| rect,
            |_| None,
        )
    }

    /// The relations in view between shown tabs of distinct nodes and the
    /// canvas's items, one for each pair of these and direction. `shown` is
    /// this client's tab choice for a stack; without one its first tab shows.
    /// A relation addressed to a covered tab has no visible end. `node` and
    /// `item` place what is being moved.
    pub fn projected_relations<'a>(
        self,
        canvas: &'a Canvas,
        document: &'a Document,
        node: impl Fn(&NodeId) -> Option<Rect> + 'a,
        item: impl Fn(&CanvasItemId, Rect) -> Rect,
        shown: impl Fn(&DockId) -> Option<&'a PanelId>,
    ) -> impl Iterator<Item = CanvasRelation<'a>> {
        let mut panels = BTreeMap::new();
        if !document.relations.is_empty() {
            for (id, record) in &canvas.nodes {
                let rect = node(id).unwrap_or(record.rect);
                index_panels(&record.dock, id, rect, &shown, &mut panels);
            }
        }
        let end = |end: &'a RelationEnd| match (end.panel(), end.item()) {
            (Some(panel), _) => {
                let &(node, rect) = panels.get(panel)?;
                Some((LineEnd::Node(node), rect))
            }
            (_, Some(id)) => {
                let rect = item(&id, canvas.item(&id)?.rect());
                Some((LineEnd::Item(end), rect))
            }
            _ => None,
        };
        let shown: Vec<_> = document
            .relations
            .iter()
            .filter_map(|(id, relation)| {
                Some((id, relation, end(&relation.from)?, end(&relation.to)?))
            })
            .collect();
        let ways: BTreeSet<_> = shown
            .iter()
            .map(|(_, _, (from, _), (to, _))| (*from, *to))
            .collect();
        let mut pairs = BTreeMap::new();
        for (id, relation, (from_end, from), (to_end, to)) in shown {
            if from_end == to_end {
                continue;
            }
            let Some(mut curve) = self.connection(from, to, relation) else {
                continue;
            };
            if relation.waypoint.is_none() && ways.contains(&(to_end, from_end)) {
                curve.pass_beside(PAIR_BEND * self.zoom);
            }
            if curve.meets(self.width, self.height) {
                let relation = CanvasRelation {
                    id,
                    relation,
                    ends: [from_end, to_end],
                    curve,
                };
                pairs.insert((from_end, to_end), relation);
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
        let project = |at| {
            let point = self.canvas_to_screen(at)?;
            Some(self.drawable(point))
        };
        ConnectionCurve::between(from, to, relation, project, self.zoom)
    }
}

/// How many views away a curve may reach.
const FARTHEST: f64 = 8.0;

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

/// From a panel's edge to the centre of its port, clear of the resize band.
const PORT_GAP: f64 = 14.0;
/// How near the pointer comes to a port that then shows.
const PORT_REACH: f64 = 80.0;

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

fn distance(a: Point, b: Point) -> f64 {
    (a.x - b.x).hypot(a.y - b.y)
}

fn offset(point: Point, direction: Point, magnitude: f64) -> Point {
    Point {
        x: point.x + direction.x * magnitude,
        y: point.y + direction.y * magnitude,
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
        // A line from an area that is not on this canvas hides no other.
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
        let [first, second] = ["first", "second"].map(|id| NodeId::new(id).unwrap());
        assert_eq!(
            visible[0].ends,
            [LineEnd::Node(&first), LineEnd::Node(&second)]
        );
        assert_eq!(visible[0].curve.start, Point { x: 40.0, y: 20.0 });
        assert_eq!(visible[0].curve.segments[3][2], Point { x: 100.0, y: 20.0 });
        // Lines both ways pass beside each other.
        assert_eq!(visible[0].curve.midpoint, Point { x: 70.0, y: 44.0 });
        assert_eq!(visible[2].curve.midpoint, Point { x: 70.0, y: -4.0 });
    }

    #[test]
    fn lines_join_notes_and_ports_and_follow_an_item_that_moves() {
        use cate_model::{AreaId, AreaPort, CanvasArea, CanvasNote, NoteId};
        let rect = |x, y, width, height| Rect {
            x,
            y,
            width,
            height,
        };
        let note = CanvasNote {
            rect: rect(0.0, 0.0, 40.0, 40.0),
            text: "Use pnpm".into(),
            color: None,
            author: None,
        };
        let area = CanvasArea {
            rect: rect(200.0, 0.0, 400.0, 200.0),
            title: String::new(),
            color: None,
            worktree: None,
            creation: 0,
        };
        let (note_id, area_id) = (NoteId::new("n").unwrap(), AreaId::new("z").unwrap());
        let mut canvas = Canvas {
            nodes: [node("inside", 300.0, &["b"])].into_iter().collect(),
            ..Default::default()
        };
        canvas.notes.insert(note_id.clone(), note);
        canvas.areas.insert(area_id.clone(), area);
        let port = RelationEnd::Area {
            id: area_id,
            port: AreaPort::In,
        };
        let from_note = RelationEnd::Note {
            id: note_id.clone(),
        };
        let mut document = Document::default();
        for (id, from, to) in [
            ("1", from_note.clone(), port.clone()),
            ("2", port.clone(), PanelId::new("b").unwrap().into()),
        ] {
            let line = Relation {
                from,
                to,
                ..relation("b")
            };
            document
                .relations
                .insert(RelationId::new(id).unwrap(), line);
        }
        let viewport = CanvasViewport::new(Point { x: 0.0, y: 0.0 }, 2.0, 1600.0, 600.0).unwrap();
        let moved = CanvasItemId::Note { id: note_id };
        let lines = |by: f64| {
            let item = |id: &CanvasItemId, rect: Rect| match id == &moved {
                true => rect.moved(Point { x: 0.0, y: by }),
                false => rect,
            };
            let lines = viewport.projected_relations(&canvas, &document, |_| None, item, |_| None);
            lines.collect::<Vec<_>>()
        };
        let still = lines(0.0);
        let into = still.iter().find(|line| line.id.as_str() == "1").unwrap();
        assert_eq!(into.ends, [LineEnd::Item(&from_note), LineEnd::Item(&port)]);
        assert_eq!(into.curve.start, Point { x: 80.0, y: 40.0 });
        assert_eq!(into.curve.arrow[0], Point { x: 400.0, y: 200.0 });
        // It goes on from the port to the panel in the area.
        let on = still.iter().find(|line| line.id.as_str() == "2").unwrap();
        assert_eq!(on.curve.start, Point { x: 400.0, y: 200.0 });
        let start = lines(10.0)
            .iter()
            .find(|line| line.id.as_str() == "1")
            .map(|line| line.curve.start);
        assert_eq!(start, Some(Point { x: 80.0, y: 60.0 }));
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
