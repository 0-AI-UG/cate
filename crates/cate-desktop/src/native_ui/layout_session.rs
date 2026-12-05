use cate_client::{
    DocumentConnectionIssue, DocumentConnectionState, DocumentProjection, EditState,
    LayoutHistoryDirection, LayoutHistoryState, LocalEditId, ProjectionError, TrustState,
};
use cate_desktop::LocalReconnectSession;
use cate_model::{
    Batch, BrowserTabOperation, CanvasId, CanvasRectChange, Document, EpochId, NodeId, Operation,
    PanelKind, PanelSize, Placement, PlacementTarget, Rect, Relation, RelationId, ResizeAnchors,
    Side, node_minimum,
};
use cate_protocol::DocumentWarning;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct LayoutControls {
    pub epoch: EpochId,
    pub history: Option<LayoutHistoryState>,
    /// An edit or history step is still confirming, so its inverse is not on
    /// the stack yet. A history request then waits in the worker for it.
    pub settling: bool,
}

impl LayoutControls {
    pub fn allows(&self, direction: LayoutHistoryDirection) -> bool {
        self.settling
            || self.history.is_some_and(|history| match direction {
                LayoutHistoryDirection::Undo => history.can_undo,
                LayoutHistoryDirection::Redo => history.can_redo,
            })
    }
}

/// The confirming history step and at most one step requested while edits
/// were still settling, as legacy applies Command-Z right after an edit.
#[derive(Default)]
pub(super) struct LayoutWrites {
    sent: Option<(EpochId, LocalEditId)>,
    queued: Option<(EpochId, LayoutHistoryDirection)>,
}

pub(super) fn editable_epoch(client: &LocalReconnectSession) -> Option<&EpochId> {
    let session = client.session();
    let core = session.core();
    let snapshot = core.projection()?.confirmed();
    let trust = session.trust()?;
    (core.state() == DocumentConnectionState::Live
        && trust.state() == TrustState::Trusted
        && trust.snapshot()?.cursor.epoch == snapshot.epoch
        && snapshot.persistence_problem.is_none()
        && !snapshot
            .warnings
            .contains(&DocumentWarning::QuarantinedState))
    .then_some(&snapshot.epoch)
}

pub(super) fn edit_browser_panel(
    client: Option<&mut LocalReconnectSession>,
    epoch: &EpochId,
    operation: Operation,
) -> Result<LocalEditId, String> {
    let client = client
        .filter(|client| editable_epoch(client) == Some(epoch))
        .ok_or("The workspace cannot edit browser panels right now.")?;
    let document = client
        .session()
        .core()
        .projection()
        .ok_or("The workspace document is unavailable.")?
        .visible();
    if !browser_panel_operation(document, &operation) {
        return Err("That browser panel can no longer be edited.".into());
    }
    client
        .submit(Batch {
            operations: vec![operation],
            discard: Default::default(),
        })
        .map_err(|error| format!("Browser panel could not change. {error}"))
}

fn browser_panel_operation(document: &Document, operation: &Operation) -> bool {
    match operation {
        Operation::CreatePanel { panel, .. } => panel.kind == PanelKind::Browser,
        Operation::EditBrowser { id, operation } => {
            matches!(
                operation,
                BrowserTabOperation::Open { .. }
                    | BrowserTabOperation::Close { .. }
                    | BrowserTabOperation::SetPinned { .. }
                    | BrowserTabOperation::Navigate { .. }
                    | BrowserTabOperation::SetViewport { .. }
            ) && document
                .panels
                .get(id)
                .is_some_and(|panel| panel.kind == PanelKind::Browser)
        }
        _ => false,
    }
}

pub(super) struct CanvasGeometryChange {
    pub epoch: EpochId,
    pub canvas: CanvasId,
    pub node: NodeId,
    pub expected: Rect,
    pub replacement: Rect,
    pub resize: Option<(ResizeAnchors, PanelSize)>,
}

pub(super) struct CanvasSharedResize {
    pub epoch: EpochId,
    pub canvas: CanvasId,
    pub node: NodeId,
    pub side: Side,
    pub changes: Vec<CanvasRectChange>,
}

pub(super) struct CanvasArrangementRequest {
    pub epoch: EpochId,
    pub canvas: CanvasId,
    pub entire_canvas: bool,
    pub changes: Vec<CanvasRectChange>,
}

pub(super) fn arrange_canvas(
    client: Option<&mut LocalReconnectSession>,
    request: CanvasArrangementRequest,
) -> Result<LocalEditId, &'static str> {
    let client = client
        .filter(|client| editable_epoch(client) == Some(&request.epoch))
        .ok_or("The workspace cannot arrange canvas nodes right now.")?;
    let document = client
        .session()
        .core()
        .projection()
        .ok_or("The canvas document is unavailable.")?
        .visible();
    if !document
        .canvases
        .get(&request.canvas)
        .is_some_and(|canvas| {
            canvas.arrangement_is_current(&document.panels, request.entire_canvas, &request.changes)
        })
    {
        return Err("The canvas changed before the arrangement could be applied.");
    }
    client
        .submit(Batch {
            operations: vec![Operation::CompareCanvasArrangement {
                canvas: request.canvas,
                entire_canvas: request.entire_canvas,
                changes: request.changes,
            }],
            discard: Default::default(),
        })
        .map_err(|_| "The canvas arrangement could not be queued.")
}

