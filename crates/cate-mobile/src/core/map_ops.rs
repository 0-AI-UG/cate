//! What the person does on a canvas's map: connect, move, edit and remove.
//! The edits are Electron's `client/host/areas` and relation edits.

use super::{
    panel_ops::{Open, discarded, nonce, one},
    spots::{self, Placement},
};
use cate_client::{close_message, describe_losses, goes_along, move_question};
use cate_model::{
    AreaId, AreaPatch, Batch, CanvasId, CanvasItem, CanvasItemId, CanvasItemPatch, CanvasNote,
    CanvasSkillId, CanvasThings, NodeId, NoteId, NotePatch, Operation, PanelId, PanelKind, Point,
    Rect, RelationEnd, RelationId, SkillPatch, WorktreeId, is_workspace_folder,
    relations::RelationContextMode,
};
use cate_protocol::agent_rpc::{
    ChangeTerminalPrompt, PromptAction, TerminalPromptChange, TerminalPrompts,
};
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub(super) const METHODS: [&str; 18] = [
    "skills.list",
    "canvas.addSkill",
    "agents.addSkill",
    "canvas.addNote",
    "canvas.addArea",
    "relations.connect",
    "relations.remove",
    "relations.disconnect",
    "relations.setContextMode",
    "canvas.moveNode",
    "canvas.updateNote",
    "canvas.removeNote",
    "canvas.sendNote",
    "canvas.updateSkill",
    "canvas.removeSkill",
    "canvas.updateArea",
    "canvas.moveArea",
    "canvas.removeArea",
];

/// Tells a field set to `null` from an absent one.
fn present<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

#[derive(Deserialize)]
#[serde(tag = "method", rename_all_fields = "camelCase")]
pub(super) enum MapAction {
    #[serde(rename = "skills.list")]
    ListSkills { panel_id: Option<PanelId> },
    #[serde(rename = "canvas.addSkill")]
    AddSkill {
        canvas_id: CanvasId,
        name: String,
        center: Point,
    },
    #[serde(rename = "agents.addSkill")]
    GiveSkill { panel_id: PanelId, name: String },
    #[serde(rename = "canvas.addNote")]
    AddNote { placement: Placement, text: String },
    #[serde(rename = "canvas.addArea")]
    AddArea { placement: Placement },
    #[serde(rename = "relations.connect")]
    Connect { a: RelationEnd, b: RelationEnd },
    #[serde(rename = "relations.remove")]
    Disconnect { relation_id: RelationId },
    #[serde(rename = "relations.disconnect")]
    DisconnectSource {
        panel_id: PanelId,
        source: RelationEnd,
    },
    #[serde(rename = "relations.setContextMode")]
    SetContextMode {
        panel_id: PanelId,
        mode: RelationContextMode,
    },
    #[serde(rename = "canvas.moveNode")]
    MoveNode {
        canvas_id: CanvasId,
        node_id: NodeId,
        origin: Point,
    },
    #[serde(rename = "canvas.updateNote")]
    UpdateNote {
        canvas_id: CanvasId,
        note_id: NoteId,
        text: Option<String>,
        origin: Option<Point>,
    },
    #[serde(rename = "canvas.removeNote")]
    RemoveNote {
        canvas_id: CanvasId,
        note_id: NoteId,
    },
    #[serde(rename = "canvas.sendNote")]
    SendNote {
        canvas_id: CanvasId,
        note_id: NoteId,
        panel_id: PanelId,
    },
    #[serde(rename = "canvas.updateSkill")]
    UpdateSkill {
        canvas_id: CanvasId,
        skill_id: CanvasSkillId,
        origin: Option<Point>,
    },
    #[serde(rename = "canvas.removeSkill")]
    RemoveSkill {
        canvas_id: CanvasId,
        skill_id: CanvasSkillId,
    },
    #[serde(rename = "canvas.updateArea")]
    UpdateArea {
        canvas_id: CanvasId,
        area_id: AreaId,
        title: Option<String>,
        /// A checkout as the app names it; `null` unbinds.
        #[serde(default, deserialize_with = "present")]
        worktree_id: Option<Option<String>>,
        rect: Option<Rect>,
    },
    #[serde(rename = "canvas.moveArea")]
    MoveArea {
        canvas_id: CanvasId,
        area_id: AreaId,
        origin: Point,
    },
    #[serde(rename = "canvas.removeArea")]
    RemoveArea {
        canvas_id: CanvasId,
        area_id: AreaId,
        contents: bool,
    },
}

