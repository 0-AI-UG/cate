//! What the person does with a workspace's panels: create, close, move to
//! another checkout and pick what a surface becomes. Questions and words are
//! Electron's `client/host` as the phone shows them.

use super::{ask::Workspace, bridge::Bridge, map_ops::MapAction};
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
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;

/// `MobilePlacement`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Placement {
    canvas_panel_id: String,
    point: Option<At>,
    spot: Option<AppRect>,
}

#[derive(Deserialize, Clone, Copy)]
struct At {
    x: f64,
    y: f64,
}

#[derive(Deserialize, Clone, Copy)]
struct AppRect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

pub(super) enum PanelAction {
    Create {
        kind: PanelKind,
        placement: Option<Placement>,
    },
    Remove {
        panel: String,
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
    /// The agent in each panel that runs one.
    pub(super) agents: BTreeMap<PanelId, TerminalResource>,
}

pub(super) async fn run(open: Open, action: PanelAction) -> Result<Value, String> {
    match action {
        PanelAction::Create { kind, placement } => Ok(json!(open.create(kind, placement).await)),
        PanelAction::Remove { panel } => Ok(json!(open.remove(&panel).await)),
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
        return document.window_target(near.as_ref());
    };
    let size = definition.default_size;
    let space = document.canvas_space(canvas_id);
    let rect = match (placement.spot, placement.point) {
        (Some(spot), _) => Rect {
            x: spot.x,
            y: spot.y,
            width: spot.width,
            height: spot.height,
        },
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
        let definition = kind.definition();
        let ids = NewPanelIds::new(definition, nonce()?);
        let document = &*self.document;
        let target = target(document, kind, placement.as_ref(), &ids);
        // The checkout of the bound area it lands in, else of the panel it
        // came from.
        let area = match &target {
            PlacementTarget::CanvasNode { canvas, rect, .. } => {
                document.ready_area_worktree(canvas, *rect)
            }
            _ => None,
        };
        let near = placement
            .and_then(|placement| PanelId::new(placement.canvas_panel_id).ok())
            .and_then(|near| document.panels.get(&near)?.worktree.clone());
        let panel = document.new_panel(definition, area.or(near), ids.canvas);
        let id = ids.panel.as_str().to_owned();
        let create = Operation::CreatePanel {
            id: ids.panel,
            panel,
            target,
        };
        let taken = self.workspace.submit(one(create, BTreeMap::new())).await;
        taken.then_some(id)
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
    async fn remove(&self, panel: &str) -> bool {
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
        let Ok(blockers) = self.losses(closing.into_iter().collect()).await else {
            return false;
        };
        // One panel was asked for by name; only lost work asks.
        let sure = !canvas && count < 2;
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