pub(super) fn change_shared_border(
    client: Option<&mut LocalReconnectSession>,
    change: CanvasSharedResize,
) -> Result<LocalEditId, &'static str> {
    let client = client
        .filter(|client| editable_epoch(client) == Some(&change.epoch))
        .ok_or("The workspace cannot resize shared borders right now.")?;
    let document = client
        .session()
        .core()
        .projection()
        .ok_or("The canvas document is unavailable.")?
        .visible();
    let neighbors: Vec<_> = change
        .changes
        .iter()
        .skip(1)
        .map(|member| member.node.clone())
        .collect();
    if !document.canvases.get(&change.canvas).is_some_and(|canvas| {
        canvas.shared_resize_is_current(
            &document.panels,
            &change.node,
            change.side,
            &neighbors,
            &change.changes,
        )
    }) {
        return Err("The shared border changed before this resize could be applied.");
    }
    client
        .submit(Batch {
            operations: vec![Operation::CompareSharedBorderResize {
                canvas: change.canvas,
                node: change.node,
                side: change.side,
                neighbors,
                changes: change.changes,
            }],
            discard: Default::default(),
        })
        .map_err(|_| "The shared border resize could not be queued.")
}

pub(super) fn change_canvas_geometry(
    client: Option<&mut LocalReconnectSession>,
    change: CanvasGeometryChange,
) -> Result<LocalEditId, &'static str> {
    let client = client
        .filter(|client| editable_epoch(client) == Some(&change.epoch))
        .ok_or("The workspace cannot change canvas geometry right now.")?;
    let projection = client
        .session()
        .core()
        .projection()
        .ok_or("The canvas document is unavailable.")?;
    let document = projection.visible();
    let node = document
        .canvases
        .get(&change.canvas)
        .and_then(|canvas| canvas.nodes.get(&change.node))
        .ok_or("That canvas node is no longer available.")?;
    let current = node.rect;
    let resized = current.resize_matching(
        change.expected,
        change.replacement,
        change
            .resize
            .map_or_else(Default::default, |(anchors, _)| anchors),
    );
    if resized == current {
        return Err("The node changed before this gesture could be applied.");
    }
    if let Some((_, minimum)) = change.resize
        && (node_minimum(&document.panels, &node.dock) != minimum
            || resized.width < minimum.width.min(current.width)
            || resized.height < minimum.height.min(current.height))
    {
        return Err("The node's panels changed. Resize it again.");
    }
    let operation = match change.resize {
        Some((anchors, minimum)) => Operation::CompareNodeResize {
            canvas: change.canvas,
            node: change.node,
            expected: change.expected,
            replacement: change.replacement,
            anchors,
            minimum,
        },
        None => Operation::CompareNodeRect {
            canvas: change.canvas,
            node: change.node,
            expected: change.expected,
            replacement: change.replacement,
        },
    };
    client
        .submit(Batch {
            operations: vec![operation],
            discard: Default::default(),
        })
        .map_err(|_| "The canvas geometry change could not be queued.")
}

/// Submits a dock edit from a drag, a divider or a tab close.
pub(super) fn edit_dock(
    client: Option<&mut LocalReconnectSession>,
    epoch: &EpochId,
    operation: Operation,
) -> Result<LocalEditId, &'static str> {
    let client = client
        .filter(|client| editable_epoch(client) == Some(epoch))
        .ok_or("The workspace cannot change its layout right now.")?;
    let document = client
        .session()
        .core()
        .projection()
        .ok_or("The workspace document is unavailable.")?
        .visible();
    if !dock_edit_allowed(document, &operation) {
        return Err("That panel layout changed before the edit could be applied.");
    }
    client
        .submit(Batch {
            operations: vec![operation],
            discard: Default::default(),
        })
        .map_err(|_| "The layout change could not be queued.")
}

/// Creates the panel picked for a relation grip dropped on empty canvas and
/// relates the grip's panel to it, in one batch so one undo removes both.
pub(super) fn create_related_panel(
    client: Option<&mut LocalReconnectSession>,
    epoch: &EpochId,
    create: Operation,
    relation: (RelationId, Relation),
) -> Result<LocalEditId, &'static str> {
    let client = client
        .filter(|client| editable_epoch(client) == Some(epoch))
        .ok_or("The workspace cannot change its layout right now.")?;
    let document = client
        .session()
        .core()
        .projection()
        .ok_or("The workspace document is unavailable.")?
        .visible();
    let batch = related_panel_batch(document, create, relation)?;
    client
        .submit(batch)
        .map_err(|_| "The panel could not be queued.")
}

