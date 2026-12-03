//! Where a new canvas node goes (legacy `placement.ts`): straight to a spot,
//! or a numbered choice among recommended spots (the placement picker).
//! Rectangles are in canvas space. Nodes come oldest first; the newest one is
//! the reference when nothing is focused.

use super::CANVAS_GRID_SIZE;
use crate::{PanelSize, Point, Rect};

/// Default canvas-space gutter between nodes.
pub const PLACEMENT_GAP: f64 = 40.0;
/// A recommendation is never smaller than the minimum and, when it mirrors a
/// large neighbor, never larger than the maximum.
const MIN_W: f64 = 280.0;
const MIN_H: f64 = 180.0;
const MAX_W: f64 = 1400.0;
const MAX_H: f64 = 900.0;
const EPS: f64 = 1.0;
const SNAP_TOL: f64 = PLACEMENT_GAP / 2.0;
/// One grid step of allowed shortfall.
const FIT_TOL: f64 = CANVAS_GRID_SIZE;
/// Grow-to-fill only offers a gap at least this big.
const USEFUL_MIN_W: f64 = 400.0;
const USEFUL_MIN_H: f64 = 340.0;
/// A grown-to-fill gap stays near the panel's natural aspect ratio.
const FILL_AR_FACTOR: f64 = 1.6;
/// The picker offers at most this many spots.
pub const MAX_PLACEMENTS: usize = 6;

/// Where a new node goes: straight to a spot, or a choice among spots (best
/// first; the on-screen number is the index + 1).
#[derive(Debug, Clone, PartialEq)]
pub enum PlacementPlan {
    Place(Rect),
    Pick(Vec<Rect>),
}

/// What a plan ranks against.
#[derive(Debug, Clone, Copy, Default)]
pub struct PlacementContext {
    /// The node the person works in; spots pack around it.
    pub focused: Option<Rect>,
    /// The visible canvas area, when the canvas is drawn.
    pub view: Option<Rect>,
    /// The pointer in canvas space, which ranks the spots.
    pub anchor: Option<Point>,
}

/// How a new node of `size` is placed. An empty canvas has nothing to choose
/// between: the node goes centred where the person is looking. Otherwise the
/// person picks among the recommended spots or, with picking off, it goes to
/// the next free spot.
pub fn plan_placement(
    nodes: &[Rect],
    size: PanelSize,
    context: PlacementContext,
    pick: bool,
) -> PlacementPlan {
    if nodes.is_empty() {
        let point = match context
            .view
            .filter(|view| view.width > 0.0 && view.height > 0.0)
        {
            Some(view) => Point {
                x: view.x + view.width / 2.0 - size.width / 2.0,
                y: view.y + view.height / 2.0 - size.height / 2.0,
            },
            None => find_free_position(nodes, context.focused, size),
        };
        return PlacementPlan::Place(at(point, size));
    }
    if !pick {
        return PlacementPlan::Place(at(find_free_position(nodes, context.focused, size), size));
    }
    PlacementPlan::Pick(recommend_placements(nodes, size, context, MAX_PLACEMENTS))
}

