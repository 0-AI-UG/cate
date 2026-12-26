//! Where something new goes on a canvas: what the canvas holds in, spots out.
//! Three steps, the same for every caller: rules say which spots are allowed
//! (clear of everything, in the area it belongs to), the spots continue the
//! rows and sizes that are there, and they are ranked: by the learned model
//! for something that belongs to a thing on the canvas, by distance to where
//! the person looks otherwise.

use super::{
    CANVAS_GRID_SIZE,
    model::{PlacementSource, rate_spot},
};
use crate::{PanelSize, Point, Rect, Side};

/// Default canvas-space gutter between nodes.
pub const PLACEMENT_GAP: f64 = 40.0;
/// The room a region's name takes along its top, inside it.
const REGION_HEADER: f64 = 36.0;
/// A recommendation is never smaller than the minimum and, when it mirrors a
/// large neighbor, never larger than the maximum.
const MIN_W: f64 = 280.0;
const MIN_H: f64 = 220.0;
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
/// The most spots there are to pick among.
pub const MAX_PLACEMENTS: usize = 6;
/// What covering a line costs where distance ranks: a spot this much further
/// away is better.
const LINE_COST: f64 = 400.0;
/// What ranks last however good it is otherwise: out of view, out of the
/// region the person works in.
const OUT_OF_VIEW: f64 = 1e9;
const OUT_OF_REGION: f64 = 1e6;
/// What another choice on the same side of what it belongs to costs, in the
/// model's units: people go every way, so the choices do too.
const SAME_SIDE: f64 = 3.0;

/// What a canvas holds, as placement sees it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CanvasSpace {
    /// Oldest first. Spots line up with these and take their size from them.
    pub nodes: Vec<Rect>,
    /// Other things that take their place (notes, skills): kept clear of,
    /// never lined up with.
    pub solids: Vec<Rect>,
    /// Regions nodes lie in (areas): a spot Cate picks is inside one or
    /// outside it, never across its edge. One a person points at may be.
    pub regions: Vec<Rect>,
    /// Points along the lines drawn between things: a spot Cate picks covers
    /// one only when there is no other near.
    pub lines: Vec<Point>,
}

impl CanvasSpace {
    pub fn of(nodes: impl Into<Vec<Rect>>) -> Self {
        Self {
            nodes: nodes.into(),
            ..Self::default()
        }
    }

    fn things(&self) -> Vec<Rect> {
        self.nodes.iter().chain(&self.solids).copied().collect()
    }

    /// What a spot Cate picks stays clear of.
    fn blockers(&self, gap: f64) -> Vec<Rect> {
        let mut all = self.things();
        all.extend(self.regions.iter().flat_map(|region| edges(*region, gap)));
        all
    }
}

/// A region's edges, as lines nothing may lie across. The top one is as thick
/// as the header needs beyond the `gap` a spot keeps anyway.
fn edges(region: Rect, gap: f64) -> [Rect; 4] {
    let Rect {
        x,
        y,
        width,
        height,
    } = region;
    [
        slab(x, y, width, (REGION_HEADER - gap).max(0.0)),
        slab(x, y + height, width, 0.0),
        slab(x, y, 0.0, height),
        slab(x + width, y, 0.0, height),
    ]
}

/// A region that has to be made larger.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RegionGrowth {
    pub region: Rect,
    pub to: Rect,
}

/// A spot for something new. Whoever takes one that `grows` regions resizes
/// them in the same step, from the inside out.
#[derive(Debug, Clone, PartialEq)]
pub struct Spot {
    pub rect: Rect,
    pub grows: Vec<RegionGrowth>,
}

impl From<Rect> for Spot {
    fn from(rect: Rect) -> Self {
        Self {
            rect,
            grows: Vec::new(),
        }
    }
}

/// Where something new goes: straight to a spot, or a choice among spots (best
/// first; the on-screen number is the index + 1).
#[derive(Debug, Clone, PartialEq)]
pub enum PlacementPlan {
    Place(Spot),
    Pick(Vec<Spot>),
}

/// What a plan ranks against.
#[derive(Debug, Clone, Default)]
pub struct PlacementContext {
    /// The node the person works in; spots pack around it.
    pub focused: Option<Rect>,
    /// The visible canvas area, when the canvas is drawn.
    pub view: Option<Rect>,
    /// The pointer in canvas space, which ranks the spots.
    pub anchor: Option<Point>,
    pub hints: PlacementHints,
    /// Every spot has the size asked for (a note, an area), instead of that
    /// of the nodes beside it (a panel).
    pub fixed_size: bool,
}

