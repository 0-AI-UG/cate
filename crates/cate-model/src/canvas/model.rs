//! The learned part of placement: how good a spot is for something that
//! belongs to what is at `from`. Rules decide before which spots are allowed;
//! this only ranks. The weights come from the example canvases Electron is
//! trained on (`scripts/placement-model`); take them over when they change.

use crate::{Point, Rect, Side};

/// What a new thing belongs to.
#[derive(Debug, Clone, PartialEq)]
pub struct PlacementSource {
    pub rect: Rect,
    /// The side of it the new thing goes on.
    pub side: Side,
    /// What already belongs to it in the same way (the other panels connected
    /// to it): the new one joins their line.
    pub kin: Vec<Rect>,
}

/// One per feature of `features`, in its order.
const SPOT_WEIGHTS: [f64; 16] = [
    3.449, -0.257, -3.685, -3.807, 0.326, -6.304, -6.549, 7.672, -0.227, -2.032, -1.229, -1.507,
    2.207, -4.651, -2.621, -3.942,
];
/// Distances count per this many canvas units, and no further than `FAR`.
const UNIT: f64 = 1000.0;
const FAR: f64 = 4.0;
/// How far off a line still counts as on it.
const LEVEL: f64 = 30.0;

fn right(rect: Rect) -> f64 {
    rect.x + rect.width
}

fn bottom(rect: Rect) -> f64 {
    rect.y + rect.height
}

/// `rect` turned so that `side` points right: every feature is then the same
/// for a canvas that runs left, up or down.
fn turned(rect: Rect, side: Side) -> Rect {
    let on_its_side = |x| Rect {
        x,
        y: rect.x,
        width: rect.height,
        height: rect.width,
    };
    match side {
        Side::Right => rect,
        Side::Left => Rect {
            x: -right(rect),
            ..rect
        },
        Side::Bottom => on_its_side(rect.y),
        Side::Top => on_its_side(-bottom(rect)),
    }
}

/// The space between two rects along x, along y (negative where they share a
/// run) and straight across.
fn gaps(a: Rect, b: Rect) -> (f64, f64, f64) {
    let x = (b.x - right(a)).max(a.x - right(b));
    let y = (b.y - bottom(a)).max(a.y - bottom(b));
    (x, y, x.max(0.0).hypot(y.max(0.0)))
}

/// Whether the straight way between the middles of `a` and `b` runs through
/// `rect`.
fn between(a: Rect, b: Rect, rect: Rect) -> bool {
    let (p, q) = (a.center(), b.center());
    let (mut from, mut to) = (0.0_f64, 1.0_f64);
    for (start, delta, low, high) in [
        (p.x, q.x - p.x, rect.x, right(rect)),
        (p.y, q.y - p.y, rect.y, bottom(rect)),
    ] {
        if delta == 0.0 {
            if start <= low || start >= high {
                return false;
            }
            continue;
        }
        let (enters, leaves) = ((low - start) / delta, (high - start) / delta);
        from = from.max(enters.min(leaves));
        to = to.min(enters.max(leaves));
    }
    from < to
}

fn features(at: Rect, from: &PlacementSource, things: &[Rect], lines: &[Point]) -> [f64; 16] {
    let turn = |rect| turned(rect, from.side);
    let (spot, source) = (turn(at), turn(from.rect));
    let kin: Vec<Rect> = from.kin.iter().copied().map(turn).collect();
    let (gap_x, gap_y, away) = gaps(source, spot);
    let beside = gap_x >= 0.0 && gap_y < 0.0;
    let stacked = gap_y >= 0.0 && gap_x < 0.0;
    let ahead = beside && spot.x >= source.x;
    let after = stacked && spot.y >= source.y;
    let near_in_line = |kin: &&Rect| {
        ((kin.x - spot.x).abs() <= LEVEL || (right(**kin) - right(spot)).abs() <= LEVEL)
            && gaps(**kin, spot).2 <= 100.0
    };
    let next = kin
        .iter()
        .filter(near_in_line)
        .any(|kin| spot.y >= bottom(*kin));
    let previous = !next
        && kin
            .iter()
            .filter(near_in_line)
            .any(|kin| bottom(spot) <= kin.y);
    let far = |distance: f64| FAR.min(distance.max(0.0) / UNIT);
    let level = if beside {
        spot.y - source.y
    } else {
        spot.x - source.x
    };
    let from_kin = kin.iter().map(|kin| gaps(*kin, spot).2);
    let group = Rect::around(kin.iter().copied().chain([source])).unwrap_or(source);
    let spread = Rect::around([group, spot]).unwrap_or(spot);
    let hidden = things.iter().any(|thing| {
        *thing != from.rect
            && !thing.overlaps(from.rect)
            && !from.kin.contains(thing)
            && between(from.rect, at, thing.inflate(-1.0))
    });
    let is = |fact: bool| f64::from(u8::from(fact));
    [
        is(ahead),
        is(after),
        is(stacked && !after),
        is(beside && !ahead),
        is(!beside && !stacked),
        far(away),
        far(level.abs()),
        is(next),
        is(previous),
        is(kin
            .iter()
            .any(|kin| gaps(*kin, spot).1 < 0.0 && spot.x >= right(*kin))),
        from_kin.reduce(f64::min).map_or(0.0, far),
        is(!kin.is_empty() && ahead),
        if kin.is_empty() { 0.0 } else { far(away) },
        is(lines.iter().any(|point| at.holds(*point))),
        is(hidden),
        FAR.min(spread.width * spread.height / (group.width * group.height) / 10.0),
    ]
}

/// How good a spot is; higher is better.
pub(super) fn rate_spot(at: Rect, from: &PlacementSource, things: &[Rect], lines: &[Point]) -> f64 {
    let features = features(at, from, things, lines);
    features.iter().zip(SPOT_WEIGHTS).map(|(a, b)| a * b).sum()
}