/// The batch `create_related_panel` submits: a fresh panel on a new node of
/// the canvas holding the relation's source, then the new relation to it.
fn related_panel_batch(
    document: &Document,
    create: Operation,
    (id, relation): (RelationId, Relation),
) -> Result<Batch, &'static str> {
    let Operation::CreatePanel {
        id: panel,
        panel: record,
        target: PlacementTarget::CanvasNode { canvas, .. },
    } = &create
    else {
        return Err("The panel could not be placed on the canvas.");
    };
    if !dock_edit_allowed(document, &create) {
        return Err("That panel layout changed before the edit could be applied.");
    }
    let source = document.panels.get(&relation.from);
    if relation.to != *panel
        || !record.kind.takes_part_in_relations()
        || !source.is_some_and(|source| source.kind.takes_part_in_relations())
    {
        return Err("Only Terminal, Files, Browser and Review panels can be related.");
    }
    let on_canvas = document
        .placements()
        .ok()
        .and_then(|mut placements| placements.remove(&relation.from))
        .is_some_and(|placement| {
            matches!(placement, Placement::Canvas { canvas: shown, .. } if shown == *canvas)
        });
    if !on_canvas || document.relations.contains_key(&id) {
        return Err("The relation source left this canvas.");
    }
    let relation = relation
        .normalized()
        .map_err(|_| "A custom relation label cannot be blank.")?;
    Ok(Batch {
        operations: vec![
            create,
            Operation::CompareRelation {
                id,
                expected: None,
                replacement: Some(Box::new(relation)),
            },
        ],
        discard: Default::default(),
    })
}

/// Removes a live terminal or Editor panel, or a canvas panel with everything
/// on it. The runtime closes a shell at its prompt freely and requires
/// `discard` while it runs a program, or for an Editor's unsaved edits.
pub(super) fn remove_terminal(
    client: Option<&mut LocalReconnectSession>,
    epoch: &EpochId,
    panel: &cate_model::PanelId,
    discard: bool,
) -> Result<LocalEditId, &'static str> {
    remove_panel(client, epoch, panel, discard, Vec::new())
}

/// Closes a canvas panel after moving `moves` to another canvas in the same
/// batch, so the close is one undoable step. The terminals still on it are
/// discarded, as the person agreed to close them.
pub(super) fn close_canvas(
    client: Option<&mut LocalReconnectSession>,
    epoch: &EpochId,
    panel: &cate_model::PanelId,
    moves: Vec<(cate_model::PanelId, cate_model::PlacementTarget)>,
) -> Result<LocalEditId, &'static str> {
    remove_panel(client, epoch, panel, true, moves)
}

fn remove_panel(
    client: Option<&mut LocalReconnectSession>,
    epoch: &EpochId,
    panel: &cate_model::PanelId,
    discard: bool,
    moves: Vec<(cate_model::PanelId, cate_model::PlacementTarget)>,
) -> Result<LocalEditId, &'static str> {
    let client = client
        .filter(|client| editable_epoch(client) == Some(epoch))
        .ok_or("The workspace cannot change its layout right now.")?;
    let document = client
        .session()
        .core()
        .projection()
        .ok_or("The workspace document is unavailable.")?
        .visible();
    let removed = match document.panels.get(panel) {
        Some(record)
            if moves.is_empty()
                && matches!(record.kind, PanelKind::Terminal | PanelKind::Editor) =>
        {
            vec![panel.clone()]
        }
        Some(record) if record.kind == PanelKind::Canvas => {
            let placements = document
                .placements()
                .map_err(|_| "The workspace document is unavailable.")?;
            placements
                .into_iter()
                .filter(|(id, placement)| {
                    matches!(placement, cate_model::Placement::Canvas { canvas, .. }
                        if record.canvas.as_ref() == Some(canvas))
                        && document.panels[id].kind == PanelKind::Terminal
                        && !moves.iter().any(|(moved, _)| moved == id)
                })
                .map(|(id, _)| id)
                .collect()
        }
        _ => return Err("That terminal closed before the edit could be applied."),
    };
    if moves
        .iter()
        .any(|(moved, _)| !document.panels.contains_key(moved))
    {
        return Err("That panel layout changed before the edit could be applied.");
    }
    let mut operations: Vec<_> = moves
        .into_iter()
        .map(|(id, target)| Operation::MovePanel { id, target })
        .collect();
    operations.push(Operation::RemovePanel { id: panel.clone() });
    client
        .submit(Batch {
            operations,
            discard: if discard {
                removed.into_iter().collect()
            } else {
                Default::default()
            },
        })
        .map_err(|_| "The terminal could not be closed.")
}

#[cfg(test)]
mod phase2_desktop_dock_rename;
#[cfg(test)]
mod phase2_desktop_panels_surface;
#[cfg(test)]
mod related_panel_tests;