/// What a new thing belongs to.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlacementHints {
    /// It belongs to what is there, and goes beside it.
    pub from: Option<PlacementSource>,
    /// It goes into this region, one of the space's: nowhere else while there
    /// is room, or room to grow.
    pub within: Option<Rect>,
    /// A full region may grow for it.
    pub grow: bool,
}

/// How something new of `size` is placed. A canvas without nodes has nothing
/// to choose between: it goes centred where the person is looking, or to the
/// nearest free spot. Otherwise the person picks among `spots` recommended
/// ones; one means the best is taken, none that the person points at a place.
pub fn plan_placement(
    space: &CanvasSpace,
    size: PanelSize,
    context: &PlacementContext,
    spots: usize,
) -> PlacementPlan {
    let hints = &context.hints;
    if space.nodes.is_empty() && hints.from.is_none() && hints.within.is_none() {
        let view = context.view.filter(shows);
        let centred = view.map(|view| centred_on(view.center(), size));
        let point = find_free_position(space, None, size, centred);
        return PlacementPlan::Place(at(point, size).into());
    }
    if spots == 0 {
        return PlacementPlan::Pick(Vec::new());
    }
    let mut found = recommend_placements(space, size, context, MAX_PLACEMENTS);
    if spots == 1 {
        return PlacementPlan::Place(found.swap_remove(0));
    }
    found.truncate(spots);
    PlacementPlan::Pick(found)
}

/// The spot the picker would offer first, for something that belongs to a
/// thing on the canvas and that nobody picks a spot for.
pub fn best_spot(
    space: &CanvasSpace,
    size: PanelSize,
    hints: PlacementHints,
    fixed_size: bool,
) -> Spot {
    let from = hints.from.as_ref().map(|from| from.rect);
    let looking = hints.within.or(from).or(space.nodes.last().copied());
    let context = PlacementContext {
        view: looking.map(|rect| rect.inflate(size.width.max(size.height))),
        hints,
        fixed_size,
        ..Default::default()
    };
    recommend_placements(space, size, &context, MAX_PLACEMENTS).swap_remove(0)
}

/// The spot of a new node nobody picks one for: the one the picker would offer
/// first with the node `beside` (else the newest) in the middle of the view,
/// on `side` of it when it opened the new one.
pub fn new_node_spot(
    space: &CanvasSpace,
    size: PanelSize,
    beside: Option<Rect>,
    side: Option<Side>,
) -> Spot {
    let Some(around) = beside.or(space.nodes.last().copied()) else {
        return at(find_free_position(space, None, size, None), size).into();
    };
    let (mx, my) = (
        2.0 * (size.width + PLACEMENT_GAP),
        2.0 * (size.height + PLACEMENT_GAP),
    );
    let context = PlacementContext {
        focused: Some(around),
        view: Some(slab(
            around.x - mx,
            around.y - my,
            around.width + 2.0 * mx,
            around.height + 2.0 * my,
        )),
        hints: PlacementHints {
            from: side
                .filter(|_| beside.is_some())
                .map(|side| PlacementSource {
                    rect: around,
                    side,
                    kin: Vec::new(),
                }),
            ..Default::default()
        },
        ..Default::default()
    };
    recommend_placements(space, size, &context, MAX_PLACEMENTS).swap_remove(0)
}

fn shows(view: &Rect) -> bool {
    view.width > 0.0 && view.height > 0.0
}