/// A free spot that overlaps no node: from the reference node (focused, else
/// the newest) search outward in the four cardinal directions, jumping past
/// obstacles, and take the slot whose centre is closest to the reference's.
pub fn find_free_position(nodes: &[Rect], focused: Option<Rect>, size: PanelSize) -> Point {
    let Some(&last) = nodes.last() else {
        return Point { x: 100.0, y: 100.0 };
    };
    let gap = PLACEMENT_GAP;
    let overlapping = |p: Point| {
        let rect = at(p, size);
        nodes.iter().copied().find(|node| overlaps(*node, rect))
    };
    let reference = focused.unwrap_or(last);
    let slot = |dx: i8, dy: i8| -> Option<Point> {
        let mut p = match (dx, dy) {
            (1, _) => Point {
                x: reference.x + reference.width + gap,
                y: reference.y,
            },
            (-1, _) => Point {
                x: reference.x - size.width - gap,
                y: reference.y,
            },
            (_, 1) => Point {
                x: reference.x,
                y: reference.y + reference.height + gap,
            },
            _ => Point {
                x: reference.x,
                y: reference.y - size.height - gap,
            },
        };
        for _ in 0..200 {
            let Some(obstacle) = overlapping(p) else {
                return Some(p);
            };
            p = match (dx, dy) {
                (1, _) => Point {
                    x: obstacle.x + obstacle.width + gap,
                    y: p.y,
                },
                (-1, _) => Point {
                    x: obstacle.x - size.width - gap,
                    y: p.y,
                },
                (_, 1) => Point {
                    x: p.x,
                    y: obstacle.y + obstacle.height + gap,
                },
                _ => Point {
                    x: p.x,
                    y: obstacle.y - size.height - gap,
                },
            };
        }
        None
    };
    let centre = center(reference);
    let mut best: Option<(Point, f64)> = None;
    for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
        let Some(p) = slot(dx, dy) else { continue };
        let distance =
            (p.x + size.width / 2.0 - centre.x).hypot(p.y + size.height / 2.0 - centre.y);
        if best.is_none_or(|(_, best)| distance < best) {
            best = Some((p, distance));
        }
    }
    if let Some((p, _)) = best {
        return Point {
            x: snap(p.x),
            y: snap(p.y),
        };
    }
    // Stack below everything, aligned with the reference.
    let bottom = nodes
        .iter()
        .map(|node| node.y + node.height)
        .fold(f64::NEG_INFINITY, f64::max);
    Point {
        x: snap(reference.x),
        y: snap(bottom + gap),
    }
}

/// Snaps `desired` to the grid and spirals outward to the nearest spot that
/// overlaps no node (the picker's free "click anywhere" placement).
pub fn nudge_to_free(nodes: &[Rect], size: PanelSize, desired: Point) -> Point {
    let grid = CANVAS_GRID_SIZE;
    let start = Point {
        x: snap(desired.x),
        y: snap(desired.y),
    };
    let free = |p: Point| !nodes.iter().any(|node| overlaps(*node, at(p, size)));
    if free(start) {
        return start;
    }
    for r in 1..=25_i32 {
        for dy in -r..=r {
            for dx in -r..=r {
                if dx.abs().max(dy.abs()) != r {
                    continue;
                }
                let p = Point {
                    x: start.x + f64::from(dx) * grid * 2.0,
                    y: start.y + f64::from(dy) * grid * 2.0,
                };
                if free(p) {
                    return p;
                }
            }
        }
    }
    // Allow the overlap rather than refuse the placement.
    start
}

