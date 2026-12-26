//! The curve a connection is drawn as, and that placement keeps clear of.

use crate::{Point, Rect, Relation, Side};

/// Into how many pieces a curve is cut to ask where it runs.
const STEPS: u32 = 32;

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
    /// The curve of `relation` from one rect to another, on the sides it names
    /// or those that are nearest to each other. `project` puts canvas points
    /// where the curve is drawn, at `scale`.
    pub fn between(
        from: Rect,
        to: Rect,
        relation: &Relation,
        project: impl Fn(Point) -> Option<Point>,
        scale: f64,
    ) -> Option<Self> {
        if distance(from.center(), to.center()) < 1.0 {
            return None;
        }
        let (source, target) = anchors(from, relation.from_side)
            .flat_map(|source| anchors(to, relation.to_side).map(move |target| (source, target)))
            .min_by(|(a, b), (c, d)| distance(a.at, b.at).total_cmp(&distance(c.at, d.at)))?;
        let start = project(source.at)?;
        let end = project(target.at)?;
        let bend = (distance(start, end) * 0.25).min(80.0 * scale);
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
        let mut curve = ConnectionCurve::new(controls, arrowhead(end, target.normal, scale));
        if let Some(waypoint) = relation.waypoint {
            curve.move_midpoint(project(waypoint)?);
        }
        Some(curve)
    }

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
    pub fn pass_beside(&mut self, by: f64) {
        let end = self.segments[3][2];
        let (x, y) = (end.x - self.start.x, end.y - self.start.y);
        let aside = Point { x: -y, y: x };
        let length = distance(self.start, end).max(1.0);
        self.move_midpoint(offset(self.midpoint, aside, by / length));
    }

    /// Points along it, evenly spread, its ends included.
    pub fn points(&self) -> impl Iterator<Item = Point> {
        (0..=STEPS).map(|step| along(&self.controls, f64::from(step) / f64::from(STEPS)).0)
    }

    /// How far `at` is from the curve.
    pub fn distance_to(&self, at: Point) -> f64 {
        let mut nearest = f64::INFINITY;
        let mut last = self.start;
        for next in self.points().skip(1) {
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
    pub fn meets(&self, width: f64, height: f64) -> bool {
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

/// How far each of two curves between the same nodes, one each way, passes
/// beside the straight one, in canvas units.
pub const PAIR_BEND: f64 = 24.0;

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

/// The side across from `side`.
pub fn opposite(side: Side) -> Side {
    match side {
        Side::Top => Side::Bottom,
        Side::Right => Side::Left,
        Side::Bottom => Side::Top,
        Side::Left => Side::Right,
    }
}

/// The direction out of a rect through `side`.
pub fn normal(side: Side) -> Point {
    let (x, y) = match side {
        Side::Left => (-1.0, 0.0),
        Side::Top => (0.0, -1.0),
        Side::Right => (1.0, 0.0),
        Side::Bottom => (0.0, 1.0),
    };
    Point { x, y }
}

/// Where a port or a connection's end sits: `gap` outside the middle of
/// `rect`'s edge on `side`.
pub fn beside(rect: Rect, side: Side, gap: f64) -> Point {
    let Point { x, y } = rect.center();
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

    #[test]
    fn the_arrowhead_points_into_the_side_the_target_is_entered_by() {
        let [tip, left, right] =
            arrowhead(Point { x: 100.0, y: 50.0 }, Point { x: -1.0, y: 0.0 }, 2.0);
        assert_eq!(tip, Point { x: 100.0, y: 50.0 });
        assert_eq!(left, Point { x: 84.0, y: 42.0 });
        assert_eq!(right, Point { x: 84.0, y: 58.0 });
    }
}