fn dock_edit_allowed(document: &Document, operation: &Operation) -> bool {
    let kind = |id| {
        document
            .panels
            .get(id)
            .map(|panel: &cate_model::Panel| panel.kind)
    };
    match operation {
        Operation::MovePanel { id, .. } => kind(id).is_some(),
        Operation::SetSplitRatios { .. } => true,
        // A new tab, split or toolbar terminal: a fresh panel of a type the
        // surface picker offers (or the picker itself), with no state of its
        // own, in the current checkout when that one is ready.
        Operation::CreatePanel { id, panel, .. } => {
            kind(id).is_none() && fresh_panel(document, panel)
        }
        // The surface picker becomes the type picked, in place.
        Operation::ReplacePanel { id, panel } => {
            kind(id) == Some(PanelKind::Surface)
                && panel.kind != PanelKind::Surface
                && fresh_panel(document, panel)
        }
        // A tab menu Rename.
        Operation::SetTitle { id, title } => {
            kind(id).is_some() && super::terminal_caption_session::valid_caption(title)
        }
        Operation::CloseRecoverableWindow { window } => {
            *window != cate_model::WindowId::main() && document.windows.contains_key(window)
        }
        Operation::CloseRecoverableTerminal { id } => kind(id) == Some(PanelKind::Terminal),
        Operation::RemovePanel { id } => {
            kind(id).is_some_and(|kind| !matches!(kind, PanelKind::Terminal | PanelKind::Canvas))
        }
        _ => false,
    }
}

/// A panel record a dock edit may create: no fields, a new canvas only for a
/// canvas panel, and a ready checkout or none.
fn fresh_panel(document: &Document, panel: &cate_model::Panel) -> bool {
    panel.fields.is_empty()
        && match panel.kind {
            PanelKind::Canvas => panel
                .canvas
                .as_ref()
                .is_some_and(|canvas| !document.canvases.contains_key(canvas)),
            _ => panel.canvas.is_none(),
        }
        && panel.worktree.as_ref().is_none_or(|worktree| {
            document
                .worktrees
                .get(worktree)
                .is_some_and(|worktree| worktree.status == cate_model::WorktreeStatus::Ready)
        })
}

impl LayoutWrites {
    pub fn controls(&self, client: &LocalReconnectSession) -> Option<LayoutControls> {
        let epoch = editable_epoch(client)?.clone();
        let projection = client.session().core().projection()?;
        let history = self
            .sent
            .is_none()
            .then(|| projection.available_layout_history());
        let settling = self.sent.is_some() || self.queued.is_some() || history_pending(client);
        Some(LayoutControls {
            epoch,
            history,
            settling,
        })
    }

    pub fn submit(
        &mut self,
        client: Option<&mut LocalReconnectSession>,
        epoch: EpochId,
        direction: LayoutHistoryDirection,
    ) -> Result<(), &'static str> {
        let client = client
            .filter(|client| editable_epoch(client) == Some(&epoch))
            .ok_or("Layout history is unavailable right now.")?;
        if self.queue_while_settling(history_pending(client), &epoch, direction) {
            return Ok(());
        }
        let edit = client
            .submit_layout_history(direction)
            .map_err(|error| match error {
                DocumentConnectionIssue::Projection(ProjectionError::HistoryPending) => {
                    "Wait for the current layout changes to finish."
                }
                DocumentConnectionIssue::Projection(ProjectionError::NoHistory) => {
                    match direction {
                        LayoutHistoryDirection::Undo => "There is no layout change to undo.",
                        LayoutHistoryDirection::Redo => "There is no layout change to redo.",
                    }
                }
                _ => "The layout history change could not be queued.",
            })?;
        self.sent = Some((epoch, edit));
        Ok(())
    }

    /// Sends a queued history step once every earlier edit has settled.
    fn send_queued(&mut self, client: &mut LocalReconnectSession) -> Option<&'static str> {
        let history = client.session().core().projection()?.layout_history();
        let (epoch, direction) = self.ready_step(history_pending(client), history)?;
        self.submit(Some(client), epoch, direction).err()
    }

    /// Queues a step while an earlier edit or step is still confirming.
    fn queue_while_settling(
        &mut self,
        settling: bool,
        epoch: &EpochId,
        direction: LayoutHistoryDirection,
    ) -> bool {
        let queue = self.sent.is_some() || settling;
        self.queued = queue.then(|| (epoch.clone(), direction));
        queue
    }

    /// The queued step, once nothing is confirming. A step with nothing left
    /// to undo or redo is dropped, as pressing Command-Z on an empty stack is.
    fn ready_step(
        &mut self,
        settling: bool,
        history: LayoutHistoryState,
    ) -> Option<(EpochId, LayoutHistoryDirection)> {
        if self.sent.is_some() || settling {
            return None;
        }
        let (epoch, direction) = self.queued.take()?;
        let available = match direction {
            LayoutHistoryDirection::Undo => history.can_undo,
            LayoutHistoryDirection::Redo => history.can_redo,
        };
        available.then_some((epoch, direction))
    }

    pub fn reconcile(
        &mut self,
        client: Option<&mut LocalReconnectSession>,
    ) -> Option<&'static str> {
        let Some(client) = client else {
            self.queued = None;
            return None;
        };
        let notice = self.reconcile_sent(client);
        if notice.is_some() {
            self.queued = None;
            return notice;
        }
        self.send_queued(client)
    }

    fn reconcile_sent(&mut self, client: &mut LocalReconnectSession) -> Option<&'static str> {
        let (epoch, edit) = self.sent.as_ref()?;
        let expired = client.take_expired_layout_edit() == Some(*edit);
        let projection = client.session().core().projection()?;
        let snapshot = projection.confirmed();
        let entry = projection.pending().find(|entry| entry.id == *edit);
        let rejected = entry.is_some_and(|entry| entry.issue.is_some());
        let waiting = entry.is_some_and(|entry| {
            !matches!(entry.state, EditState::Accepted { sequence, .. } if sequence <= snapshot.sequence)
        });
        let notice = if expired {
            Some("That terminal layout change has expired.")
        } else if rejected {
            if client.withdraw(*edit).is_err() {
                return Some("The workspace could not reconcile a pending layout change.");
            }
            Some("The runtime rejected the layout history change.")
        } else if waiting {
            return None;
        } else if snapshot.epoch != *epoch {
            Some("The workspace restarted while confirming the layout change.")
        } else {
            None
        };
        self.sent = None;
        notice
    }
}

