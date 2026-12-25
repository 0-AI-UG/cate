//! What a new thing on a canvas belongs to, read from the document: the area
//! it stays in, what it goes beside, and what is there already for the same
//! reason. The one place that turns "this is selected" (or "this panel opened
//! it") into a spot, for a person on any client, an agent and the CLI alike.

use super::*;
use crate::{
    PanelSize,
    canvas::{
        CanvasSpace, ConnectionCurve, PAIR_BEND, PlacementHints, PlacementSource, RegionGrowth,
        Spot, area_chain, area_of_rect, best_spot, opposite, parent_area,
    },
};
use std::collections::BTreeSet;

/// What is placed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlacementSubject {
    Panel(PanelKind),
    /// A note or a skill, which goes to an agent.
    Brief,
    Area,
}

/// Where something new may go and what it goes beside.
#[derive(Debug, Clone, Default)]
pub struct Placing {
    pub space: CanvasSpace,
    pub hints: PlacementHints,
}

/// What a panel or item is to the lines: agents are the panels context flows
/// into, whatever their kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Agent,
    Work,
    Brief,
    Area,
}

fn axis(side: Side, along: f64, up: f64) -> f64 {
    match side {
        Side::Left | Side::Right => along,
        Side::Top | Side::Bottom => up,
    }
}

/// The side of `a` that `b` is on; none for one off a corner, which is on two.
fn side_of(a: Rect, b: Rect) -> Option<Side> {
    let (from, to) = (a.center(), b.center());
    // By the gap between them, so wide panels above each other are above.
    let across = (to.x - from.x).abs() - (a.width + b.width) / 2.0;
    let down = (to.y - from.y).abs() - (a.height + b.height) / 2.0;
    if across >= 0.0 && down >= 0.0 {
        return None;
    }
    Some(if across >= down {
        if to.x >= from.x {
            Side::Right
        } else {
            Side::Left
        }
    } else if to.y >= from.y {
        Side::Bottom
    } else {
        Side::Top
    })
}

/// Whether all of `b` is past the `side` edge of `a`, level with it or not.
fn is_past(a: Rect, b: Rect, side: Side) -> bool {
    let (low, high) = (
        axis(side, b.x, b.y),
        axis(side, b.x + b.width, b.y + b.height),
    );
    match side {
        Side::Right | Side::Bottom => low >= axis(side, a.x + a.width, a.y + a.height),
        Side::Left | Side::Top => high <= axis(side, a.x, a.y),
    }
}

/// The side most of `sides` name, when more than half do.
fn habit(sides: impl IntoIterator<Item = Option<Side>>, at_least: usize) -> Option<Side> {
    let sides: Vec<Side> = sides.into_iter().flatten().collect();
    let common = |side: &Side| sides.iter().filter(|other| *other == side).count() * 2;
    let most = sides.iter().find(|side| common(side) > sides.len());
    most.copied().filter(|_| sides.len() >= at_least)
}

impl CanvasSpace {
    /// The space as something new without anything it belongs to finds it: an
    /// area stays clear of every area, all else may go into one.
    fn open_to(mut self, subject: PlacementSubject) -> Placing {
        if subject == PlacementSubject::Area {
            self.solids.append(&mut self.regions);
            return Placing {
                space: self,
                hints: PlacementHints::default(),
            };
        }
        Placing {
            space: self,
            hints: PlacementHints {
                grow: true,
                ..Default::default()
            },
        }
    }
}

/// One canvas while something is placed on it.
struct Board<'a> {
    document: &'a Document,
    canvas: &'a Canvas,
    agents: BTreeSet<PanelKind>,
}

