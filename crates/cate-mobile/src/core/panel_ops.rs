//! What the person does with a workspace's panels: create, close, move to
//! another checkout and pick what a surface becomes. Questions and words are
//! Electron's `client/host` as the phone shows them.

use super::{
    ask::{CLOSED, Workspace},
    bridge::Bridge,
    buffers::{Done, Msg},
    links::NewPanel,
    map_ops::MapAction,
    spots::{self, Placement},
};
use cate_client::{
    close_message, describe_losses, goes_along, switch_question, unsaved_switch_question,
};
use cate_model::{
    Batch, Discard, Document, NewPanelIds, Operation, PanelId, PanelKind, PlacementTarget, Point,
    Rect, WorktreeId, canvas, is_workspace_folder,
};
use cate_protocol::{
    CloseBlocker, ClosingWork,
    document_rpc::{ClosePreparation, DocumentRpcResult, PrepareClose},
    external_api::TerminalResource,
    repository_rpc::{MoveEditor, MoveEditorOutcome, MoveEditorRequest},
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;
use tokio::sync::{mpsc, oneshot};

pub(super) enum PanelAction {
    Create {
        kind: PanelKind,
        placement: Option<Placement>,
    },
    Remove {
        panel: String,
        /// The panel's open file, which can be saved before it closes.
        saver: Option<mpsc::UnboundedSender<Msg>>,
    },
    SetWorktree {
        panel: String,
        worktree: String,
    },
    PickSurface {
        panel: String,
        kind: PanelKind,
    },
    Map(MapAction),
}

/// The open workspace an action works on.
pub(super) struct Open {
    pub(super) workspace: Workspace,
    pub(super) document: Arc<Document>,
    pub(super) root: String,
    pub(super) bridge: Bridge,
    /// This device's name, which writes its notes.
    pub(super) device: String,
    /// The agent in each panel that runs one.
    pub(super) agents: BTreeMap<PanelId, TerminalResource>,
}

async fn asked(
    file: &mpsc::UnboundedSender<Msg>,
    message: impl FnOnce(Done) -> Msg,
) -> Result<(), String> {
    let (done, result) = oneshot::channel();
    file.send(message(done)).map_err(|_| CLOSED)?;
    result.await.map_err(|_| CLOSED)?
}

pub(super) async fn run(open: Open, action: PanelAction) -> Result<Value, String> {
    match action {
        PanelAction::Create { kind, placement } => Ok(json!(open.create(kind, placement).await)),
        PanelAction::Remove { panel, saver } => Ok(json!(open.remove(&panel, saver).await)),
        PanelAction::SetWorktree { panel, worktree } => {
            Ok(match open.set_worktree(&panel, &worktree).await {
                Ok(()) => json!({ "ok": true }),
                Err(message) => json!({ "ok": false, "message": message }),
            })
        }
        PanelAction::PickSurface { panel, kind } => Ok(json!(open.pick(&panel, kind).await)),
        PanelAction::Map(action) => open.map(action).await,
    }
}

pub(super) fn nonce() -> Option<u128> {
    let mut bytes = [0; 16];
    cate_foundation::fill_random(&mut bytes).ok()?;
    Some(u128::from_le_bytes(bytes))
}

pub(super) fn one(operation: Operation, discard: BTreeMap<PanelId, Discard>) -> Batch {
    Batch {
        operations: vec![operation],
        discard,
    }
}

pub(super) fn discarded(blockers: Vec<CloseBlocker>) -> BTreeMap<PanelId, Discard> {
    blockers
        .into_iter()
        .map(|blocker| (blocker.panel, Discard::Work(blocker.stamp)))
        .collect()
}

/// Where the app puts a new panel: in the main window when it names no
/// canvas, else on it, at a planned spot, centred near a point or where there
/// is room.
fn target(
    document: &Document,
    kind: PanelKind,
    placement: Option<&Placement>,
    from: Option<&PanelId>,
    ids: &NewPanelIds,
) -> PlacementTarget {
    let definition = kind.definition();
    let near = placement.and_then(|placement| PanelId::new(&*placement.canvas_panel_id).ok());
    let shown = near.as_ref().and_then(|near| {
        let canvas = document.panels.get(near)?.canvas.as_ref()?;
        document.canvases.contains_key(canvas).then_some(canvas)
    });
    let (Some(placement), Some(canvas_id), true) =
        (placement, shown, definition.can_live_on_canvas)
    else {
        return document.window_target(near.as_ref().or(from));
    };
    let size = definition.default_size;
    let space = document.canvas_space(canvas_id);
    let rect = match (&placement.spot, placement.point) {
        (Some(spot), _) => spot.rect.into(),
        (None, Some(point)) => {
            let origin = Point {
                x: point.x - size.width / 2.0,
                y: point.y - size.height / 2.0,
            };
            let origin = canvas::nudge_to_free(&space, size, origin);
            Rect {
                x: origin.x,
                y: origin.y,
                width: size.width,
                height: size.height,
            }
        }
        (None, None) => canvas::new_node_spot(&space, size, None, None).rect,
    };
    PlacementTarget::CanvasNode {
        canvas: canvas_id.clone(),
        node: ids.node.clone(),
        stack: ids.stack.clone(),
        rect,
    }
}

impl Open {
    async fn create(&self, kind: PanelKind, placement: Option<Placement>) -> Option<String> {
        let new = NewPanel {
            kind,
            fields: Default::default(),
            title: None,
            worktree: None,
            from: None,
            at: None,
        };
        self.create_linked(new, placement).await
    }

    /// Makes `new` at `placement`, else after the panel it comes from.
    pub(super) async fn create_linked(
        &self,
        new: NewPanel,
        placement: Option<Placement>,
    ) -> Option<String> {
        let (operations, id) = self.planned(new, placement)?;
        self.submit(operations).await.then_some(id)
    }

    /// The terminal panel an agent starts in, titled after its prompt.
    pub(super) fn agent_terminal(
        &self,
        prompt: &str,
        placement: Option<Placement>,
    ) -> Option<(Vec<Operation>, String)> {
        let title: String = prompt
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(54)
            .collect();
        let new = NewPanel {
            kind: PanelKind::Terminal,
            fields: Default::default(),
            title: Some(title).filter(|title| !title.is_empty()),
            worktree: None,
            from: None,
            at: None,
        };
        self.planned(new, placement)
    }

    /// What makes `new` at `placement`, and its ID.
    fn planned(
        &self,
        new: NewPanel,
        placement: Option<Placement>,
    ) -> Option<(Vec<Operation>, String)> {
        let kind = new.kind;
        let definition = kind.definition();
        let ids = NewPanelIds::new(definition, nonce()?);
        let document = &*self.document;
        let target = target(document, kind, placement.as_ref(), new.from.as_ref(), &ids);
        // The checkout of the bound area it lands in, else of the panel it
        // came from.
        let area = match &target {
            PlacementTarget::CanvasNode { canvas, rect, .. } => {
                document.ready_area_worktree(canvas, *rect)
            }
            _ => None,
        };
        let (mut operations, after) = self.room(placement.as_ref());
        let near = placement
            .and_then(|placement| PanelId::new(placement.canvas_panel_id).ok())
            .or(new.from)
            .and_then(|near| document.panels.get(&near)?.worktree.clone());
        let worktree = new.worktree.or_else(|| area.or(near));
        let mut panel = document.new_panel(definition, worktree, ids.canvas);
        panel.fields.extend(new.fields);
        if let Some(title) = new.title {
            panel.title = title;
        }
        let id = ids.panel.as_str().to_owned();
        let create = Operation::CreatePanel {
            id: ids.panel,
            panel,
            target,
        };
        operations.push(create);
        operations.extend(after);
        Some((operations, id))
    }

    pub(super) async fn submit(&self, operations: Vec<Operation>) -> bool {
        let batch = Batch {
            operations,
            discard: BTreeMap::new(),
        };
        self.workspace.submit(batch).await
    }

    /// What goes with a picked spot: the room its areas make before the new
    /// thing, and the area the person took around it after.
    pub(super) fn room(
        &self,
        placement: Option<&Placement>,
    ) -> (Vec<Operation>, Option<Operation>) {
        let shown = placement.and_then(|placement| {
            let canvas = spots::canvas_of(&self.document, &placement.canvas_panel_id)?;
            Some((placement, canvas, placement.spot.as_ref()?))
        });
        let Some((placement, canvas, spot)) = shown else {
            return (Vec::new(), None);
        };
        let grows = spot
            .grows
            .as_ref()
            .map_or_else(Vec::new, |grows| grows.regions());
        let room = self.document.growth_changes(canvas, &grows);
        let area = spot.area.filter(|_| placement.take_area);
        let area = area.and_then(|rect| self.new_area(canvas, rect.into()));
        (room, area)
    }

    pub(super) async fn losses(&self, panels: Vec<PanelId>) -> Result<Vec<CloseBlocker>, String> {
        let preparation = ClosePreparation { panels };
        match self.workspace.call::<PrepareClose>(&preparation).await? {
            DocumentRpcResult::Value(blockers) => Ok(blockers),
            DocumentRpcResult::Rejected(refused) => Err(format!("{refused:?}")),
            DocumentRpcResult::Bulk(_) => Err("Too much to close at once.".into()),
        }
    }

    pub(super) async fn confirm(&self, question: Value) -> bool {
        self.bridge
            .ask("app.confirm", question)
            .await
            .unwrap_or(false)
    }

    fn title(&self, panel: &PanelId) -> String {
        self.document
            .panels
            .get(panel)
            .map(|panel| panel.title.clone())
            .unwrap_or_default()
    }

    /// Closes the panel, a canvas with what is on it, asking once; true once
    /// the change went.
    async fn remove(&self, panel: &str, saver: Option<mpsc::UnboundedSender<Msg>>) -> bool {
        let Ok(id) = PanelId::new(panel) else {
            return false;
        };
        let Some(record) = self.document.panels.get(&id) else {
            return false;
        };
        let canvas = record.canvas.is_some();
        let closing = self.document.closing_set(std::slice::from_ref(&id));
        let count = closing.len() - usize::from(canvas);
        let message = close_message(canvas.then_some("this canvas"), count);
        // What was typed here counts before the computer is asked.
        if let Some(saver) = &saver
            && let Err(message) = asked(saver, Msg::Flush).await
        {
            self.could_not_save(message).await;
            return false;
        }
        let Ok(blockers) = self.losses(closing.iter().cloned().collect()).await else {
            return false;
        };
        // One panel was asked for by name; only lost work asks.
        let sure = !canvas && count < 2;
        if sure
            && let Some(saver) = &saver
            && let [blocker] = blockers.as_slice()
            && blocker.work == ClosingWork::UnsavedFile
        {
            let mut question = self.own_question(blocker);
            question["saveLabel"] = "Save and Close".into();
            let answer: Value = self
                .bridge
                .ask("app.confirm", question)
                .await
                .unwrap_or_default();
            if answer == "save" {
                if let Err(message) = asked(saver, Msg::Save).await {
                    self.could_not_save(message).await;
                    return false;
                }
                // What still stands in the way was typed meanwhile.
                let open = self.losses(closing.into_iter().collect()).await;
                return open.is_ok_and(|open| open.is_empty())
                    && self
                        .workspace
                        .submit(one(Operation::RemovePanel { id }, BTreeMap::new()))
                        .await;
            }
            return answer == true
                && self
                    .workspace
                    .submit(one(Operation::RemovePanel { id }, discarded(blockers)))
                    .await;
        }
        let agreed = match blockers.as_slice() {
            [] => sure || self.confirm(json!({ "message": message })).await,
            [blocker] if sure => self.confirm(self.own_question(blocker)).await,
            _ => {
                let detail = format!("Open work: {}.", describe_losses(&blockers));
                let question = json!({
                    "title": message,
                    "message": format!("{detail} Closing will lose it."),
                    "confirmLabel": "Close",
                });
                self.confirm(question).await
            }
        };
        let remove = Operation::RemovePanel { id };
        agreed
            && self
                .workspace
                .submit(one(remove, discarded(blockers)))
                .await
    }

    async fn could_not_save(&self, message: String) {
        self.confirm(json!({
            "title": "Could not save",
            "message": message,
            "confirmLabel": "OK",
        }))
        .await;
    }

    /// The question about the one panel that closes and would lose its work.
    fn own_question(&self, blocker: &CloseBlocker) -> Value {
        let title = self.title(&blocker.panel);
        match &blocker.work {
            ClosingWork::UnsavedFile => {
                let file = if title.is_empty() {
                    "This file"
                } else {
                    &title
                };
                json!({
                    "title": "Close without saving?",
                    "message": format!("{file} has unsaved edits. Closing it will lose them."),
                    "confirmLabel": "Close Without Saving",
                })
            }
            ClosingWork::Program { name, .. } => {
                let program = name.as_deref().unwrap_or("A program");
                json!({
                    "title": "Close terminal?",
                    "message": format!(
                        "{program} is running in {title}. Closing this terminal will stop it."
                    ),
                    "confirmLabel": "Close",
                })
            }
        }
    }

    /// Moves a panel to the checkout `picked`, asking when that would stop
    /// what runs in it.
    pub(super) async fn set_worktree(&self, panel: &str, picked: &str) -> Result<(), String> {
        let id = PanelId::new(panel).map_err(|error| error.to_string())?;
        let Some(record) = self.document.panels.get(&id) else {
            return Ok(());
        };
        let root = Some(self.root.as_str());
        // The primary checkout binds no worktree.
        let primary = picked == self.root
            || self.document.worktrees.iter().any(|(known, worktree)| {
                known.as_str() == picked && is_workspace_folder(&worktree.path, root)
            });
        let worktree = if primary {
            None
        } else {
            Some(WorktreeId::new(picked).map_err(|error| error.to_string())?)
        };
        if record.worktree == worktree {
            return Ok(());
        }
        let rebind = Operation::SetPanelWorktree {
            id: id.clone(),
            worktree: worktree.clone(),
        };
        if !record.kind.definition().switches_worktree {
            self.workspace.submit(one(rebind, BTreeMap::new())).await;
            return Ok(());
        }
        if record.kind == PanelKind::Editor {
            return self.move_editor(id, worktree, false).await;
        }
        let blockers = self.losses(vec![id.clone()]).await?;
        let quiet = blockers.iter().all(goes_along);
        if blockers.is_empty() {
            self.workspace.submit(one(rebind, BTreeMap::new())).await;
            return Ok(());
        }
        if !quiet
            && let Some(ClosingWork::Program { name, agent }) =
                blockers.first().map(|blocker| &blocker.work)
        {
            let question = switch_question(name.as_deref(), agent.as_ref(), &record.title);
            if !self.confirm(json!({ "message": question })).await {
                return Ok(());
            }
        }
        // Only a replaced panel may lose work: its session starts again.
        let mut moved = record.clone();
        moved.worktree = worktree;
        let replace = Operation::ReplacePanel { id, panel: moved };
        self.workspace
            .submit(one(replace, discarded(blockers)))
            .await;
        Ok(())
    }

    /// The runtime moves an Editor, with its text.
    pub(super) async fn move_editor(
        &self,
        panel: PanelId,
        worktree: Option<WorktreeId>,
        discard: bool,
    ) -> Result<(), String> {
        let title = self.title(&panel);
        let mut request = MoveEditorRequest {
            panel,
            worktree,
            discard,
        };
        let outcome = self.workspace.call::<MoveEditor>(&request).await?;
        if outcome == MoveEditorOutcome::Unsaved {
            let question = json!({ "message": unsaved_switch_question(&title) });
            if self.confirm(question).await {
                request.discard = true;
                self.workspace.call::<MoveEditor>(&request).await?;
            }
        }
        Ok(())
    }

    /// The surface becomes the type the person picks, in place.
    async fn pick(&self, panel: &str, kind: PanelKind) -> bool {
        let (Ok(id), Some(nonce)) = (PanelId::new(panel), nonce()) else {
            return false;
        };
        let definition = kind.definition();
        let Some(surface) = self.document.panels.get(&id) else {
            return false;
        };
        let on_canvas = self.document.canvas_node_of(&id).is_some();
        if definition.creation_order.is_none() || (on_canvas && !definition.can_live_on_canvas) {
            return false;
        }
        let ids = NewPanelIds::new(definition, nonce);
        let record = self
            .document
            .new_panel(definition, surface.worktree.clone(), ids.canvas);
        let replace = Operation::ReplacePanel { id, panel: record };
        self.workspace.submit(one(replace, BTreeMap::new())).await
    }
}