/// Whether a submitted edit is still awaiting confirmation, which keeps its
/// inverse off the layout history stack.
fn history_pending(client: &LocalReconnectSession) -> bool {
    client
        .session()
        .core()
        .projection()
        .is_some_and(|projection| {
            let confirmed = projection.confirmed().sequence;
            projection.pending().any(|entry| {
                !matches!(entry.state, EditState::Accepted { sequence, .. } if sequence <= confirmed)
            })
        })
}

/// The pending journal a layout clean-up reads and withdraws from.
trait EditJournal {
    fn projection(&self) -> Option<&DocumentProjection>;
    fn withdraw_edit(&mut self, edit: LocalEditId) -> bool;
}

impl EditJournal for LocalReconnectSession {
    fn projection(&self) -> Option<&DocumentProjection> {
        self.session().core().projection()
    }
    fn withdraw_edit(&mut self, edit: LocalEditId) -> bool {
        self.withdraw(edit).is_ok()
    }
}

/// Splits, moves, resizes, arrangements, tab closes and dock edits submitted
/// without a reply of their own. A rejected edit would otherwise stay at the
/// head of the journal, hold every later edit back and keep its optimistic
/// state on screen; it is withdrawn instead, which rolls the view back to
/// what the runtime confirmed, and its notice is shown.
#[derive(Default)]
pub(super) struct LayoutEdits(Vec<(LocalEditId, &'static str)>);

impl LayoutEdits {
    /// Watches a submitted edit and returns the notice of one that could not
    /// be queued at all.
    pub fn track(
        &mut self,
        submitted: Result<LocalEditId, &'static str>,
        rejected: &'static str,
    ) -> Option<String> {
        match submitted {
            Ok(edit) => {
                self.0.push((edit, rejected));
                None
            }
            Err(error) => Some(error.into()),
        }
    }

    pub fn reconcile(
        &mut self,
        client: Option<&mut LocalReconnectSession>,
    ) -> Option<&'static str> {
        match client {
            Some(client) => self.settle(client),
            None => {
                self.0.clear();
                None
            }
        }
    }

    /// Forgets confirmed edits and withdraws rejected ones. An edit the
    /// journal cannot withdraw yet (still in flight) is retried next time.
    fn settle(&mut self, journal: &mut impl EditJournal) -> Option<&'static str> {
        let Some(projection) = journal.projection() else {
            self.0.clear();
            return None;
        };
        let mut rejected = Vec::new();
        self.0.retain(
            |(edit, _)| match projection.pending().find(|entry| entry.id == *edit) {
                Some(entry) => {
                    if entry.issue.is_some() {
                        rejected.push(*edit);
                    }
                    true
                }
                None => false,
            },
        );
        let mut notice = None;
        for edit in rejected {
            if journal.withdraw_edit(edit)
                && let Some(index) = self.0.iter().position(|(id, _)| *id == edit)
            {
                notice = Some(self.0.remove(index).1);
            }
        }
        notice
    }
}

#[cfg(test)]
mod browser_tests {
    use super::*;
    use cate_model::{Panel, PanelId};

    #[test]
    fn browser_shell_commands_cannot_act_as_a_page_driver_or_edit_other_panel_kinds() {
        let id = PanelId::new("browser").unwrap();
        let mut document = Document::default();
        let edit = |operation| Operation::EditBrowser {
            id: id.clone(),
            operation,
        };
        let open = edit(BrowserTabOperation::Open {
            url: Some("http://localhost:3000/".into()),
        });
        assert!(!browser_panel_operation(&document, &open));
        document.panels.insert(
            id.clone(),
            Panel {
                kind: PanelKind::Browser,
                title: "Browser".into(),
                canvas: None,
                worktree: None,
                fields: Default::default(),
            },
        );
        assert!(browser_panel_operation(&document, &open));
        assert!(!browser_panel_operation(
            &document,
            &edit(BrowserTabOperation::Select { tab: 1 })
        ));
        assert!(!browser_panel_operation(
            &document,
            &edit(BrowserTabOperation::SetTitle {
                tab: 1,
                expected_navigation: 0,
                lease: None,
                title: Some("Unverified".into()),
            })
        ));
        document.panels.get_mut(&id).unwrap().kind = PanelKind::Terminal;
        assert!(!browser_panel_operation(&document, &open));
    }