impl Board<'_> {
    fn rect(&self, end: &RelationEnd) -> Option<Rect> {
        match end {
            RelationEnd::Panel { id } => {
                let mut nodes = self.canvas.nodes.values();
                let node = nodes.find(|node| node.dock.stack_of(id).is_some())?;
                Some(node.rect)
            }
            RelationEnd::Note { id } => Some(self.canvas.notes.get(id)?.rect),
            RelationEnd::Skill { id } => Some(self.canvas.skills.get(id)?.rect),
            RelationEnd::Area { id, .. } => Some(self.canvas.areas.get(id)?.rect),
        }
    }

    fn part(&self, end: &RelationEnd) -> Part {
        match end {
            RelationEnd::Panel { id } => {
                let kind = self.document.panels.get(id).map(|panel| panel.kind);
                match kind.is_some_and(|kind| self.agents.contains(&kind)) {
                    true => Part::Agent,
                    false => Part::Work,
                }
            }
            RelationEnd::Area { .. } => Part::Area,
            RelationEnd::Note { .. } | RelationEnd::Skill { .. } => Part::Brief,
        }
    }

    fn relations(&self) -> impl Iterator<Item = &Relation> {
        self.document.relations.values()
    }

    /// What belongs to `end` as something new with `part` would: an agent
    /// hands on along the line, all else flows into what it belongs to.
    fn belonging(&self, part: Part, end: &RelationEnd) -> Vec<RelationEnd> {
        let relations = self.relations().filter_map(|Relation { from, to, .. }| {
            let (own, other) = match part {
                Part::Agent => (from, to),
                _ => (to, from),
            };
            (own.same_thing(end) && self.part(other) == part).then(|| other.clone())
        });
        relations.collect()
    }

    /// What was put last into `area`, or outside every one.
    fn newest(&self, area: Option<&AreaId>) -> Option<RelationEnd> {
        let here = |rect| area_of_rect(&self.canvas.areas, rect) == area;
        let nodes = self.canvas.nodes_by_creation();
        let node = nodes.into_iter().rev().find(|(_, node)| here(node.rect));
        if let Some((_, node)) = node {
            return node.dock.panels().next().map(|id| id.clone().into());
        }
        let mut skills = self.canvas.skills.iter();
        let skill = skills.rfind(|(_, skill)| here(skill.rect));
        let mut notes = self.canvas.notes.iter();
        let note = notes.rfind(|(_, note)| here(note.rect));
        skill
            .map(|(id, _)| RelationEnd::Skill { id: id.clone() })
            .or(note.map(|(id, _)| RelationEnd::Note { id: id.clone() }))
    }
}

fn distinct(rects: impl IntoIterator<Item = Rect>) -> Vec<Rect> {
    let mut out: Vec<Rect> = Vec::new();
    for rect in rects {
        if !out.contains(&rect) {
            out.push(rect);
        }
    }
    out
}

impl Document {
    /// What a canvas holds, as placement sees it, with the lines drawn on it.
    pub fn canvas_space(&self, canvas: &CanvasId) -> CanvasSpace {
        let Some(record) = self.canvases.get(canvas) else {
            return CanvasSpace::default();
        };
        let board = self.board(record);
        let joined: BTreeSet<_> = self.relations.values().map(|r| (&r.from, &r.to)).collect();
        let curves = self.relations.values().filter_map(|relation| {
            let (from, to) = (board.rect(&relation.from)?, board.rect(&relation.to)?);
            let mut curve = ConnectionCurve::between(from, to, relation, Some, 1.0)?;
            if relation.waypoint.is_none() && joined.contains(&(&relation.to, &relation.from)) {
                curve.pass_beside(PAIR_BEND);
            }
            Some(curve)
        });
        let nodes = record.nodes_by_creation().into_iter();
        let notes = record.notes.values().map(|note| note.rect);
        CanvasSpace {
            nodes: nodes.map(|(_, node)| node.rect).collect(),
            solids: notes
                .chain(record.skills.values().map(|skill| skill.rect))
                .collect(),
            regions: record.areas.values().map(|area| area.rect).collect(),
            lines: curves
                .flat_map(|curve| curve.points().collect::<Vec<_>>())
                .collect(),
        }
    }

