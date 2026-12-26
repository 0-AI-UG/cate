//! What Cate suggests with a new thing on a canvas: an area around it, what it
//! is for and what that is connected to. Connections are never suggested: a
//! line sends context to an agent, which is a person's decision. When an area
//! makes sense is learned from Electron's example canvases
//! (`scripts/placement-model`).

use super::*;
use crate::canvas::area_of_rect;
use std::collections::BTreeSet;

/// One per fact of `Document::suggest_area`, then the bias.
const AREA_WEIGHTS: [f64; 6] = [3.584, -2.496, 3.184, 1.016, -0.741, -0.128];
const BIAS: f64 = -5.186;

impl Document {
    /// The area to put around a new thing at `spot` that belongs to `origins`,
    /// if one makes sense: around them, what the new thing is for, and all
    /// they are connected to. Never inside an area nor around foreign things.
    pub fn suggest_area(
        &self,
        canvas: &CanvasId,
        spot: Rect,
        origins: &[RelationEnd],
    ) -> Option<Rect> {
        let canvas = self.canvases.get(canvas)?;
        let areas = &canvas.areas;
        let in_area = |rect: Rect| area_of_rect(areas, rect).is_some();
        if in_area(spot) {
            return None;
        }
        let mut all: Vec<(RelationEnd, Rect)> = Vec::new();
        for node in canvas.nodes.values() {
            let panels = node.dock.panels();
            all.extend(panels.map(|id| (id.clone().into(), node.rect)));
        }
        let notes = canvas.notes.iter();
        all.extend(notes.map(|(id, note)| (RelationEnd::Note { id: id.clone() }, note.rect)));
        let skills = canvas.skills.iter();
        all.extend(skills.map(|(id, skill)| (RelationEnd::Skill { id: id.clone() }, skill.rect)));

        let mut group: BTreeSet<&RelationEnd> = origins.iter().collect();
        loop {
            let before = group.len();
            for Relation { from, to, .. } in self.relations.values() {
                if group.contains(from) != group.contains(to) {
                    group.extend([from, to]);
                }
            }
            if group.len() == before {
                break;
            }
        }
        let (members, others): (Vec<_>, Vec<_>) =
            all.iter().partition(|(end, _)| group.contains(end));
        if members.is_empty() || members.iter().any(|(_, rect)| in_area(*rect)) {
            return None;
        }
        let held = members.iter().map(|(_, rect)| *rect);
        let corner = Point {
            x: spot.x,
            y: spot.y,
        };
        let area = CanvasArea::new_rect(corner, held.chain([spot]));
        // Tabs of one node are all in it.
        let others = others.iter().map(|(_, rect)| *rect);
        let others = others.filter(|rect| !members.iter().any(|(_, own)| own == rect));
        let foreign: Vec<Rect> = others.chain(areas.values().map(|area| area.rect)).collect();
        if foreign.iter().any(|other| other.overlaps(area)) {
            return None;
        }
        let in_areas = all.iter().filter(|(_, rect)| in_area(*rect)).count();
        let agents = members.iter().filter(|(end, _)| {
            let panel = end.panel().and_then(|id| self.panels.get(id));
            panel.is_some_and(|panel| panel.kind == PanelKind::Terminal)
        });
        let mut agents: Vec<Rect> = agents.map(|(_, rect)| *rect).collect();
        agents.dedup();
        let is = |fact: bool| f64::from(u8::from(fact));
        let facts = [
            is(members.len() + 1 >= 3),
            is(members.len() + 1 >= 4),
            is(!areas.is_empty()),
            in_areas as f64 / all.len() as f64,
            is(!foreign.is_empty()),
            is(agents.len() > 2),
        ];
        let sum: f64 = facts.iter().zip(AREA_WEIGHTS).map(|(a, b)| a * b).sum();
        // As likely as not at 0 (a logistic model).
        (sum + BIAS > 0.0).then_some(area)
    }
}