/// A free spot that overlaps nothing on the canvas: `preferred` when it is
/// free. Else, from the reference (`beside`, else the newest node, else the
/// preferred spot) search outward in the four cardinal directions, jumping
/// past obstacles, and take the slot whose centre is closest to the
/// reference's.
pub fn find_free_position(
    space: &CanvasSpace,
    beside: Option<Rect>,
    size: PanelSize,
    preferred: Option<Point>,
) -> Point {
    let gap = PLACEMENT_GAP;
    let taken = space.blockers(gap);
    let overlapping = |p: Point| {
        let rect = at(p, size);
        taken.iter().copied().find(|other| other.overlaps(rect))
    };
    let node = beside.or(space.nodes.last().copied());
    let unmoved = preferred.unwrap_or(Point { x: 100.0, y: 100.0 });
    // With nothing to line up with, the preferred spot is taken as it is.
    let start = match node {
        Some(_) => preferred.map(snapped),
        None => Some(unmoved),
    };
    if let Some(start) = start.filter(|start| overlapping(*start).is_none()) {
        return start;
    }
    let reference = node.unwrap_or_else(|| at(unmoved, size));
    let slot = |dx: i8, dy: i8| -> Option<Point> {
        let past = |rect: Rect, across: Point| match (dx, dy) {
            (1, _) => Point {
                x: rect.x + rect.width + gap,
                y: across.y,
            },
            (-1, _) => Point {
                x: rect.x - size.width - gap,
                y: across.y,
            },
            (_, 1) => Point {
                x: across.x,
                y: rect.y + rect.height + gap,
            },
            _ => Point {
                x: across.x,
                y: rect.y - size.height - gap,
            },
        };
        let mut p = past(
            reference,
            Point {
                x: reference.x,
                y: reference.y,
            },
        );
        for _ in 0..200 {
            let Some(obstacle) = overlapping(p) else {
                return Some(p);
            };
            p = past(obstacle, p);
        }
        None
    };
    let mut best: Option<(Point, f64)> = None;
    for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
        let Some(p) = slot(dx, dy) else { continue };
        let away = apart(at(p, size).center(), reference.center());
        if best.is_none_or(|(_, best)| away < best) {
            best = Some((p, away));
        }
    }
    if let Some((p, _)) = best {
        return snapped(p);
    }
    // Stack below everything, aligned with the reference.
    let bottom = taken.iter().map(|other| other.y + other.height);
    Point {
        x: snap(reference.x),
        y: snap(bottom.fold(f64::NEG_INFINITY, f64::max) + gap),
    }
}

/// Snaps `desired` to the grid and spirals outward to the nearest spot that
/// overlaps nothing (the picker's free "click anywhere" placement). The person
/// chose the region, so its edge does not push the spot out of it.
pub fn nudge_to_free(space: &CanvasSpace, size: PanelSize, desired: Point) -> Point {
    let step = CANVAS_GRID_SIZE * 2.0;
    let start = snapped(desired);
    let taken = space.things();
    let free = |p: Point| !taken.iter().any(|other| other.overlaps(at(p, size)));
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
                    x: start.x + f64::from(dx) * step,
                    y: start.y + f64::from(dy) * step,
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

/// What a new thing can go beside, lined up with its top left. A panel takes
/// the size of a `mirrored` one, if that is a panel's.
#[derive(Clone, Copy)]
struct Neighbor {
    rect: Rect,
    mirrored: bool,
}

/// The side of `from` a rect is past, corners as sides of their own.
fn side_key(from: Rect, rect: Rect) -> (i8, i8) {
    let past = |low: f64, high: f64, from_low: f64, from_high: f64| {
        if low >= from_high {
            1
        } else if high <= from_low {
            -1
        } else {
            0
        }
    };
    (
        past(rect.x, rect.x + rect.width, from.x, from.x + from.width),
        past(rect.y, rect.y + rect.height, from.y, from.y + from.height),
    )
}

fn is_panel_size(size: PanelSize) -> bool {
    (MIN_W..=MAX_W).contains(&size.width) && (MIN_H..=MAX_H).contains(&size.height)
}

fn area_size(rect: Rect) -> f64 {
    rect.width * rect.height
}

fn apart(a: Point, b: Point) -> f64 {
    (a.x - b.x).hypot(a.y - b.y)
}

/// The recommendations for one call, with what they share.
struct Search<'a> {
    space: &'a CanvasSpace,
    size: PanelSize,
    context: &'a PlacementContext,
    max: usize,
    things: Vec<Rect>,
    taken: Vec<Rect>,
    gap: f64,
    /// Where the person looks.
    looks_at: Point,
    /// What the spots go around, and the point they are ranked by.
    around: Option<Rect>,
    rank_at: Point,
    /// The region the person works in.
    home: Option<Rect>,
}

