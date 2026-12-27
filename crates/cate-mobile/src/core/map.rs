//! A canvas and the relations as the app's map draws them: areas, notes and
//! skills, what flows to each panel, and every relation's curve.

use cate_model::{
    CanvasId, CanvasItem, Document, Panel, PanelId, Point, Rect, RelationEnd, canvas,
    canvas::ConnectionCurve,
    relations::{RelationContextMode, context_sources},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;

/// `MobileCanvasRect`.
#[derive(Serialize, Deserialize, Clone, Copy)]
pub(super) struct AppRect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

impl From<Rect> for AppRect {
    fn from(rect: Rect) -> Self {
        Self {
            x: rect.x,
            y: rect.y,
            width: rect.width,
            height: rect.height,
        }
    }
}

impl From<AppRect> for Rect {
    fn from(rect: AppRect) -> Self {
        Self {
            x: rect.x,
            y: rect.y,
            width: rect.width,
            height: rect.height,
        }
    }
}

/// `MobileCanvas`.
#[derive(Serialize)]
pub(super) struct Canvas {
    id: String,
    nodes: Vec<Node>,
    areas: Vec<Area>,
    notes: Vec<Note>,
    skills: Vec<Skill>,
}

#[derive(Serialize)]
struct Node {
    id: String,
    rect: AppRect,
    panels: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Area {
    id: String,
    title: String,
    rect: AppRect,
    color: Option<String>,
    worktree_id: Option<String>,
    panels: Vec<String>,
    holds: Holds,
}

#[derive(Serialize)]
struct Holds {
    nodes: Vec<String>,
    notes: Vec<String>,
    skills: Vec<String>,
    areas: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Note {
    id: String,
    text: String,
    rect: AppRect,
    author: Option<String>,
    send_to: Vec<String>,
}

#[derive(Serialize)]
struct Skill {
    id: String,
    names: Vec<String>,
    rect: AppRect,
}

fn ids<'a>(panels: impl IntoIterator<Item = &'a PanelId>) -> Vec<String> {
    panels
        .into_iter()
        .map(|id| id.as_str().to_owned())
        .collect()
}

pub(super) fn canvas(document: &Document, id: &CanvasId, theme: &Value) -> Option<Canvas> {
    let canvas = document.canvases.get(id)?;
    let nodes = canvas
        .nodes_by_creation()
        .into_iter()
        .map(|(id, node)| Node {
            id: id.as_str().to_owned(),
            rect: node.rect.into(),
            panels: ids(node.dock.panels()),
        })
        .collect();
    let areas = canvas::largest_first(&canvas.areas)
        .into_iter()
        .map(|(area_id, area)| {
            let held = document.area_holdings(id, area_id);
            let mut holds = Holds {
                nodes: held.nodes.iter().map(|id| id.as_str().to_owned()).collect(),
                notes: Vec::new(),
                skills: Vec::new(),
                areas: Vec::new(),
            };
            for item in &held.items {
                match item {
                    cate_model::CanvasItemId::Area { id } => holds.areas.push(id.as_str().into()),
                    cate_model::CanvasItemId::Note { id } => holds.notes.push(id.as_str().into()),
                    cate_model::CanvasItemId::Skill { id } => holds.skills.push(id.as_str().into()),
                }
            }
            let item = CanvasItem::Area {
                id: area_id.clone(),
                area: area.clone(),
            };
            Area {
                id: area_id.as_str().to_owned(),
                title: area.title.clone(),
                rect: area.rect.into(),
                color: document
                    .item_color(&item)
                    .and_then(|key| super::theme::color(theme, key)),
                worktree_id: document
                    .area_worktree(area)
                    .map(|id| id.as_str().to_owned()),
                panels: ids(&document.area_panels(id, area_id)),
                holds,
            }
        })
        .collect();
    let notes = canvas
        .notes
        .iter()
        .map(|(id, note)| Note {
            id: id.as_str().to_owned(),
            text: note.text.clone(),
            rect: note.rect.into(),
            author: note.author.clone(),
            send_to: ids(&document.note_panels(id)),
        })
        .collect();
    let skills = canvas
        .skills
        .iter()
        .map(|(id, skill)| Skill {
            id: id.as_str().to_owned(),
            names: skill.names.clone(),
            rect: skill.rect.into(),
        })
        .collect();
    Some(Canvas {
        id: id.as_str().to_owned(),
        nodes,
        areas,
        notes,
        skills,
    })
}

/// `MobileRelation`.
#[derive(Serialize)]
pub(super) struct Relation {
    id: String,
    curve: Option<Curve>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Curve {
    canvas_id: String,
    from_id: String,
    to_id: String,
    start: Point,
    segments: Vec<Segment>,
    midpoint: Point,
    arrow: [Point; 3],
}

#[derive(Serialize)]
struct Segment {
    c1: Point,
    c2: Point,
    end: Point,
}

/// What a relation's end is drawn at on a canvas: a node, or the item itself.
fn drawn_at(document: &Document, canvas: &CanvasId, end: &RelationEnd) -> Option<(String, Rect)> {
    if let Some(panel) = end.panel() {
        let (on, node, record) = document.canvas_node_of(panel)?;
        return (on == canvas).then(|| (node.as_str().to_owned(), record.rect));
    }
    let item = end.item()?;
    let rect = document.canvases.get(canvas)?.item(&item)?.rect();
    let id = match &item {
        cate_model::CanvasItemId::Area { id } => id.as_str(),
        cate_model::CanvasItemId::Note { id } => id.as_str(),
        cate_model::CanvasItemId::Skill { id } => id.as_str(),
    };
    Some((id.to_owned(), rect))
}

/// The relations, each with its curve on the canvas that shows both its ends,
/// as the desktop draws it.
pub(super) fn relations(document: &Document) -> Vec<Relation> {
    let ways: BTreeSet<_> = document
        .relations
        .values()
        .map(|relation| (relation.from.clone(), relation.to.clone()))
        .collect();
    let curve = |relation: &cate_model::Relation| {
        let paired = ways.contains(&(relation.to.clone(), relation.from.clone()));
        document.canvases.keys().find_map(|canvas| {
            let (from_id, from) = drawn_at(document, canvas, &relation.from)?;
            let (to_id, to) = drawn_at(document, canvas, &relation.to)?;
            if from_id == to_id {
                return None;
            }
            let drawn = ConnectionCurve::drawn(from, to, relation, paired, Some, 1.0)?;
            Some(Curve {
                canvas_id: canvas.as_str().to_owned(),
                from_id,
                to_id,
                start: drawn.start,
                segments: drawn
                    .segments
                    .map(|[c1, c2, end]| Segment { c1, c2, end })
                    .into(),
                midpoint: drawn.midpoint,
                arrow: drawn.arrow,
            })
        })
    };
    document
        .relations
        .iter()
        .map(|(id, relation)| Relation {
            id: id.as_str().to_owned(),
            curve: curve(relation),
        })
        .collect()
}

/// `MobileConnected`: something whose context flows to a panel.
#[derive(Serialize)]
pub(super) struct Connected {
    end: RelationEnd,
    title: String,
    direct: bool,
    shared: bool,
}

/// What the app shows of a panel's part in relations.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Part {
    relatable: bool,
    execution: bool,
    context_mode: &'static str,
    context_mode_label: &'static str,
    connected: Vec<Connected>,
}

pub(super) fn part(document: &Document, id: &PanelId, panel: &Panel) -> Part {
    let mode = RelationContextMode::of(panel);
    Part {
        relatable: panel.kind.takes_part_in_relations(),
        execution: panel.kind.takes_prompts(),
        context_mode: mode.as_str(),
        context_mode_label: mode.label(),
        connected: context_sources(document, id)
            .into_iter()
            .map(|source| Connected {
                title: source.name().to_owned(),
                end: source.end,
                direct: source.direct,
                shared: source.shared,
            })
            .collect(),
    }
}