/// The recommended spots for a new node, best first: free space split into
/// rectangles, packed near the focused node (or the pointer) with copies of
/// neighbors that continue aligned rows and columns, mirrored neighbor sizes
/// or a useful gap filled. Always at least one.
pub fn recommend_placements(
    nodes: &[Rect],
    size: PanelSize,
    context: PlacementContext,
    max: usize,
) -> Vec<Rect> {
    let std = size;
    let view = context
        .view
        .filter(|view| view.width > 0.0 && view.height > 0.0);
    let on_screen = |rect: Rect| view.is_some_and(|view| overlaps(rect, view));
    let view_center = view.map(center);
    let finalize = |raw: Vec<Rect>, rank_at: Point, gap: f64| -> Vec<Rect> {
        let clear = |rect: Rect, others: &[Rect]| {
            !others
                .iter()
                .any(|other| overlaps(inflate(rect, gap - 1.0), *other))
        };
        let mut seen: Vec<Rect> = Vec::new();
        let mut ranked: Vec<(Rect, f64)> = Vec::new();
        for rect in raw {
            if seen.contains(&rect) {
                continue;
            }
            seen.push(rect);
            let c = center(rect);
            let distance = (c.x - rank_at.x).hypot(c.y - rank_at.y);
            let score = if on_screen(rect) { 0.0 } else { 1e9 } + distance;
            ranked.push((rect, score));
        }
        ranked.sort_by(|a, b| a.1.total_cmp(&b.1));
        let mut out: Vec<Rect> = Vec::new();
        for (rect, _) in ranked {
            if out.len() >= max {
                break;
            }
            if clear(rect, nodes) && clear(rect, &out) {
                out.push(rect);
            }
        }
        if out.is_empty() {
            let p = find_free_position(nodes, context.focused, std);
            out.push(at(
                Point {
                    x: snap(p.x),
                    y: snap(p.y),
                },
                std,
            ));
        }
        out
    };
    // On a blank area position is irrelevant, so offer sizes instead: the
    // default centred, a larger one and a compact one.
    let centred = |c: Point| -> Vec<Rect> {
        let sized = |width: f64, height: f64| PanelSize {
            width: MIN_W.max(MAX_W.min(snap(width))),
            height: MIN_H.max(MAX_H.min(snap(height))),
        };
        let large = sized(std.width * 1.4, std.height * 1.4);
        let compact = sized(std.width * 0.65, std.height * 0.65);
        let tl = Point {
            x: snap(c.x - std.width / 2.0),
            y: snap(c.y - std.height / 2.0),
        };
        vec![
            at(tl, std),
            at(
                Point {
                    x: snap(tl.x + std.width + PLACEMENT_GAP),
                    y: snap(tl.y),
                },
                large,
            ),
            at(
                Point {
                    x: snap(tl.x),
                    y: snap(tl.y + std.height + PLACEMENT_GAP),
                },
                compact,
            ),
        ]
    };

    let visible: Vec<Rect> = nodes.iter().copied().filter(|n| on_screen(*n)).collect();
    if nodes.is_empty() || visible.is_empty() {
        let c = context.anchor.or(view_center).unwrap_or(Point {
            x: 100.0 + std.width / 2.0,
            y: 100.0 + std.height / 2.0,
        });
        return finalize(centred(c), c, PLACEMENT_GAP);
    }
    let Some(view) = view else {
        unreachable!("visible nodes need a view")
    };
    let view_center = center(view);

    // A focused node on screen packs a generous area around it, ranked from
    // its centre; otherwise the whole view, ranked from the pointer.
    let focused = context.focused.filter(|focused| on_screen(*focused));
    let spacing_at = focused
        .map(center)
        .or(context.anchor)
        .unwrap_or(view_center);
    let gap = local_gap(&visible, spacing_at);
    let (area, rank_at) = match focused {
        Some(focused) => {
            let mx = (std.width + gap) * 2.0;
            let my = (std.height + gap) * 2.0;
            (
                Rect {
                    x: focused.x - mx,
                    y: focused.y - my,
                    width: focused.width + mx * 2.0,
                    height: focused.height + my * 2.0,
                },
                center(focused),
            )
        }
        None => (view, context.anchor.unwrap_or(view_center)),
    };

    let inflated: Vec<Rect> = nodes.iter().map(|node| inflate(*node, gap)).collect();
    let mut free = free_rectangles(area, &inflated);
    // Spots also mirror placed ghosts, so recommendations tile outward.
    let mut obstacles = inflated;
    let (guides_x, guides_y) = guides(nodes, gap);
    let distance = |point: Point, size: PanelSize| {
        (point.x + size.width / 2.0 - rank_at.x).hypot(point.y + size.height / 2.0 - rank_at.y)
    };

    let mut raw: Vec<Rect> = Vec::new();
    for _ in 0..max {
        if free.is_empty() {
            break;
        }
        let mut best: Option<(Rect, f64)> = None;
        for f in &free {
            let (ix0, ix1, iy0, iy1) = (f.x, f.x + f.width, f.y, f.y + f.height);
            let (avail_w, avail_h) = (ix1 - ix0, iy1 - iy0);
            if avail_w < MIN_W || avail_h < MIN_H {
                continue;
            }
            // Every neighbor's exact cardinal copies come first.
            let mut aligned: Option<(Rect, f64)> = None;
            for obstacle in &obstacles {
                let size = PanelSize {
                    width: obstacle.width - gap * 2.0,
                    height: obstacle.height - gap * 2.0,
                };
                if !(MIN_W..=MAX_W).contains(&size.width) || !(MIN_H..=MAX_H).contains(&size.height)
                {
                    continue;
                }
                let (x, y) = (obstacle.x + gap, obstacle.y + gap);
                for point in [
                    Point {
                        x: x + size.width + gap,
                        y,
                    },
                    Point {
                        x: x - size.width - gap,
                        y,
                    },
                    Point {
                        x,
                        y: y + size.height + gap,
                    },
                    Point {
                        x,
                        y: y - size.height - gap,
                    },
                ] {
                    if !contains(*f, at(point, size)) {
                        continue;
                    }
                    let score = distance(point, size);
                    if aligned.is_none_or(|(_, best)| score < best) {
                        aligned = Some((at(point, size), score));
                    }
                }
            }
            if let Some(aligned) = aligned {
                if best.is_none_or(|(_, best)| aligned.1 < best) {
                    best = Some(aligned);
                }
                continue;
            }
            // Mirror a neighbor when it fits, else fill a useful gap, else
            // the default size where no neighbor exists.
            let neighbor = matched_neighbor_size(*f, &obstacles, gap, rank_at);
            let (target_w, target_h, filled) = match neighbor {
                Some(neighbor)
                    if avail_w >= neighbor.width - FIT_TOL
                        && avail_h >= neighbor.height - FIT_TOL =>
                {
                    (neighbor.width, neighbor.height, false)
                }
                Some(_) => {
                    if avail_w < USEFUL_MIN_W || avail_h < USEFUL_MIN_H {
                        continue;
                    }
                    (avail_w, avail_h, true)
                }
                None => {
                    if avail_w < std.width - FIT_TOL || avail_h < std.height - FIT_TOL {
                        continue;
                    }
                    (std.width, std.height, false)
                }
            };
            let w = clamp(target_w, MIN_W, MAX_W.min(avail_w));
            let h = clamp(target_h, MIN_H, MAX_H.min(avail_h));
            if filled {
                let ratio = w / h;
                let natural = std.width / std.height;
                if ratio < natural / FILL_AR_FACTOR || ratio > natural * FILL_AR_FACTOR {
                    continue;
                }
            }
            let point = Point {
                x: clamp(snap_axis(rank_at.x - w / 2.0, w, &guides_x), ix0, ix1 - w),
                y: clamp(snap_axis(rank_at.y - h / 2.0, h, &guides_y), iy0, iy1 - h),
            };
            let size = PanelSize {
                width: w,
                height: h,
            };
            let score = distance(point, size);
            if best.is_none_or(|(_, best)| score < best) {
                best = Some((at(point, size), score));
            }
        }
        let Some((rect, _)) = best else { break };
        raw.push(rect);
        let placed = inflate(rect, gap);
        obstacles.push(placed);
        free = prune_free(free.iter().flat_map(|f| split_free(*f, placed)).collect());
    }
    finalize(raw, rank_at, gap)
}