/// The spots a new thing could go to, best first and clear of each other: the
/// numbered ghosts of the picker. Always at least one.
///
/// Free space is split into its largest empty rects. In each, the spots right
/// beside what is there come first (they continue its rows and columns, at its
/// size and spacing, off the grid if it is), then one spot in a gap nothing
/// lines up with. The best is taken, counts as there from then on, and so on,
/// so the choices tile outward.
///
/// - `from`: around that, ranked by the model, in view or not.
/// - `within`: only there. A full one grows, and only one that has no way to
///   grow lets a spot out.
/// - A focused node on screen: around it. Else across the view, nearest to the
///   pointer or its middle, in the region that is in first.
/// - Nothing in view: a few sizes where the person looks.
pub fn recommend_placements(
    space: &CanvasSpace,
    size: PanelSize,
    context: &PlacementContext,
    max: usize,
) -> Vec<Spot> {
    let PlacementHints { from, within, grow } = &context.hints;
    let within = *within;
    let view = context.view.filter(shows);
    let on_screen = |rect: Rect| view.is_some_and(|view| rect.overlaps(view));
    let looks_at = context.anchor.unwrap_or_else(|| {
        view.map_or(
            Point {
                x: 100.0 + size.width / 2.0,
                y: 100.0 + size.height / 2.0,
            },
            Rect::center,
        )
    });
    let focused = from.as_ref().map(|from| from.rect).or(context.focused);
    let around = focused.filter(|focused| from.is_some() || on_screen(*focused));
    let rank_at = match (around, within) {
        (Some(around), None) => around.center(),
        (Some(around), Some(within)) if within.contains(around) => around.center(),
        (_, Some(within)) => within.center(),
        (None, None) => looks_at,
    };
    let blank = from.is_none()
        && within.is_none()
        && match view {
            Some(_) => !space.blockers(PLACEMENT_GAP).into_iter().any(on_screen),
            None => space.nodes.is_empty(),
        };
    let gap = if blank {
        PLACEMENT_GAP
    } else {
        let shown = space.nodes.iter().copied().filter(|node| on_screen(*node));
        let shown: Vec<Rect> = shown.collect();
        local_gap(&shown, around.map_or(looks_at, Rect::center))
    };
    let holding = space.regions.iter().filter(|region| region.holds(rank_at));
    let smallest = holding.min_by(|a, b| area_size(**a).total_cmp(&area_size(**b)));
    let search = Search {
        space,
        size,
        context,
        max,
        things: space.things(),
        taken: space.blockers(gap),
        gap,
        looks_at,
        around,
        rank_at,
        home: within.or(smallest.copied()),
    };

    let offered = search.best(if blank { search.sizes() } else { search.tile() });
    let mut offered: Vec<Spot> = offered.into_iter().map(Spot::from).collect();
    if let Some(home) = search.home
        && *grow
        && !offered.iter().any(|spot| home.contains(spot.rect))
    {
        let like = focused.map(size_of);
        let like = like.filter(|like| !context.fixed_size && is_panel_size(*like));
        let mut grown = search.growth_spots(home, like.unwrap_or(size), focused);
        if within.is_none() || grown.is_empty() {
            offered.retain(|spot| {
                let room = spot.rect.inflate(gap - 1.0);
                !grown.iter().any(|grown| room.overlaps(grown.rect))
            });
            grown.append(&mut offered);
        }
        grown.truncate(max);
        offered = grown;
    }
    if offered.is_empty() {
        offered.push(search.nearest().into());
    }
    offered
}