    fn board<'a>(&'a self, canvas: &'a Canvas) -> Board<'a> {
        let receivers = self.relations.values().filter_map(|r| r.to.panel());
        Board {
            document: self,
            canvas,
            agents: receivers
                .filter_map(|id| Some(self.panels.get(id)?.kind))
                .collect(),
        }
    }

    /// Where a `subject` that belongs to `origins` may go, and what it goes
    /// beside. An area is named by the port something flows through; a
    /// selected one by its way out, which is inside it.
    ///
    /// - It stays in the area all of them are in, or in the area that is
    ///   selected; one that is in none stays out of every area.
    /// - It goes beside what it belongs to and joins the line of what is
    ///   connected to that in the same way: what an agent works on, the agents
    ///   it hands on to, or the notes and skills it is given. They say on which
    ///   side, else the rest of the canvas does, else notes and skills go left
    ///   and all else right.
    /// - For one of such a line, it continues that line.
    /// - An area goes beside what it belongs to, in the area around that.
    pub fn placing(
        &self,
        canvas: &CanvasId,
        subject: PlacementSubject,
        origins: &[RelationEnd],
    ) -> Placing {
        let space = self.canvas_space(canvas);
        let Some(record) = self.canvases.get(canvas) else {
            return space.open_to(subject);
        };
        let areas = &record.areas;
        let board = self.board(record);
        let there: Vec<(&RelationEnd, Rect)> = origins
            .iter()
            .filter_map(|origin| Some((origin, board.rect(origin)?)))
            .collect();
        if there.is_empty() {
            return space.open_to(subject);
        }

        // In a selected area; beside it for another area, or what flows into
        // it.
        let inside = |origin: &RelationEnd| {
            let way_in = matches!(origin, RelationEnd::Area { port, .. } if *port == AreaPort::In);
            board.part(origin) == Part::Area && subject != PlacementSubject::Area && !way_in
        };
        // The area it stays in: the smallest one around all it belongs to.
        let homes: Vec<Vec<&AreaId>> = there
            .iter()
            .map(|(origin, rect)| {
                let area = match origin {
                    RelationEnd::Area { id, .. } if inside(origin) => {
                        areas.get_key_value(id).map(|(id, _)| id)
                    }
                    RelationEnd::Area { id, .. } => parent_area(areas, id),
                    _ => area_of_rect(areas, *rect),
                };
                area_chain(areas, area).collect()
            })
            .collect();
        let shared = |area: &&&AreaId| homes.iter().all(|other| other.contains(area));
        let home: Option<&AreaId> = homes[0].iter().find(shared).copied();
        let open = area_chain(areas, home).map(|area| areas[area].rect);
        let open: Vec<Rect> = open.collect();
        let mut within = Placing {
            space,
            hints: PlacementHints {
                grow: true,
                within: home.map(|area| areas[area].rect),
                from: None,
            },
        };
        let shut = within.space.regions.iter().copied();
        let shut: Vec<Rect> = shut.filter(|region| !open.contains(region)).collect();
        within.space.solids.extend(shut);
        within.space.regions = open;

        // A selected area stands for what was put in it last.
        let sources: Vec<(RelationEnd, Rect)> = there
            .iter()
            .filter_map(|(origin, rect)| {
                if !inside(origin) {
                    return Some(((*origin).clone(), *rect));
                }
                let newest = board.newest(home)?;
                let rect = board.rect(&newest)?;
                Some((newest, rect))
            })
            .collect();
        let Some((lead, rect)) = sources.last() else {
            return within;
        };
        let rect = *rect;
        let part = match subject {
            PlacementSubject::Panel(kind) if board.agents.contains(&kind) => Part::Agent,
            PlacementSubject::Panel(_) => Part::Work,
            PlacementSubject::Brief => Part::Brief,
            PlacementSubject::Area => Part::Area,
        };
        // What it is measured by: here, and not what it belongs to itself.
        let rects = |ends: Vec<RelationEnd>| {
            let ends = ends.iter().filter_map(|end| board.rect(end));
            distinct(ends.filter(|rect| {
                area_of_rect(areas, *rect) == home && !sources.iter().any(|(_, own)| own == rect)
            }))
        };
        let beside = |rect: Rect, side: Side, line: Vec<Rect>| {
            let others = sources.iter().map(|(_, other)| *other);
            let kin = distinct(
                line.into_iter()
                    .chain(others.filter(|other| *other != sources[sources.len() - 1].1)),
            );
            let mut placing = within.clone();
            placing.hints.from = Some(PlacementSource {
                rect,
                side,
                kin: kin.into_iter().filter(|other| *other != rect).collect(),
            });
            placing
        };

        // One of a line: it goes on, seen from what the line belongs to.
        if part != Part::Agent && board.part(lead) == part {
            let owners: Vec<RelationEnd> = board
                .relations()
                .filter(|relation| relation.from.same_thing(lead))
                .map(|relation| relation.to.clone())
                .collect();
            let line = owners.iter().flat_map(|end| board.belonging(part, end));
            let line = rects(line.collect());
            if let Some(owner) = rects(owners).first().copied() {
                let sides = [rect].into_iter().chain(line.iter().copied());
                if let Some(side) = habit(sides.map(|other| side_of(owner, other)), 1) {
                    let line = line.into_iter().filter(|rect| is_past(owner, *rect, side));
                    return beside(owner, side, [rect].into_iter().chain(line).collect());
                }
            }
            if part == Part::Brief {
                return beside(rect, Side::Bottom, Vec::new());
            }
        }

        let line = sources
            .iter()
            .flat_map(|(end, _)| board.belonging(part, end));
        let line = rects(line.collect());
        // Onward from what handed on to it.
        let givers = || {
            let givers = board.relations().filter(|relation| {
                part == Part::Agent
                    && relation.to.same_thing(lead)
                    && board.part(&relation.from) == part
            });
            let givers = rects(givers.map(|relation| relation.from.clone()).collect());
            habit(
                givers
                    .iter()
                    .map(|other| side_of(rect, *other).map(opposite)),
                1,
            )
        };
        let elsewhere = || {
            let sides = board.relations().filter_map(|Relation { from, to, .. }| {
                let (at, other) = match part {
                    Part::Agent => (from, to),
                    _ => (to, from),
                };
                let (a, b) = (board.rect(at)?, board.rect(other)?);
                (board.part(at) == Part::Agent && board.part(other) == part && a != b)
                    .then(|| side_of(a, b))
            });
            habit(sides, 2)
        };
        let side = habit(line.iter().map(|other| side_of(rect, *other)), 1)
            .or_else(givers)
            .or_else(elsewhere)
            .unwrap_or(match part {
                Part::Brief => Side::Left,
                _ => Side::Right,
            });
        let line = line.into_iter().filter(|other| is_past(rect, *other, side));
        beside(rect, side, line.collect())
    }

    /// The best spot for something nobody picks a spot for.
    pub fn spot_for(
        &self,
        canvas: &CanvasId,
        subject: PlacementSubject,
        size: PanelSize,
        origins: &[RelationEnd],
    ) -> Spot {
        let Placing { space, hints } = self.placing(canvas, subject, origins);
        let fixed = !matches!(subject, PlacementSubject::Panel(_));
        best_spot(&space, size, hints, fixed)
    }

    /// The changes that make the room a spot needs in its areas, for the batch
    /// that puts something there.
    pub fn growth_changes(&self, canvas: &CanvasId, grows: &[RegionGrowth]) -> Vec<Operation> {
        let Some(record) = self.canvases.get(canvas) else {
            return Vec::new();
        };
        let changes = grows.iter().filter_map(|RegionGrowth { region, to }| {
            let mut areas = record.areas.iter();
            let (id, _) = areas.find(|(_, area)| area.rect == *region)?;
            Some(Operation::UpdateItem {
                canvas: canvas.clone(),
                patch: CanvasItemPatch::Area {
                    id: id.clone(),
                    patch: AreaPatch {
                        rect: Some(*to),
                        ..Default::default()
                    },
                },
            })
        });
        changes.collect()
    }
}