/// Tight spacing from the nearest aligned pair, else the default gap.
fn local_gap(nodes: &[Rect], at: Point) -> f64 {
    let mut gap = PLACEMENT_GAP;
    let mut nearest = f64::INFINITY;
    for (i, a) in nodes.iter().enumerate() {
        for b in &nodes[i + 1..] {
            let horizontal = (a.y - b.y).abs() <= EPS && (a.height - b.height).abs() <= EPS;
            let vertical = (a.x - b.x).abs() <= EPS && (a.width - b.width).abs() <= EPS;
            let spacing = if horizontal {
                a.x.max(b.x) - (a.x + a.width).min(b.x + b.width)
            } else if vertical {
                a.y.max(b.y) - (a.y + a.height).min(b.y + b.height)
            } else {
                0.0
            };
            if spacing <= 0.0 || spacing > PLACEMENT_GAP {
                continue;
            }
            let distance = [a, b]
                .iter()
                .map(|n| {
                    let c = center(**n);
                    (c.x - at.x).hypot(c.y - at.y)
                })
                .fold(f64::INFINITY, f64::min);
            if distance < nearest || (distance == nearest && spacing < gap) {
                nearest = distance;
                gap = spacing;
            }
        }
    }
    gap
}

/// Sorted alignment lines: each node edge, and one gap either side of it.
fn guides(nodes: &[Rect], gap: f64) -> (Vec<f64>, Vec<f64>) {
    let mut xs = Vec::new();
    let mut ys = Vec::new();
    for n in nodes {
        for x in [n.x, n.x + n.width] {
            xs.extend([x, x + gap, x - gap]);
        }
        for y in [n.y, n.y + n.height] {
            ys.extend([y, y + gap, y - gap]);
        }
    }
    for list in [&mut xs, &mut ys] {
        list.sort_by(f64::total_cmp);
        list.dedup();
    }
    (xs, ys)
}