/// The workspace a call of `METHODS` is about, and what it asks there.
pub(super) fn parse(method: &str, params: &str) -> Result<(String, MapAction), String> {
    let failed = |error: serde_json::Error| format!("{method}: {error}");
    let mut params: serde_json::Map<String, Value> =
        serde_json::from_str(params).map_err(failed)?;
    let Some(Value::String(workspace)) = params.remove("workspaceId") else {
        return Err(format!("{method}: missing field `workspaceId`"));
    };
    params.insert("method".into(), method.into());
    let action = serde_json::from_value(params.into()).map_err(failed)?;
    Ok((workspace, action))
}

impl Open {
    pub(super) async fn map(&self, action: MapAction) -> Result<Value, String> {
        Ok(json!(match action {
            MapAction::ListSkills { panel_id } => {
                return Ok(json!(self.list_skills(panel_id.as_ref()).await));
            }
            MapAction::AddSkill {
                canvas_id,
                name,
                center,
            } => self.add_skill(canvas_id, &name, center).await,
            MapAction::GiveSkill { panel_id, name } => self.give_skill(&panel_id, &name).await,
            MapAction::AddNote { placement, text } => {
                return Ok(json!(self.add_note(placement, text).await));
            }
            MapAction::AddArea { placement } => {
                return Ok(json!(self.add_area(placement).await));
            }
            MapAction::Connect { a, b } => self.connect(&a, &b).await,
            MapAction::Disconnect { relation_id } => self.unrelate(relation_id).await,
            MapAction::DisconnectSource { panel_id, source } => {
                let to = RelationEnd::Panel { id: panel_id };
                let found = self.document.relation_between(&source, &to);
                match found {
                    Some((id, _)) => self.unrelate(id.clone()).await,
                    None => false,
                }
            }
            MapAction::SetContextMode { panel_id, mode } => {
                self.change(Operation::SetRelationContextMode { id: panel_id, mode })
                    .await
            }
            MapAction::MoveNode {
                canvas_id,
                node_id,
                origin,
            } => self.move_node(canvas_id, node_id, origin).await,
            MapAction::UpdateNote {
                canvas_id,
                note_id,
                text,
                origin,
            } => self.update_note(canvas_id, note_id, text, origin).await,
            MapAction::RemoveNote { canvas_id, note_id } => {
                self.remove_item(canvas_id, CanvasItemId::Note { id: note_id })
                    .await
            }
            MapAction::SendNote {
                canvas_id,
                note_id,
                panel_id,
            } => self.send_note(&canvas_id, &note_id, &panel_id).await,
            MapAction::UpdateSkill {
                canvas_id,
                skill_id,
                origin,
            } => self.update_skill(canvas_id, skill_id, origin).await,
            MapAction::RemoveSkill {
                canvas_id,
                skill_id,
            } => {
                self.remove_item(canvas_id, CanvasItemId::Skill { id: skill_id })
                    .await
            }
            MapAction::UpdateArea {
                canvas_id,
                area_id,
                title,
                worktree_id,
                rect,
            } => {
                self.update_area(canvas_id, area_id, title, worktree_id, rect)
                    .await
            }
            MapAction::MoveArea {
                canvas_id,
                area_id,
                origin,
            } => self.move_area(canvas_id, area_id, origin).await,
            MapAction::RemoveArea {
                canvas_id,
                area_id,
                contents,
            } => self.remove_area(canvas_id, area_id, contents).await,
        }))
    }