    #[test]
    fn dock_edits_close_terminals_recoverably_and_never_remove_canvases() {
        let mut document = Document::default();
        let panel = |kind| Panel {
            kind,
            title: String::new(),
            canvas: None,
            worktree: None,
            fields: Default::default(),
        };
        let terminal = PanelId::new("terminal").unwrap();
        let editor = PanelId::new("editor").unwrap();
        let canvas = PanelId::new("canvas").unwrap();
        document
            .panels
            .insert(terminal.clone(), panel(PanelKind::Terminal));
        document
            .panels
            .insert(editor.clone(), panel(PanelKind::Editor));
        document
            .panels
            .insert(canvas.clone(), panel(PanelKind::Canvas));
        let remove = |id: &PanelId| Operation::RemovePanel { id: id.clone() };
        assert!(dock_edit_allowed(&document, &remove(&editor)));
        assert!(!dock_edit_allowed(&document, &remove(&terminal)));
        assert!(!dock_edit_allowed(&document, &remove(&canvas)));
        assert!(dock_edit_allowed(
            &document,
            &Operation::CloseRecoverableTerminal {
                id: terminal.clone()
            }
        ));
        assert!(!dock_edit_allowed(
            &document,
            &Operation::CloseRecoverableTerminal { id: editor.clone() }
        ));
        // New tabs and splits open the surface picker, which becomes the type
        // picked in place; a live panel is never replaced this way.
        let surface = PanelId::new("surface").unwrap();
        let target = cate_model::PlacementTarget::Tab {
            stack: cate_model::DockId::new("s").unwrap(),
            index: 0,
        };
        let create = |panel| Operation::CreatePanel {
            id: surface.clone(),
            panel,
            target: target.clone(),
        };
        assert!(dock_edit_allowed(
            &document,
            &create(panel(PanelKind::Surface))
        ));
        let mut stateful = panel(PanelKind::Surface);
        stateful.fields.insert("url".into(), serde_json::json!("x"));
        assert!(!dock_edit_allowed(&document, &create(stateful)));
        document
            .panels
            .insert(surface.clone(), panel(PanelKind::Surface));
        let replace = |id: &PanelId, panel| Operation::ReplacePanel {
            id: id.clone(),
            panel,
        };
        for kind in [PanelKind::Terminal, PanelKind::Editor, PanelKind::Browser] {
            assert!(dock_edit_allowed(
                &document,
                &replace(&surface, panel(kind))
            ));
            assert!(!dock_edit_allowed(
                &document,
                &replace(&editor, panel(kind))
            ));
        }
        assert!(!dock_edit_allowed(
            &document,
            &replace(&surface, panel(PanelKind::Surface))
        ));
        let mut new_canvas = panel(PanelKind::Canvas);
        assert!(!dock_edit_allowed(
            &document,
            &replace(&surface, new_canvas.clone())
        ));
        new_canvas.canvas = Some(cate_model::CanvasId::new("fresh").unwrap());
        assert!(dock_edit_allowed(&document, &replace(&surface, new_canvas)));
        let missing = PanelId::new("missing").unwrap();
        assert!(!dock_edit_allowed(
            &document,
            &Operation::MovePanel {
                id: missing,
                target: cate_model::PlacementTarget::Tab {
                    stack: cate_model::DockId::new("s").unwrap(),
                    index: 0,
                },
            }
        ));
        assert!(!dock_edit_allowed(
            &document,
            &Operation::CloseWindow {
                window: cate_model::WindowId::main()
            }
        ));
        let detached = cate_model::WindowId::new("detached").unwrap();
        let close = |window: &cate_model::WindowId| Operation::CloseRecoverableWindow {
            window: window.clone(),
        };
        assert!(!dock_edit_allowed(&document, &close(&detached)));
        assert!(!dock_edit_allowed(
            &document,
            &close(&cate_model::WindowId::main())
        ));
        document
            .windows
            .insert(detached.clone(), cate_model::Window { dock: None });
        assert!(dock_edit_allowed(&document, &close(&detached)));

        let create = |id: &PanelId, kind| Operation::CreatePanel {
            id: id.clone(),
            panel: panel(kind),
            target: cate_model::PlacementTarget::Window {
                window: detached.clone(),
                stack: cate_model::DockId::new("new").unwrap(),
            },
        };
        let fresh = PanelId::new("fresh").unwrap();
        assert!(dock_edit_allowed(
            &document,
            &create(&fresh, PanelKind::Terminal)
        ));
        assert!(!dock_edit_allowed(
            &document,
            &create(&terminal, PanelKind::Terminal)
        ));
        // A New Tab pick creates any fresh type; a canvas needs its own new
        // canvas and nothing arrives with state.
        for kind in [PanelKind::Editor, PanelKind::Review, PanelKind::Surface] {
            assert!(dock_edit_allowed(&document, &create(&fresh, kind)));
        }
        assert!(!dock_edit_allowed(
            &document,
            &create(&fresh, PanelKind::Canvas)
        ));

        // A new terminal may start in the current checkout once it is ready.
        let checkout = cate_model::WorktreeId::new("checkout").unwrap();
        let in_checkout = || {
            let Operation::CreatePanel {
                id,
                mut panel,
                target,
            } = create(&fresh, PanelKind::Terminal)
            else {
                unreachable!()
            };
            panel.worktree = Some(checkout.clone());
            Operation::CreatePanel { id, panel, target }
        };
        assert!(!dock_edit_allowed(&document, &in_checkout()));
        let mut worktree = cate_model::Worktree {
            path: "/repo/.cate/worktrees/feature".into(),
            color: "#888888".into(),
            label: None,
            pr_number: None,
            status: cate_model::WorktreeStatus::Creating,
        };
        document
            .worktrees
            .insert(checkout.clone(), worktree.clone());
        assert!(!dock_edit_allowed(&document, &in_checkout()));
        worktree.status = cate_model::WorktreeStatus::Ready;
        document.worktrees.insert(checkout.clone(), worktree);
        assert!(dock_edit_allowed(&document, &in_checkout()));

        // Rename renames any panel, with a single-line title.
        let missing_panel = || PanelId::new("missing").unwrap();
        let rename = |id: &PanelId, title: &str| Operation::SetTitle {
            id: id.clone(),
            title: title.into(),
        };
        assert!(dock_edit_allowed(&document, &rename(&editor, "Notes")));
        assert!(dock_edit_allowed(&document, &rename(&terminal, "Server")));
        assert!(dock_edit_allowed(&document, &rename(&canvas, "Board")));
        assert!(!dock_edit_allowed(
            &document,
            &rename(&missing_panel(), "Gone")
        ));
        assert!(!dock_edit_allowed(&document, &rename(&editor, " ")));
        assert!(!dock_edit_allowed(&document, &rename(&editor, "a\nb")));
    }
}