/// The original size of the neighbor touching `f` along the longest run
/// (ties go to the one centred nearest `rank_at`), or None.
fn matched_neighbor_size(
    f: Rect,
    inflated: &[Rect],
    gap: f64,
    rank_at: Point,
) -> Option<PanelSize> {
    let (fl, fr, ft, fb) = (f.x, f.x + f.width, f.y, f.y + f.height);
    let (mut best_run, mut best_dist, mut best) = (0.0, f64::INFINITY, None);
    for o in inflated {
        let (ol, or, ot, ob) = (o.x, o.x + o.width, o.y, o.y + o.height);
        let vertical = (ob - ft).abs() <= EPS || (ot - fb).abs() <= EPS;
        let horizontal = (or - fl).abs() <= EPS || (ol - fr).abs() <= EPS;
        let (run, dist) = if vertical {
            (or.min(fr) - ol.max(fl), ((ol + or) / 2.0 - rank_at.x).abs())
        } else if horizontal {
            (ob.min(fb) - ot.max(ft), ((ot + ob) / 2.0 - rank_at.y).abs())
        } else {
            continue;
        };
        if run <= EPS {
            continue;
        }
        if run > best_run + EPS || ((run - best_run).abs() <= EPS && dist < best_dist) {
            best_run = run;
            best_dist = dist;
            best = Some(PanelSize {
                width: or - ol - 2.0 * gap,
                height: ob - ot - 2.0 * gap,
            });
        }
    }
    best
}

/// The low edge of a span snapped to the nearest guide (by either edge)
/// within tolerance, else to the grid.
fn snap_axis(lo: f64, size: f64, guides: &[f64]) -> f64 {
    let mut best = snap(lo);
    let mut error = SNAP_TOL;
    let hi = lo + size;
    for &g in guides {
        if (g - lo).abs() < error {
            error = (g - lo).abs();
            best = g;
        }
        if (g - hi).abs() < error {
            error = (g - hi).abs();
            best = g - size;
        }
    }
    best
}

/// `f` minus `obstacle` as up to four maximal slabs (overlapping at corners).
fn split_free(f: Rect, obstacle: Rect) -> Vec<Rect> {
    if !overlaps(f, obstacle) {
        return vec![f];
    }
    let (fl, ft, fr, fb) = (f.x, f.y, f.x + f.width, f.y + f.height);
    let (ol, ot, or, ob) = (
        obstacle.x,
        obstacle.y,
        obstacle.x + obstacle.width,
        obstacle.y + obstacle.height,
    );
    let mut out = Vec::new();
    if ol > fl {
        out.push(rect(fl, ft, ol - fl, f.height));
    }
    if or < fr {
        out.push(rect(or, ft, fr - or, f.height));
    }
    if ot > ft {
        out.push(rect(fl, ft, f.width, ot - ft));
    }
    if ob < fb {
        out.push(rect(fl, ob, f.width, fb - ob));
    }
    out
}

/// Drops too-small and contained rectangles, at most 80 kept.
fn prune_free(rects: Vec<Rect>) -> Vec<Rect> {
    let mut out: Vec<Rect> = Vec::new();
    for r in rects {
        if r.width < MIN_W || r.height < MIN_H || out.iter().any(|o| contains(*o, r)) {
            continue;
        }
        out.retain(|o| !contains(r, *o));
        out.push(r);
        if out.len() >= 80 {
            break;
        }
    }
    out
}

fn free_rectangles(area: Rect, obstacles: &[Rect]) -> Vec<Rect> {
    let mut free = vec![area];
    for obstacle in obstacles {
        free = prune_free(
            free.iter()
                .flat_map(|f| split_free(*f, *obstacle))
                .collect(),
        );
    }
    free
}

