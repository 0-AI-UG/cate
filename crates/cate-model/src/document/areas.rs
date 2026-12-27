//! Areas read from the document: which one a panel or item is in, what one
//! holds, and what moves with it. Membership follows from position.

use super::*;
use crate::canvas::{area_chain, area_of_rect, is_within_area};
use std::collections::BTreeSet;

/// The size of a new area and a new note, in canvas units.
const AREA_SIZE: (f64, f64) = (1200.0, 800.0);
const NOTE_SIZE: (f64, f64) = (240.0, 160.0);
/// Room an area made around things leaves on each side.
const AREA_PADDING: f64 = 40.0;

/// Nodes and items of one canvas: what is selected on it, moves together or
/// lies in an area.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CanvasThings {
    pub nodes: BTreeSet<NodeId>,
    pub items: BTreeSet<CanvasItemId>,
}

impl CanvasThings {
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty() && self.items.is_empty()
    }

    pub fn len(&self) -> usize {
        self.nodes.len() + self.items.len()
    }
}

impl CanvasArea {
    /// Where a new area goes: around `around` when it holds anything, else
    /// with its top left at `point`.
    pub fn new_rect(point: Point, around: impl IntoIterator<Item = Rect>) -> Rect {
        let (width, height) = AREA_SIZE;
        Rect::around(around).map_or(
            Rect {
                x: point.x,
                y: point.y,
                width,
                height,
            },
            |around| around.inflate(AREA_PADDING),
        )
    }
}

impl CanvasNote {
    /// Where a new note goes: its top left at `point`.
    pub fn new_rect(point: Point) -> Rect {
        let (width, height) = NOTE_SIZE;
        Rect {
            x: point.x,
            y: point.y,
            width,
            height,
        }
    }
}

impl CanvasItem {
    /// The change that puts it at `rect`.
    pub fn at(&self, rect: Rect) -> CanvasItemPatch {
        let rect = Some(rect);
        match self {
            Self::Area { id, .. } => CanvasItemPatch::Area {
                id: id.clone(),
                patch: AreaPatch {
                    rect,
                    ..Default::default()
                },
            },
            Self::Note { id, .. } => CanvasItemPatch::Note {
                id: id.clone(),
                patch: NotePatch {
                    rect,
                    ..Default::default()
                },
            },
            Self::Skill { id, .. } => CanvasItemPatch::Skill {
                id: id.clone(),
                patch: SkillPatch {
                    rect,
                    ..Default::default()
                },
            },
        }
    }
}

impl Document {
    /// An area by ID, on whichever canvas holds it.
    pub fn find_area(&self, id: &AreaId) -> Option<(&CanvasId, &CanvasArea)> {
        let mut canvases = self.canvases.iter();
        canvases.find_map(|(canvas, record)| Some((canvas, record.areas.get(id)?)))
    }

    /// A note by ID, on whichever canvas holds it.
    pub fn find_note(&self, id: &NoteId) -> Option<(&CanvasId, &CanvasNote)> {
        let mut canvases = self.canvases.iter();
        canvases.find_map(|(canvas, record)| Some((canvas, record.notes.get(id)?)))
    }

    /// The canvas node a panel is a tab of.
    pub fn canvas_node_of(&self, panel: &PanelId) -> Option<(&CanvasId, &NodeId, &CanvasNode)> {
        self.canvases.iter().find_map(|(id, canvas)| {
            let mut nodes = canvas.nodes.iter();
            let (node, record) = nodes.find(|(_, node)| node.dock.stack_of(panel).is_some())?;
            Some((id, node, record))
        })
    }

    /// The area a panel sits in.
    pub fn area_of_panel(&self, panel: &PanelId) -> Option<&AreaId> {
        let (canvas, _, node) = self.canvas_node_of(panel)?;
        area_of_rect(&self.canvases[canvas].areas, node.rect)
    }