#[cfg(test)]
mod history_and_split_tests {
    use super::*;
    use cate_model::{
        Axis, Batch, DockId, Panel, PanelId, PlacementTarget, SURFACE_DEFINITION,
        TERMINAL_DEFINITION, WindowId, canvas::can_split_stack,
    };

    /// Command-Z right after a relation removal (or any edit still being
    /// confirmed) waits for the edit and then undoes it, instead of being
    /// dropped because the inverse is not on the stack yet.
    #[test]
    fn history_requested_while_an_edit_settles_runs_once_it_settles() {
        use LayoutHistoryDirection::{Redo, Undo};
        let epoch = EpochId::new("epoch").unwrap();
        let empty = LayoutHistoryState {
            can_undo: false,
            can_redo: false,
        };
        let undoable = LayoutHistoryState {
            can_undo: true,
            can_redo: false,
        };
        let settling = LayoutControls {
            epoch: epoch.clone(),
            history: Some(empty),
            settling: true,
        };
        assert!(settling.allows(Undo) && settling.allows(Redo));
        let settled = LayoutControls {
            settling: false,
            ..settling
        };
        assert!(!settled.allows(Undo));

        let mut writes = LayoutWrites::default();
        assert!(!writes.queue_while_settling(false, &epoch, Undo));
        assert!(writes.queue_while_settling(true, &epoch, Undo));
        assert_eq!(writes.ready_step(true, undoable), None);
        assert_eq!(
            writes.ready_step(false, undoable),
            Some((epoch.clone(), Undo))
        );
        assert_eq!(writes.ready_step(false, undoable), None);
        // Nothing left to undo once settled: the step is dropped silently.
        assert!(writes.queue_while_settling(true, &epoch, Undo));
        assert_eq!(writes.ready_step(false, empty), None);
        assert!(writes.queued.is_none());
    }

    /// A fresh workspace's only terminal tab in the main window splits right
    /// into the surface picker, as the tab menu and tab bar request it.
    #[test]
    fn the_first_main_window_tab_splits_right_into_a_surface() {
        let panel = |kind| Panel {
            kind,
            title: String::new(),
            canvas: None,
            worktree: None,
            fields: Default::default(),
        };
        let apply = |document: &mut Document, operation: Operation| {
            assert!(dock_edit_allowed(document, &operation));
            document
                .apply_batch(
                    &Batch {
                        operations: vec![operation],
                        discard: Default::default(),
                    },
                    |_| Ok(()),
                )
                .unwrap();
        };
        let mut document = Document::default();
        let stack = DockId::new("stack-first").unwrap();
        apply(
            &mut document,
            Operation::CreatePanel {
                id: PanelId::new("terminal").unwrap(),
                panel: panel(TERMINAL_DEFINITION.kind),
                target: PlacementTarget::Window {
                    window: WindowId::main(),
                    stack: stack.clone(),
                },
            },
        );
        let dock = document.windows[&WindowId::main()].dock.clone().unwrap();
        assert!(can_split_stack(
            &document.panels,
            &dock,
            &stack,
            Axis::Horizontal,
            900.0,
            600.0
        ));
        apply(
            &mut document,
            Operation::CreatePanel {
                id: PanelId::new("surface").unwrap(),
                panel: panel(SURFACE_DEFINITION.kind),
                target: PlacementTarget::Split {
                    stack: stack.clone(),
                    new_stack: DockId::new("stack-second").unwrap(),
                    split: DockId::new("split-second").unwrap(),
                    axis: Axis::Horizontal,
                    ratio: 0.5,
                    before: false,
                },
            },
        );
        assert!(matches!(
            document.windows[&WindowId::main()].dock,
            Some(cate_model::Dock::Split { ref children, .. }) if children.len() == 2
        ));
    }
}