/// Legacy `Math.round` to the grid: halves round up.
fn snap(value: f64) -> f64 {
    (value / CANVAS_GRID_SIZE + 0.5).floor() * CANVAS_GRID_SIZE
}

/// Legacy clamp: the low bound wins when the bounds cross.
fn clamp(value: f64, low: f64, high: f64) -> f64 {
    low.max(high.min(value))
}

fn overlaps(a: Rect, b: Rect) -> bool {
    !(a.x + a.width <= b.x
        || b.x + b.width <= a.x
        || a.y + a.height <= b.y
        || b.y + b.height <= a.y)
}

fn contains(outer: Rect, inner: Rect) -> bool {
    inner.x >= outer.x - 0.5
        && inner.y >= outer.y - 0.5
        && inner.x + inner.width <= outer.x + outer.width + 0.5
        && inner.y + inner.height <= outer.y + outer.height + 0.5
}

fn inflate(r: Rect, m: f64) -> Rect {
    rect(r.x - m, r.y - m, r.width + m * 2.0, r.height + m * 2.0)
}

fn center(r: Rect) -> Point {
    Point {
        x: r.x + r.width / 2.0,
        y: r.y + r.height / 2.0,
    }
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

fn at(point: Point, size: PanelSize) -> Rect {
    rect(point.x, point.y, size.width, size.height)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TERMINAL: PanelSize = PanelSize {
        width: 600.0,
        height: 400.0,
    };

    fn view() -> Option<Rect> {
        Some(rect(0.0, 0.0, 2000.0, 1200.0))
    }

    #[test]
    fn an_empty_canvas_places_the_node_centred_in_view() {
        let plan = plan_placement(
            &[],
            TERMINAL,
            PlacementContext {
                view: view(),
                ..Default::default()
            },
            true,
        );
        assert_eq!(plan, PlacementPlan::Place(rect(700.0, 400.0, 600.0, 400.0)));
        // Undrawn: legacy's fixed first spot.
        assert_eq!(
            plan_placement(&[], TERMINAL, PlacementContext::default(), true),
            PlacementPlan::Place(rect(100.0, 100.0, 600.0, 400.0))
        );
    }

    #[test]
    fn picking_off_goes_to_the_nearest_free_slot_beside_the_reference() {
        // A wide node: the slot below has the nearest centre.
        let nodes = [rect(0.0, 0.0, 600.0, 400.0)];
        let plan = plan_placement(&nodes, TERMINAL, PlacementContext::default(), false);
        assert_eq!(plan, PlacementPlan::Place(rect(0.0, 440.0, 600.0, 400.0)));
        // Below and right are taken: each ray jumps past its obstacle, so
        // the slot above wins.
        let nodes = [
            rect(0.0, 0.0, 600.0, 400.0),
            rect(640.0, 0.0, 600.0, 400.0),
            rect(0.0, 440.0, 600.0, 400.0),
        ];
        assert_eq!(
            find_free_position(&nodes, Some(nodes[0]), TERMINAL),
            Point { x: 0.0, y: -440.0 }
        );
    }

    #[test]
    fn the_picker_offers_aligned_copies_of_the_focused_node_best_first() {
        let focused = rect(0.0, 0.0, 600.0, 400.0);
        let context = PlacementContext {
            focused: Some(focused),
            view: Some(rect(-1000.0, -800.0, 2600.0, 2000.0)),
            anchor: None,
        };
        let PlacementPlan::Pick(spots) = plan_placement(&[focused], TERMINAL, context, true) else {
            panic!("a canvas with nodes offers a choice");
        };
        assert!((1..=MAX_PLACEMENTS).contains(&spots.len()));
        // The best spot continues the row or column one gap away.
        let best = spots[0];
        assert_eq!((best.width, best.height), (600.0, 400.0));
        assert!(
            [(640.0, 0.0), (-640.0, 0.0), (0.0, 440.0), (0.0, -440.0)].contains(&(best.x, best.y)),
            "{best:?}"
        );
        // No spot overlaps the node or another spot.
        for (i, a) in spots.iter().enumerate() {
            assert!(!overlaps(*a, focused));
            for b in &spots[i + 1..] {
                assert!(!overlaps(*a, *b));
            }
        }
    }

    #[test]
    fn nodes_out_of_view_offer_sizes_where_the_person_looks() {
        let nodes = [rect(5000.0, 5000.0, 600.0, 400.0)];
        let context = PlacementContext {
            view: view(),
            ..Default::default()
        };
        let spots = recommend_placements(&nodes, TERMINAL, context, MAX_PLACEMENTS);
        // Default, then compact (nearer the view centre), then large.
        assert_eq!(
            spots,
            [
                rect(700.0, 400.0, 600.0, 400.0),
                rect(700.0, 840.0, 400.0, 260.0),
                rect(1340.0, 400.0, 840.0, 560.0),
            ]
        );
    }

    #[test]
    fn free_placement_snaps_and_steps_off_nodes() {
        let nodes = [rect(0.0, 0.0, 600.0, 400.0)];
        assert_eq!(
            nudge_to_free(&nodes, TERMINAL, Point { x: 1009.0, y: 31.0 }),
            Point { x: 1000.0, y: 40.0 }
        );
        let placed = nudge_to_free(&nodes, TERMINAL, Point { x: 10.0, y: 10.0 });
        assert!(!overlaps(nodes[0], at(placed, TERMINAL)));
        assert_eq!((placed.x % 20.0, placed.y % 20.0), (0.0, 0.0));
    }

    #[test]
    fn grid_rounding_matches_legacy_halves_up() {
        assert_eq!(snap(10.0), 20.0);
        assert_eq!(snap(-10.0), 0.0);
        assert_eq!(snap(29.0), 20.0);
        assert_eq!(clamp(5.0, 10.0, 0.0), 10.0);
    }

    #[test]
    fn neighbor_size_uses_the_touching_original_rectangle() {
        let neighbor = inflate(rect(1000.0, 1000.0, 600.0, 400.0), 40.0);
        for (area, reference, expected) in [
            (
                rect(0.0, 1440.0, 4000.0, 2000.0),
                Point {
                    x: 1300.0,
                    y: 1600.0,
                },
                Some(TERMINAL),
            ),
            (
                rect(1640.0, 0.0, 2000.0, 4000.0),
                Point {
                    x: 1900.0,
                    y: 1200.0,
                },
                Some(TERMINAL),
            ),
            (
                rect(3000.0, 3000.0, 500.0, 500.0),
                Point {
                    x: 3250.0,
                    y: 3250.0,
                },
                None,
            ),
        ] {
            assert_eq!(
                matched_neighbor_size(area, &[neighbor], 40.0, reference),
                expected
            );
        }
    }

    #[test]
    fn guides_include_both_edges_and_gutters_in_sorted_unique_order() {
        assert_eq!(
            guides(&[rect(100.0, 200.0, 600.0, 400.0)], 40.0),
            (
                vec![60.0, 100.0, 140.0, 660.0, 700.0, 740.0],
                vec![160.0, 200.0, 240.0, 560.0, 600.0, 640.0],
            )
        );
        let (xs, _) = guides(
            &[
                rect(100.0, 0.0, 200.0, 100.0),
                rect(100.0, 500.0, 200.0, 100.0),
            ],
            40.0,
        );
        assert_eq!(xs.iter().filter(|&&edge| edge == 100.0).count(), 1);
    }

    #[test]
    fn snap_uses_either_edge_within_tolerance_and_falls_back_to_grid() {
        assert_eq!(snap_axis(1012.0, 600.0, &[1000.0]), 1000.0);
        assert_eq!(snap_axis(1012.0, 600.0, &[1600.0]), 1000.0);
        assert_eq!(snap_axis(1012.0, 600.0, &[1100.0]), 1020.0);
        assert_eq!(snap_axis(1012.0, 600.0, &[]), 1020.0);
    }

    #[test]
    fn rectangle_contains_permits_only_a_half_unit_of_overhang() {
        let enclosing = rect(0.0, 0.0, 100.0, 100.0);
        assert!(contains(enclosing, rect(-0.4, 0.0, 100.4, 100.0)));
        assert!(!contains(enclosing, rect(-1.0, 0.0, 50.0, 50.0)));
    }
}