impl Search<'_> {
    fn on_screen(&self, rect: Rect) -> bool {
        let view = self.context.view.filter(shows);
        view.is_some_and(|view| rect.overlaps(view))
    }

    /// Lower is better.
    fn cost(&self, rect: Rect) -> f64 {
        let PlacementHints { from, within, .. } = &self.context.hints;
        let lines = &self.space.lines;
        let own = match (from, within) {
            (Some(from), _) => -rate_spot(rect, from, &self.things, lines),
            (None, Some(within)) if self.around.is_none() => {
                (rect.x - within.x).hypot(rect.y - within.y)
            }
            _ => {
                let covers = lines.iter().any(|point| rect.holds(*point));
                apart(rect.center(), self.rank_at) + if covers { LINE_COST } else { 0.0 }
            }
        };
        let strays = self.home.is_some_and(|home| !home.contains(rect));
        // Where it belongs counts before what happens to be in view.
        let seen = from.is_some() || within.is_some() || self.on_screen(rect);
        own + if strays { OUT_OF_REGION } else { 0.0 } + if seen { 0.0 } else { OUT_OF_VIEW }
    }

    /// The best of `spots` that keep a gap to everything there and to each
    /// other.
    fn best(&self, spots: Vec<Rect>) -> Vec<Rect> {
        let mut ranked: Vec<(f64, Rect)> = spots
            .into_iter()
            .map(|spot| (self.cost(spot), spot))
            .collect();
        ranked.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut out: Vec<Rect> = Vec::new();
        for (_, spot) in ranked {
            let room = spot.inflate(self.gap - 1.0);
            if out.len() < self.max && !self.taken.iter().chain(&out).any(|r| r.overlaps(room)) {
                out.push(spot);
            }
        }
        out
    }

    /// There is always a spot: the nearest free one.
    fn nearest(&self) -> Rect {
        let PlacementHints { from, within, .. } = &self.context.hints;
        let looking = self.context.view.filter(shows).is_some()
            && self.around.is_none()
            && within.is_none()
            && !self.space.nodes.iter().any(|node| self.on_screen(*node));
        let point = if looking {
            let solids = CanvasSpace {
                nodes: Vec::new(),
                solids: self.things.clone(),
                ..self.space.clone()
            };
            let preferred = centred_on(self.rank_at, self.size);
            find_free_position(&solids, None, self.size, Some(preferred))
        } else {
            let source = from.as_ref().map(|from| from.rect).or(*within);
            find_free_position(self.space, source.or(self.context.focused), self.size, None)
        };
        at(snapped(point), self.size)
    }

    /// With nothing around, where it goes hardly matters, so a panel gets a
    /// choice of sizes: its own, a larger and a smaller one.
    fn sizes(&self) -> Vec<Rect> {
        let size = self.size;
        let point = snapped(centred_on(self.rank_at, size));
        if self.context.fixed_size {
            return vec![at(point, size)];
        }
        let scaled = |by: f64| PanelSize {
            width: clamp(snap(size.width * by), MIN_W, MAX_W),
            height: clamp(snap(size.height * by), MIN_H, MAX_H),
        };
        let right = Point {
            x: point.x + size.width + PLACEMENT_GAP,
            y: point.y,
        };
        let below = Point {
            x: point.x,
            y: point.y + size.height + PLACEMENT_GAP,
        };
        vec![
            at(point, size),
            at(snapped(right), scaled(1.4)),
            at(snapped(below), scaled(0.65)),
        ]
    }

    /// Where spots are looked for.
    fn searched(&self) -> Rect {
        let (size, gap) = (self.size, self.gap);
        let reach = |rect: Rect, times: f64| {
            let (mx, my) = ((size.width + gap) * times, (size.height + gap) * times);
            slab(
                rect.x - mx,
                rect.y - my,
                rect.width + mx * 2.0,
                rect.height + my * 2.0,
            )
        };
        let PlacementHints { from, within, .. } = &self.context.hints;
        if let Some(within) = within {
            return *within;
        }
        if let Some(around) = self.around {
            let kin = from.iter().flat_map(|from| from.kin.iter().copied());
            return reach(Rect::around(kin.chain([around])).unwrap_or(around), 2.0);
        }
        match self.context.view.filter(shows) {
            // A panel shrinks into the view; what keeps its size may need
            // room past it.
            Some(view) if self.context.fixed_size => reach(view, 1.0),
            Some(view) => view,
            None => reach(slab(self.looks_at.x, self.looks_at.y, 0.0, 0.0), 1.0),
        }
    }

    fn tile(&self) -> Vec<Rect> {
        let (size, gap) = (self.size, self.gap);
        let PlacementHints { from, within, .. } = &self.context.hints;
        let min = if self.context.fixed_size {
            size
        } else {
            PanelSize {
                width: MIN_W,
                height: MIN_H,
            }
        };
        let nodes = &self.space.nodes;
        let mut neighbors: Vec<Neighbor> = nodes
            .iter()
            .map(|rect| Neighbor {
                rect: *rect,
                mirrored: true,
            })
            .collect();
        // Something new also lines up with the note or skill it belongs to.
        for rect in from
            .iter()
            .flat_map(|from| [from.rect].into_iter().chain(from.kin.iter().copied()))
        {
            if !nodes.contains(&rect) {
                neighbors.push(Neighbor {
                    rect,
                    mirrored: false,
                });
            }
        }
        let corner = within.filter(|_| self.around.is_none()).map(|within| {
            let point = Point {
                x: within.x + gap,
                y: within.y + gap.max(REGION_HEADER),
            };
            at(point, size)
        });
        let guides = guides(nodes, gap);
        let blocked: Vec<Rect> = self.taken.iter().map(|other| other.inflate(gap)).collect();
        let mut free = free_rectangles(self.searched(), &blocked, min);
        let mut out: Vec<Rect> = Vec::new();
        while out.len() < self.max && !free.is_empty() {
            let mut choice: Option<(Rect, f64)> = None;
            for f in &free {
                let mut beside = self.spots_beside(*f, &neighbors);
                beside.extend(corner.filter(|corner| f.contains(*corner)));
                if beside.is_empty() {
                    beside.extend(self.spot_in_gap(*f, &neighbors, &guides));
                }
                for spot in beside {
                    let repeats = from.as_ref().map_or(0, |from| {
                        let side = side_key(from.rect, spot);
                        let same = out
                            .iter()
                            .filter(|spot| side_key(from.rect, **spot) == side);
                        same.count()
                    });
                    let cost = self.cost(spot) + SAME_SIDE * repeats as f64;
                    if choice.is_none_or(|(_, best)| cost < best) {
                        choice = Some((spot, cost));
                    }
                }
            }
            let Some((rect, _)) = choice else { break };
            out.push(rect);
            neighbors.push(Neighbor {
                rect,
                mirrored: true,
            });
            let placed = rect.inflate(gap);
            free = prune_free(
                free.iter().flat_map(|f| split_free(*f, placed)).collect(),
                min,
            );
        }
        out
    }

    /// The spots right beside a neighbor that are free (in `free`).
    fn spots_beside(&self, free: Rect, neighbors: &[Neighbor]) -> Vec<Rect> {
        let (gap, fixed) = (self.gap, self.context.fixed_size);
        let mut out = Vec::new();
        for Neighbor { rect, mirrored } in neighbors {
            let beside = size_of(*rect);
            if !fixed && *mirrored && !is_panel_size(beside) {
                continue;
            }
            let own = if fixed || !mirrored {
                self.size
            } else {
                beside
            };
            let (x, y) = (rect.x, rect.y);
            let points = [
                (x + rect.width + gap, y),
                (x - own.width - gap, y),
                (x, y + rect.height + gap),
                (x, y - own.height - gap),
            ];
            let spots = points.map(|(x, y)| at(Point { x, y }, own));
            out.extend(spots.into_iter().filter(|spot| free.contains(*spot)));
        }
        out
    }

    /// The spot in a free rect nothing lines up with: a neighbor's size where
    /// it fits, else the whole gap when that is useful and not an awkward
    /// shape, else the size asked for; as near to the ranking point as it
    /// goes.
    fn spot_in_gap(
        &self,
        free: Rect,
        neighbors: &[Neighbor],
        (guides_x, guides_y): &(Vec<f64>, Vec<f64>),
    ) -> Option<Rect> {
        let (size, gap, fixed) = (self.size, self.gap, self.context.fixed_size);
        let (avail_w, avail_h) = (free.width, free.height);
        let mirrored = neighbors.iter().filter(|neighbor| neighbor.mirrored);
        let mirrored: Vec<Rect> = mirrored
            .map(|neighbor| neighbor.rect.inflate(gap))
            .collect();
        let neighbor = matched_neighbor_size(free, &mirrored, gap, self.rank_at);
        let fits =
            |size: PanelSize| avail_w >= size.width - FIT_TOL && avail_h >= size.height - FIT_TOL;
        let (want, filled) = match neighbor.filter(|_| !fixed) {
            Some(neighbor) if fits(neighbor) => (neighbor, false),
            Some(_) if avail_w < USEFUL_MIN_W || avail_h < USEFUL_MIN_H => return None,
            Some(_) => (size_of(free), true),
            None if fits(size) => (size, false),
            None => return None,
        };
        let own = if fixed {
            size
        } else {
            PanelSize {
                width: clamp(want.width, MIN_W, MAX_W.min(avail_w)),
                height: clamp(want.height, MIN_H, MAX_H.min(avail_h)),
            }
        };
        let shape = (own.width / own.height) / (size.width / size.height);
        if filled && !(1.0 / FILL_AR_FACTOR..=FILL_AR_FACTOR).contains(&shape) {
            return None;
        }
        let along = |at: f64, length: f64, lines: &[f64], from: f64, room: f64| {
            clamp(
                snap_axis(at - length / 2.0, length, lines),
                from,
                from + room - length,
            )
        };
        let point = Point {
            x: along(self.rank_at.x, own.width, guides_x, free.x, avail_w),
            y: along(self.rank_at.y, own.height, guides_y, free.y, avail_h),
        };
        Some(at(point, own))
    }

    /// Spots a region has room for once it grows, keeping clear of all that is
    /// around it: on the right or below, else on the left or above. They
    /// continue the row or column of `beside`, else of all it holds. The
    /// regions around it grow with it.
    fn growth_spots(&self, region: Rect, size: PanelSize, beside: Option<Rect>) -> Vec<Spot> {
        let (things, gap) = (&self.things, self.gap);
        let held = things.iter().copied();
        let contents = Rect::around(held.filter(|thing| region.holds(thing.center())));
        let level = beside
            .filter(|beside| region.holds(beside.center()))
            .or(contents);
        let mut around: Vec<Rect> = self
            .space
            .regions
            .iter()
            .copied()
            .filter(|other| *other != region && other.contains(region))
            .collect();
        around.sort_by(|a, b| area_size(*a).total_cmp(&area_size(*b)));

        let grown = |x: f64, y: f64| -> Option<Spot> {
            let spot = at(Point { x, y }, size);
            let room = spot.inflate(gap - 1.0);
            if things.iter().any(|thing| room.overlaps(*thing)) {
                return None;
            }
            let mut grows = Vec::new();
            let mut inner = spot;
            for outer in [region].into_iter().chain(around.iter().copied()) {
                let with_room = inner.inflate(PLACEMENT_GAP);
                let needed = if outer == region { with_room } else { inner };
                if outer.contains(needed) {
                    break;
                }
                let to = Rect::around([outer, with_room])?;
                let reaches = |other: &Rect| to.overlaps(*other) && !outer.overlaps(*other);
                let mut others = self.space.regions.iter();
                if things.iter().any(reaches)
                    || others
                        .any(|other| *other != region && !around.contains(other) && reaches(other))
                {
                    return None;
                }
                grows.push(RegionGrowth { region: outer, to });
                inner = to;
            }
            (!grows.is_empty()).then_some(Spot { rect: spot, grows })
        };
        let (Some(full), Some(level)) = (contents, level) else {
            let corner = grown(region.x + PLACEMENT_GAP, region.y + PLACEMENT_GAP);
            return corner.into_iter().collect();
        };
        let onward = [
            (full.x + full.width + gap, level.y),
            (level.x, full.y + full.height + gap),
        ];
        let back = [
            (full.x - size.width - gap, level.y),
            (level.x, full.y - size.height - gap),
        ];
        let spots = |at: [(f64, f64); 2]| -> Vec<Spot> {
            at.into_iter().filter_map(|(x, y)| grown(x, y)).collect()
        };
        let onward = spots(onward);
        if onward.is_empty() {
            spots(back)
        } else {
            onward
        }
    }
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
                    let c = n.center();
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
    if !f.overlaps(obstacle) {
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
        out.push(slab(fl, ft, ol - fl, f.height));
    }
    if or < fr {
        out.push(slab(or, ft, fr - or, f.height));
    }
    if ot > ft {
        out.push(slab(fl, ft, f.width, ot - ft));
    }
    if ob < fb {
        out.push(slab(fl, ob, f.width, fb - ob));
    }
    out
}