    pub(super) fn new_area(&self, canvas: &CanvasId, rect: Rect) -> Option<Operation> {
        let area = self.document.canvases.get(canvas)?.new_area(rect);
        let id = AreaId::new(format!("area-{:032x}", nonce()?)).ok()?;
        Some(Operation::AddItem {
            canvas: canvas.clone(),
            item: CanvasItem::Area { id, area },
        })
    }

    /// A note at a picked spot, written by this device's person.
    async fn add_note(&self, placement: Placement, text: String) -> Option<String> {
        let canvas = spots::canvas_of(&self.document, &placement.canvas_panel_id)?;
        let spot = Rect::from(placement.spot.as_ref()?.rect);
        let note = CanvasNote {
            rect: CanvasNote::new_rect(Point {
                x: spot.x,
                y: spot.y,
            }),
            text,
            author: Some(self.device.clone()),
        };
        let id = NoteId::new(format!("note-{:032x}", nonce()?)).ok()?;
        let made = id.as_str().to_owned();
        let add = Operation::AddItem {
            canvas: canvas.clone(),
            item: CanvasItem::Note { id, note },
        };
        self.add(&placement, add).await.then_some(made)
    }

    async fn add_area(&self, placement: Placement) -> Option<String> {
        let canvas = spots::canvas_of(&self.document, &placement.canvas_panel_id)?;
        let spot = Rect::from(placement.spot.as_ref()?.rect);
        let add = self.new_area(canvas, spot)?;
        let Operation::AddItem { item, .. } = &add else {
            return None;
        };
        let CanvasItem::Area { id, .. } = item else {
            return None;
        };
        let made = id.as_str().to_owned();
        self.add(&placement, add).await.then_some(made)
    }

    async fn add(&self, placement: &Placement, add: Operation) -> bool {
        let (mut operations, after) = self.room(Some(placement));
        operations.push(add);
        operations.extend(after);
        self.submit(operations).await
    }

    async fn change(&self, operation: Operation) -> bool {
        self.workspace.submit(one(operation, BTreeMap::new())).await
    }

    async fn connect(&self, a: &RelationEnd, b: &RelationEnd) -> bool {
        let made = self.document.directed_relation(a, b, None);
        // Ends connected already are what was asked for.
        let Some(relation) = made else {
            let either = |from, to| self.document.relation_between(from, to).is_some();
            return either(a, b) || either(b, a);
        };
        if self
            .document
            .relation_between(&relation.from, &relation.to)
            .is_some()
        {
            return true;
        }
        let Some(nonce) = nonce() else {
            return false;
        };
        let Ok(id) = RelationId::new(format!("relation-{nonce:032x}")) else {
            return false;
        };
        self.change(Operation::AddRelation { id, relation }).await
    }

    async fn unrelate(&self, id: RelationId) -> bool {
        self.document.relations.contains_key(&id)
            && self.change(Operation::RemoveRelation { id }).await
    }

    async fn move_node(&self, canvas: CanvasId, node: NodeId, origin: Point) -> bool {
        let canvases = &self.document.canvases;
        let Some(record) = canvases.get(&canvas).and_then(|on| on.nodes.get(&node)) else {
            return false;
        };
        let rect = Rect {
            x: origin.x,
            y: origin.y,
            ..record.rect
        };
        self.change(Operation::SetNodeRect { canvas, node, rect })
            .await
    }

    async fn update_note(
        &self,
        canvas: CanvasId,
        id: NoteId,
        text: Option<String>,
        origin: Option<Point>,
    ) -> bool {
        let canvases = &self.document.canvases;
        let Some(note) = canvases.get(&canvas).and_then(|on| on.notes.get(&id)) else {
            return false;
        };
        let rect = origin.map(|Point { x, y }| Rect { x, y, ..note.rect });
        let patch = NotePatch { rect, text };
        let patch = CanvasItemPatch::Note { id, patch };
        self.change(Operation::UpdateItem { canvas, patch }).await
    }