    /// The worktree an area is bound to, while that worktree exists.
    pub fn area_worktree<'a>(&self, area: &'a CanvasArea) -> Option<&'a WorktreeId> {
        area.worktree
            .as_ref()
            .filter(|id| self.worktrees.contains_key(id))
    }

    /// The worktree work in `area` happens in: its own, else that of the
    /// innermost bound area around it.
    pub fn area_checkout(&self, canvas: &CanvasId, area: &AreaId) -> Option<&WorktreeId> {
        let areas = &self.canvases.get(canvas)?.areas;
        area_chain(areas, Some(area)).find_map(|id| self.area_worktree(&areas[id]))
    }

    /// The worktree of the bound area a new node at `rect` lands in.
    pub fn area_worktree_at(&self, canvas: &CanvasId, rect: Rect) -> Option<&WorktreeId> {
        let areas = &self.canvases.get(canvas)?.areas;
        self.area_checkout(canvas, area_of_rect(areas, rect)?)
    }

    /// The panels that work in `worktree` once `area` is bound to it: all it
    /// holds but those of a nested area bound to another.
    pub fn area_worktree_panels(
        &self,
        canvas: &CanvasId,
        area: &AreaId,
        worktree: &WorktreeId,
    ) -> Vec<PanelId> {
        let Some(record) = self.canvases.get(canvas) else {
            return Vec::new();
        };
        let mut nodes = self.area_holdings(canvas, area).nodes;
        nodes.retain(|id| {
            let inner = area_of_rect(&record.areas, record.nodes[id].rect);
            let bound = area_chain(&record.areas, inner).find_map(|at| {
                if at == area {
                    Some(worktree)
                } else {
                    self.area_worktree(&record.areas[at])
                }
            });
            bound == Some(worktree)
        });
        self.panels_of_nodes(canvas, &nodes)
    }

    /// The palette key an item draws in: a bound area's is its worktree's.
    /// Color stands for a worktree only, so all else has `None`.
    pub fn item_color(&self, item: &CanvasItem) -> Option<&str> {
        match item {
            CanvasItem::Area { area, .. } => {
                let worktree = self.area_worktree(area)?;
                Some(&self.worktrees[worktree].color)
            }
            _ => None,
        }
    }

    /// What an area holds, through nested areas. Empty for an unknown area.
    pub fn area_holdings(&self, canvas: &CanvasId, area: &AreaId) -> CanvasThings {
        let Some(canvas) = self
            .canvases
            .get(canvas)
            .filter(|canvas| canvas.areas.contains_key(area))
        else {
            return CanvasThings::default();
        };
        let inside = |rect| is_within_area(&canvas.areas, area_of_rect(&canvas.areas, rect), area);
        CanvasThings {
            nodes: canvas
                .nodes
                .iter()
                .filter(|(_, node)| inside(node.rect))
                .map(|(id, _)| id.clone())
                .collect(),
            items: canvas
                .items()
                .filter(|item| match item {
                    CanvasItem::Area { id, .. } => {
                        id != area && is_within_area(&canvas.areas, Some(id), area)
                    }
                    _ => inside(item.rect()),
                })
                .map(|item| item.id())
                .collect(),
        }
    }

    /// The panels of some nodes, in the order the nodes were made.
    pub fn panels_of_nodes(&self, canvas: &CanvasId, nodes: &BTreeSet<NodeId>) -> Vec<PanelId> {
        let Some(canvas) = self.canvases.get(canvas) else {
            return Vec::new();
        };
        let order = canvas.nodes_by_creation().into_iter();
        order
            .filter(|(id, _)| nodes.contains(*id))
            .flat_map(|(_, node)| node.dock.panels().cloned())
            .collect()
    }

    /// The panels an area holds, through nested areas.
    pub fn area_panels(&self, canvas: &CanvasId, area: &AreaId) -> Vec<PanelId> {
        self.panels_of_nodes(canvas, &self.area_holdings(canvas, area).nodes)
    }

    /// The panels that move when `area` is bound to `worktree`: not a type
    /// without a checkout, nor a file from outside every checkout.
    pub fn area_moved_panels(
        &self,
        canvas: &CanvasId,
        area: &AreaId,
        worktree: &WorktreeId,
    ) -> Vec<PanelId> {
        let moves = |id: &PanelId| {
            let Some(panel) = self.panels.get(id) else {
                return false;
            };
            let outside = panel.worktree.is_none()
                && matches!(
                    panel.editor_file_path(),
                    Some(crate::FilePath::Utf8(path)) if std::path::Path::new(&path).is_absolute()
                );
            panel.kind.definition().holds_worktree() && !outside
        };
        let mut panels = self.area_worktree_panels(canvas, area, worktree);
        panels.retain(moves);
        panels
    }

    /// The terminals whose edits the Review `panel` shows for its area, or
    /// None for all: it is of no area, or its area is bound to the checkout it
    /// reviews. An area that is gone holds none.
    pub fn reviewed_panels(&self, panel: &Panel) -> Option<BTreeSet<PanelId>> {
        let id = crate::review::review_area(panel)?;
        let Some((canvas, area)) = self.find_area(&id) else {
            return Some(BTreeSet::new());
        };
        let bound = self.area_worktree(area);
        if bound.is_some() && bound == panel.worktree.as_ref() {
            return None;
        }
        Some(self.area_panels(canvas, &id).into_iter().collect())
    }

    /// Whom a note can be sent to: the panels of the area it is in, else of
    /// its whole canvas.
    pub fn note_panels(&self, id: &NoteId) -> Vec<PanelId> {
        let Some((canvas, note)) = self.find_note(id) else {
            return Vec::new();
        };
        let record = &self.canvases[canvas];
        match area_of_rect(&record.areas, note.rect) {
            Some(area) => self.area_panels(canvas, area),
            None => self.panels_of_nodes(canvas, &record.nodes.keys().cloned().collect()),
        }
    }

    /// What the areas among `things` hold.
    fn held_by(&self, canvas: &CanvasId, things: &CanvasThings) -> CanvasThings {
        let mut held = CanvasThings::default();
        for item in &things.items {
            if let CanvasItemId::Area { id } = item {
                let CanvasThings { nodes, items } = self.area_holdings(canvas, id);
                held.nodes.extend(nodes);
                held.items.extend(items);
            }
        }
        held
    }

    /// `things` with all that the areas among them hold: what moves when they
    /// do. What is no longer on the canvas is left out.
    pub fn with_holdings(&self, canvas: &CanvasId, things: &CanvasThings) -> CanvasThings {
        let mut all = self.held_by(canvas, things);
        let Some(record) = self.canvases.get(canvas) else {
            return CanvasThings::default();
        };
        all.nodes.extend(things.nodes.iter().cloned());
        all.items.extend(things.items.iter().cloned());
        all.nodes.retain(|id| record.nodes.contains_key(id));
        all.items.retain(|id| record.has_item(id));
        all
    }

    /// `things` without what the areas among them hold: what gets a place of
    /// its own when they are arranged.
    pub fn without_holdings(&self, canvas: &CanvasId, things: &CanvasThings) -> CanvasThings {
        let held = self.held_by(canvas, things);
        CanvasThings {
            nodes: things.nodes.difference(&held.nodes).cloned().collect(),
            items: things.items.difference(&held.items).cloned().collect(),
        }
    }

    /// The changes that move `things` on a canvas `by` a distance, with what
    /// the areas among them hold. Nodes that `stays` names keep their place.
    pub fn move_changes(
        &self,
        canvas: &CanvasId,
        things: &CanvasThings,
        by: Point,
        stays: impl Fn(&NodeId) -> bool,
    ) -> Vec<Operation> {
        if by.x == 0.0 && by.y == 0.0 {
            return Vec::new();
        }
        let CanvasThings { nodes, items } = self.with_holdings(canvas, things);
        let Some(record) = self.canvases.get(canvas) else {
            return Vec::new();
        };
        let items =
            items
                .iter()
                .filter_map(|id| record.item(id))
                .map(|item| Operation::UpdateItem {
                    canvas: canvas.clone(),
                    patch: item.at(item.rect().moved(by)),
                });
        let nodes = nodes
            .iter()
            .filter(|id| !stays(id))
            .map(|id| Operation::SetNodeRect {
                canvas: canvas.clone(),
                node: id.clone(),
                rect: record.nodes[id].rect.moved(by),
            });
        items.chain(nodes).collect()
    }
}