/// Drops too-small and contained rectangles, at most 80 kept.
fn prune_free(rects: Vec<Rect>, min: PanelSize) -> Vec<Rect> {
    let mut out: Vec<Rect> = Vec::new();
    for r in rects {
        if r.width < min.width || r.height < min.height || out.iter().any(|o| o.contains(r)) {
            continue;
        }
        out.retain(|o| !r.contains(*o));
        out.push(r);
        if out.len() >= 80 {
            break;
        }
    }
    out
}

fn free_rectangles(area: Rect, obstacles: &[Rect], min: PanelSize) -> Vec<Rect> {
    let mut free = vec![area];
    for obstacle in obstacles {
        free = prune_free(
            free.iter()
                .flat_map(|f| split_free(*f, *obstacle))
                .collect(),
            min,
        );
    }
    free
}

fn slab(x: f64, y: f64, width: f64, height: f64) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

/// Legacy `Math.round` to the grid: halves round up.
fn snap(value: f64) -> f64 {
    (value / CANVAS_GRID_SIZE + 0.5).floor() * CANVAS_GRID_SIZE
}

/// Legacy clamp: the low bound wins when the bounds cross.
fn clamp(value: f64, low: f64, high: f64) -> f64 {
    low.max(high.min(value))
}

fn at(point: Point, size: PanelSize) -> Rect {
    Rect {
        x: point.x,
        y: point.y,
        width: size.width,
        height: size.height,
    }
}