    async fn update_skill(
        &self,
        canvas: CanvasId,
        id: CanvasSkillId,
        origin: Option<Point>,
    ) -> bool {
        let canvases = &self.document.canvases;
        let Some(skill) = canvases.get(&canvas).and_then(|on| on.skills.get(&id)) else {
            return false;
        };
        let rect = origin.map(|Point { x, y }| Rect { x, y, ..skill.rect });
        let patch = SkillPatch { rect, names: None };
        let patch = CanvasItemPatch::Skill { id, patch };
        self.change(Operation::UpdateItem { canvas, patch }).await
    }

    async fn remove_item(&self, canvas: CanvasId, item: CanvasItemId) -> bool {
        let there = |on: &cate_model::Canvas| on.has_item(&item);
        self.document.canvases.get(&canvas).is_some_and(there)
            && self.change(Operation::RemoveItem { canvas, item }).await
    }

    /// Sends a note's text to an agent as its prompt, queued while it is busy.
    async fn send_note(&self, canvas: &CanvasId, note: &NoteId, panel: &PanelId) -> bool {
        let canvases = &self.document.canvases;
        let note = canvases.get(canvas).and_then(|on| on.notes.get(note));
        let text = note.map_or("", |note| note.text.trim());
        let Some(agent) = self.agents.get(panel).filter(|_| !text.is_empty()) else {
            return false;
        };
        // Once more when the queue changed in between.
        for _ in 0..2 {
            let Ok(queue) = self.workspace.call::<TerminalPrompts>(agent).await else {
                return false;
            };
            let change = TerminalPromptChange {
                terminal: agent.clone(),
                expected_revision: queue.revision,
                action: PromptAction::Enqueue {
                    text: text.into(),
                    now: false,
                },
            };
            if self
                .workspace
                .call::<ChangeTerminalPrompt>(&change)
                .await
                .is_ok()
            {
                return true;
            }
        }
        false
    }

    async fn update_area(
        &self,
        canvas: CanvasId,
        area: AreaId,
        title: Option<String>,
        picked: Option<Option<String>>,
        rect: Option<Rect>,
    ) -> bool {
        let root = Some(self.root.as_str());
        // The primary checkout may have no record: nothing to bind to.
        let worktree = picked.map(|picked| {
            picked.and_then(|picked| {
                let id = WorktreeId::new(&*picked).ok();
                id.filter(|id| {
                    picked != self.root
                        || self
                            .document
                            .worktrees
                            .get(id)
                            .is_some_and(|worktree| is_workspace_folder(&worktree.path, root))
                })
            })
        });
        let patch = AreaPatch {
            rect,
            title,
            worktree: worktree.clone(),
        };
        let patch = CanvasItemPatch::Area {
            id: area.clone(),
            patch,
        };
        let operation = Operation::UpdateItem {
            canvas: canvas.clone(),
            patch,
        };
        if !self.change(operation).await {
            return false;
        }
        if let Some(Some(target)) = worktree {
            self.move_area_panels(&canvas, &area, target).await;
        }
        true
    }