#[cfg(test)]
mod rejected_edit_tests {
    use super::*;
    use cate_model::{ClientId, DockId, Panel, PanelId, PlacementTarget, WindowId};
    use cate_protocol::{DocumentCommandError, DocumentSnapshot};

    impl EditJournal for DocumentProjection {
        fn projection(&self) -> Option<&DocumentProjection> {
            Some(self)
        }
        fn withdraw_edit(&mut self, edit: LocalEditId) -> bool {
            self.withdraw(edit).is_ok()
        }
    }

    fn batch(operation: Operation) -> Batch {
        Batch {
            operations: vec![operation],
            discard: Default::default(),
        }
    }

    fn rename(id: &str, title: &str) -> Batch {
        batch(Operation::SetTitle {
            id: PanelId::new(id).unwrap(),
            title: title.into(),
        })
    }

    fn title<'a>(projection: &'a DocumentProjection, id: &str) -> &'a str {
        &projection.visible().panels[&PanelId::new(id).unwrap()].title
    }

    /// The runtime rejects a dock edit at the head of the journal: the
    /// clean-up withdraws it, the view rolls back, the notice is shown once
    /// and the edit queued behind it is sent next instead of waiting forever.
    #[test]
    fn a_rejected_layout_edit_is_withdrawn_so_later_edits_are_sent() {
        let mut document = Document::default();
        for (index, id) in ["a", "b"].into_iter().enumerate() {
            document
                .apply_batch(
                    &batch(Operation::CreatePanel {
                        id: PanelId::new(id).unwrap(),
                        panel: Panel {
                            kind: PanelKind::Editor,
                            title: "initial".into(),
                            canvas: None,
                            worktree: None,
                            fields: Default::default(),
                        },
                        target: if index == 0 {
                            PlacementTarget::Window {
                                window: WindowId::main(),
                                stack: DockId::new("stack").unwrap(),
                            }
                        } else {
                            PlacementTarget::Tab {
                                stack: DockId::new("stack").unwrap(),
                                index,
                            }
                        },
                    }),
                    |_| Ok(()),
                )
                .unwrap();
        }
        let mut runtime = DocumentProjection::new(
            ClientId::new("desktop").unwrap(),
            DocumentSnapshot {
                epoch: EpochId::new("epoch").unwrap(),
                sequence: 2,
                durable_through: 2,
                document,
                client_counters: [(ClientId::new("seed").unwrap(), 2)].into(),
                retired_counters: 0,
                warnings: vec![],
                persistence_problem: None,
            },
        )
        .unwrap();
        let mut edits = LayoutEdits::default();
        let notice = "The panel layout could not be changed.";
        assert_eq!(
            edits
                .track(Err("The layout change could not be queued."), notice)
                .as_deref(),
            Some("The layout change could not be queued.")
        );
        assert!(edits.0.is_empty());

        let rejected = runtime.submit(rename("a", "Moved")).unwrap();
        assert_eq!(edits.track(Ok(rejected), notice), None);
        let later = runtime.submit(rename("b", "Later")).unwrap();
        assert_eq!(edits.track(Ok(later), notice), None);
        assert_eq!(title(&runtime, "a"), "Moved");

        let request = runtime.next_request().unwrap().unwrap();
        assert_eq!(request.batch, rename("a", "Moved"));
        assert_eq!(edits.settle(&mut runtime), None, "in flight, not settled");
        runtime
            .reject(
                &request.key,
                DocumentCommandError::InvalidBatch("stack changed".into()),
            )
            .unwrap();
        // Unwithdrawn, the rejected head holds every later edit back.
        assert!(runtime.next_request().unwrap().is_none());

        assert_eq!(edits.settle(&mut runtime), Some(notice));
        assert_eq!(edits.settle(&mut runtime), None, "the notice shows once");
        assert_eq!(title(&runtime, "a"), "initial");
        assert_eq!(title(&runtime, "b"), "Later");
        assert_eq!(
            edits.0.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            [later]
        );
        let next = runtime.next_request().unwrap().unwrap();
        assert_eq!(next.batch, rename("b", "Later"));
        assert_eq!(next.key.counter, 1);
    }
}