fn size_of(rect: Rect) -> PanelSize {
    PanelSize {
        width: rect.width,
        height: rect.height,
    }
}

fn centred_on(at: Point, size: PanelSize) -> Point {
    Point {
        x: at.x - size.width / 2.0,
        y: at.y - size.height / 2.0,
    }
}

fn snapped(point: Point) -> Point {
    Point {
        x: snap(point.x),
        y: snap(point.y),
    }
}
#[cfg(test)]
mod tests {
    use super::slab as rect;
    use super::*;

    fn plan_placement(
        nodes: &[Rect],
        size: PanelSize,
        context: PlacementContext,
        pick: bool,
    ) -> PlacementPlan {
        let spots = if pick { MAX_PLACEMENTS } else { 1 };
        super::plan_placement(&CanvasSpace::of(nodes), size, &context, spots)
    }

    fn rects(plan: PlacementPlan) -> Vec<Rect> {
        match plan {
            PlacementPlan::Place(spot) => vec![spot.rect],
            PlacementPlan::Pick(spots) => spots.into_iter().map(|spot| spot.rect).collect(),
        }
    }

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
        assert_eq!(
            plan,
            PlacementPlan::Place(rect(700.0, 400.0, 600.0, 400.0).into())
        );
        // Undrawn: legacy's fixed first spot.
        assert_eq!(
            plan_placement(&[], TERMINAL, PlacementContext::default(), true),
            PlacementPlan::Place(rect(100.0, 100.0, 600.0, 400.0).into())
        );
    }

    #[test]
    fn a_free_slot_is_searched_in_four_directions() {
        let nodes = [
            rect(0.0, 0.0, 600.0, 400.0),
            rect(640.0, 0.0, 600.0, 400.0),
            rect(0.0, 440.0, 600.0, 400.0),
        ];
        let free = |nodes: &[Rect]| {
            find_free_position(&CanvasSpace::of(nodes), Some(nodes[0]), TERMINAL, None)
        };
        // A wide node: the slot below has the nearest centre.
        assert_eq!(free(&nodes[..1]), Point { x: 0.0, y: 440.0 });
        // Below and right are taken: each ray jumps past its obstacle, so
        // the slot above wins.
        assert_eq!(free(&nodes), Point { x: 0.0, y: -440.0 });
    }

    #[test]
    fn the_picker_offers_aligned_copies_of_the_focused_node_best_first() {
        let focused = rect(0.0, 0.0, 600.0, 400.0);
        let context = PlacementContext {
            focused: Some(focused),
            view: Some(rect(-1000.0, -800.0, 2600.0, 2000.0)),
            ..Default::default()
        };
        let spots = rects(plan_placement(&[focused], TERMINAL, context, true));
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
            assert!(!a.overlaps(focused));
            for b in &spots[i + 1..] {
                assert!(!a.overlaps(*b));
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
        let spots = rects(plan_placement(&nodes, TERMINAL, context, true));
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
            nudge_to_free(
                &CanvasSpace::of(nodes),
                TERMINAL,
                Point { x: 1009.0, y: 31.0 }
            ),
            Point { x: 1000.0, y: 40.0 }
        );
        let placed = nudge_to_free(
            &CanvasSpace::of(nodes),
            TERMINAL,
            Point { x: 10.0, y: 10.0 },
        );
        assert!(!nodes[0].overlaps(at(placed, TERMINAL)));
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
        let neighbor = rect(1000.0, 1000.0, 600.0, 400.0).inflate(40.0);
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
        assert!(enclosing.contains(rect(-0.4, 0.0, 100.4, 100.0)));
        assert!(!enclosing.contains(rect(-1.0, 0.0, 50.0, 50.0)));
    }
}