    /// Binding an area to a checkout takes its panels there, asking once about
    /// those that would lose work.
    async fn move_area_panels(&self, canvas: &CanvasId, area: &AreaId, target: WorktreeId) {
        let panels = self.document.area_moved_panels(canvas, area, &target);
        let records = &self.document.panels;
        let panels: Vec<_> = panels
            .into_iter()
            .filter(|id| {
                records
                    .get(id)
                    .is_some_and(|panel| panel.worktree.as_ref() != Some(&target))
            })
            .collect();
        if panels.is_empty() {
            return;
        }
        let Ok(mut blockers) = self.losses(panels.clone()).await else {
            return;
        };
        // A draft travels with its Editor.
        blockers.retain(|blocker| {
            let file = records.get(&blocker.panel);
            let file = file.and_then(cate_model::Panel::editor_file_path);
            !matches!(file, Some(cate_model::FilePath::Utf8(path)) if path.starts_with(".cate/tmp/"))
        });
        let (quiet, asked): (Vec<_>, Vec<_>) = blockers.iter().cloned().partition(goes_along);
        let mut agreed = discarded(quiet);
        if let Some(first) = asked.first() {
            let title = records.get(&first.panel).map_or("", |panel| &panel.title);
            let (message, detail) = move_question(&asked, title);
            let question = json!({
                "title": message,
                "message": detail,
                "confirmLabel": "Switch",
            });
            if self.confirm(question).await {
                agreed.extend(discarded(asked));
            }
        }
        let blocked: BTreeSet<_> = blockers.into_iter().map(|blocker| blocker.panel).collect();
        let mut batch = Batch {
            operations: Vec::new(),
            discard: BTreeMap::new(),
        };
        for id in panels {
            let work = agreed.remove(&id);
            if blocked.contains(&id) && work.is_none() {
                continue;
            }
            let Some(record) = records.get(&id) else {
                continue;
            };
            let worktree = Some(target.clone());
            if record.kind == PanelKind::Editor {
                let _ = self.move_editor(id, worktree, work.is_some()).await;
            } else if let Some(work) = work {
                let mut panel = record.clone();
                panel.worktree = worktree;
                batch.discard.insert(id.clone(), work);
                batch.operations.push(Operation::ReplacePanel { id, panel });
            } else {
                batch
                    .operations
                    .push(Operation::SetPanelWorktree { id, worktree });
            }
        }
        if !batch.operations.is_empty() {
            self.workspace.submit(batch).await;
        }
    }

    async fn move_area(&self, canvas: CanvasId, area: AreaId, origin: Point) -> bool {
        let canvases = &self.document.canvases;
        let Some(record) = canvases.get(&canvas).and_then(|on| on.areas.get(&area)) else {
            return false;
        };
        let by = Point {
            x: origin.x - record.rect.x,
            y: origin.y - record.rect.y,
        };
        let things = CanvasThings {
            nodes: BTreeSet::new(),
            items: [CanvasItemId::Area { id: area }].into(),
        };
        let operations = self.document.move_changes(&canvas, &things, by, |_| false);
        !operations.is_empty()
            && self
                .workspace
                .submit(Batch {
                    operations,
                    discard: BTreeMap::new(),
                })
                .await
    }

    /// Removes an area: alone, or with every panel and item in it, as one
    /// change. A panel that would lose work asks; a no keeps everything.
    async fn remove_area(&self, canvas: CanvasId, area: AreaId, contents: bool) -> bool {
        let item = CanvasItemId::Area { id: area.clone() };
        if !contents {
            return self.remove_item(canvas, item).await;
        }
        let exists = self.document.canvases.get(&canvas);
        if !exists.is_some_and(|on| on.has_item(&item)) {
            return false;
        }
        let held = self.document.area_holdings(&canvas, &area);
        let panels = self.document.panels_of_nodes(&canvas, &held.nodes);
        let closing = self.document.closing_set(&panels);
        let message = close_message(None, closing.len());
        let Ok(blockers) = self.losses(closing.into_iter().collect()).await else {
            return false;
        };
        if !blockers.is_empty() {
            let detail = format!("Open work: {}.", describe_losses(&blockers));
            let question = json!({
                "title": message,
                "message": format!("{detail} Closing will lose it."),
                "confirmLabel": "Close",
            });
            if !self.confirm(question).await {
                return false;
            }
        }
        let mut operations: Vec<_> = panels
            .into_iter()
            .map(|id| Operation::RemovePanel { id })
            .collect();
        operations.extend(
            held.items
                .into_iter()
                .chain([item])
                .map(|item| Operation::RemoveItem {
                    canvas: canvas.clone(),
                    item,
                }),
        );
        let batch = Batch {
            operations,
            discard: discarded(blockers),
        };
        self.workspace.submit(batch).await
    }
}
