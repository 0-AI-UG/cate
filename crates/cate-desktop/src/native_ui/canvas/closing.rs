//! Closing panels, the same on every path: a tab, a node, a selection, a
//! canvas, a detached window, the sidebar and a worktree (Electron
//! `client/host/close.ts`). It asks once for a bulk close, then about each
//! canvas, running program and unsaved file. Any Cancel keeps everything.
//! One removal then carries the answers, and the panels leave the view only
//! once the runtime accepted it.

use super::{
    WorkspaceCanvas,
    canvas_close::ask_canvas,
    editor_close::save_before_close,
    terminal_close::{close_question, closes_recoverably},
};
use crate::native_ui::worker::{CloseOutcome, Request};
use cate_model::{
    Batch, Discard, Document, EpochId, Operation, PanelId, PanelKind, Placement, PlacementTarget,
    WindowId, WorktreeId,
};
use cate_protocol::{CloseBlocker, ClosingWork};
use gpui_kit::{App, AsyncWindowContext, Context, PromptLevel, Task, WeakEntity, Window};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};
use tokio::sync::oneshot;

/// How often new work may turn up behind an answer before the close gives up.
const ROUNDS: usize = 5;
/// Lets the document that refused a removal reach this view.
const REFUSED_PAUSE: Duration = Duration::from_millis(100);
/// Finished terminals one window close can keep for Undo.
const RECOVERABLE_TERMINALS: usize = 4;

/// Panels moving off a closing canvas, and where each lands.
type Moves = Vec<(PanelId, PlacementTarget)>;

#[derive(Clone, Debug, PartialEq)]
enum Target {
    Panels(Vec<PanelId>),
    Window(WindowId),
}

/// The closes this view has started, oldest first. They run one at a time.
#[derive(Default)]
pub(super) struct Closes {
    started: Vec<Target>,
    turn: Arc<tokio::sync::Mutex<()>>,
}

/// What is left to close of a target.
#[derive(Debug, PartialEq)]
struct Removal {
    /// The target's own panels, without those a closing canvas takes along.
    roots: Vec<PanelId>,
    /// Every panel that goes: the target's own, then those on its canvases.
    removed: Vec<PanelId>,
}

/// `None` when the target is gone.
fn removal(document: &Document, target: &Target, moves: &Moves) -> Option<Removal> {
    let placements = document.placements().ok()?;
    let roots: Vec<PanelId> = match target {
        Target::Panels(panels) => panels
            .iter()
            .filter(|panel| document.panels.contains_key(*panel))
            .cloned()
            .collect(),
        Target::Window(id) => {
            document.windows.get(id)?;
            placements
                .iter()
                .filter(|(_, placement)| {
                    matches!(placement, Placement::Window { window, .. } if window == id)
                })
                .map(|(panel, _)| panel.clone())
                .collect()
        }
    };
    if roots.is_empty() && matches!(target, Target::Panels(_)) {
        return None;
    }
    let canvases: BTreeSet<_> = roots
        .iter()
        .filter_map(|panel| document.panels.get(panel)?.canvas.as_ref())
        .collect();
    let on_closing = |panel: &PanelId| matches!(placements.get(panel), Some(Placement::Canvas { canvas, .. }) if canvases.contains(canvas));
    let removed = roots
        .iter()
        .chain(document.panels.keys().filter(|panel| {
            on_closing(panel)
                && !roots.contains(panel)
                && !moves.iter().any(|(moved, _)| moved == *panel)
        }))
        .cloned()
        .collect();
    Some(Removal {
        roots: roots
            .into_iter()
            .filter(|panel| !on_closing(panel))
            .collect(),
        removed,
    })
}

/// The edits that close `removal`, in order. Finished terminals go in their
/// own recoverable close, so Undo can bring them back, unless the runtime
/// refused that before (`recover`).
fn batches(
    document: &Document,
    target: &Target,
    removal: &Removal,
    moves: &Moves,
    discard: BTreeMap<PanelId, Discard>,
    finished: impl Fn(&PanelId) -> bool,
    recover: bool,
) -> Vec<Batch> {
    let kind = |panel: &PanelId| document.panels.get(panel).map(|record| record.kind);
    let finished =
        |panel: &PanelId| recover && kind(panel) == Some(PanelKind::Terminal) && finished(panel);
    let alone = |operation| Batch {
        operations: vec![operation],
        discard: BTreeMap::new(),
    };
    let mut operations: Vec<_> = moves
        .iter()
        .filter(|(panel, _)| document.panels.contains_key(panel))
        .map(|(id, target)| Operation::MovePanel {
            id: id.clone(),
            target: target.clone(),
        })
        .collect();
    match target {
        Target::Window(window) => {
            let terminals = removal
                .removed
                .iter()
                .filter(|panel| kind(panel) == Some(PanelKind::Terminal));
            let restorable = operations.is_empty()
                && discard.is_empty()
                && terminals.count() <= RECOVERABLE_TERMINALS
                && removal.removed.iter().all(|panel| {
                    matches!(kind(panel), Some(PanelKind::Surface | PanelKind::Canvas))
                        || finished(panel)
                });
            let window = window.clone();
            if restorable && recover {
                return vec![alone(Operation::CloseRecoverableWindow { window })];
            }
            operations.push(Operation::CloseWindow { window });
            vec![Batch {
                operations,
                discard,
            }]
        }
        Target::Panels(_) => {
            let (kept, gone): (Vec<_>, Vec<_>) = removal
                .roots
                .iter()
                .cloned()
                .partition(|panel| finished(panel));
            operations.extend(gone.into_iter().map(|id| Operation::RemovePanel { id }));
            let first = (!operations.is_empty()).then_some(Batch {
                operations,
                discard,
            });
            first
                .into_iter()
                .chain(
                    kept.into_iter()
                        .map(|id| alone(Operation::CloseRecoverableTerminal { id })),
                )
                .collect()
        }
    }
}

/// Electron `confirmBulkClose`: the question before closing several panels,
/// or a window with its panels.
fn bulk_question(target: &Target, removal: &Removal) -> Option<String> {
    match target {
        Target::Panels(panels) => {
            (panels.len() > 1).then(|| format!("Close {} panels?", panels.len()))
        }
        Target::Window(_) => match removal.removed.len() {
            0 => None,
            1 => Some("Close this window and its 1 panel?".into()),
            count => Some(format!("Close this window and its {count} panels?")),
        },
    }
}

/// The panels to ask about, one entry for each program or file: two Editors
/// of one file ask once.
fn questions(
    blockers: Vec<CloseBlocker>,
    answered: &BTreeMap<PanelId, String>,
) -> Vec<(Vec<PanelId>, ClosingWork, String)> {
    let mut asked: Vec<(Vec<PanelId>, ClosingWork, String)> = Vec::new();
    for CloseBlocker { panel, work, stamp } in blockers {
        if answered.get(&panel) == Some(&stamp) {
            continue;
        }
        match asked.iter_mut().find(|(_, shown, with)| {
            work == ClosingWork::UnsavedFile && *shown == work && *with == stamp
        }) {
            Some((panels, ..)) => panels.push(panel),
            None => asked.push((vec![panel], work, stamp)),
        }
    }
    asked
}

/// Why a close ended without removing anything more.
enum Stop {
    /// The person cancelled, or a save failed and its Editor says why.
    Kept,
    Failed(&'static str),
}

impl Stop {
    fn show(&self, what: &str, window: &mut Window, cx: &mut App) {
        if let Self::Failed(detail) = self {
            drop(window.prompt(PromptLevel::Critical, what, Some(detail), &["OK"], cx));
        }
    }
}

const UNREACHABLE: Stop = Stop::Failed(
    "The workspace could not be reached, so the close was not confirmed. Panels still shown are open.",
);

impl WorkspaceCanvas {
    /// Closes `panels` after asking about each thing that would be lost.
    pub(super) fn close(
        &mut self,
        panels: &[PanelId],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panels: Vec<_> = panels
            .iter()
            .filter(|panel| self.document.panels.contains_key(*panel))
            .cloned()
            .collect();
        if !panels.is_empty() {
            self.start_close(Target::Panels(panels), window, cx);
        }
    }

    /// Closes detached `id` and its panels. The native window goes once the
    /// document no longer has it.
    pub(super) fn close_window(
        &mut self,
        id: &WindowId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.start_close(Target::Window(id.clone()), window, cx);
    }

    fn start_close(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        // Pressed again while the first one still asks or waits.
        if self.closes.started.contains(&target) {
            return;
        }
        self.closes.started.push(target.clone());
        let turn = Arc::clone(&self.closes.turn);
        cx.spawn_in(window, async move |view, cx| {
            let turn = turn.lock().await;
            let stopped = run(&view, &target, cx).await;
            drop(turn);
            let _ = view.update_in(cx, |view, window, cx| {
                view.closes.started.retain(|started| *started != target);
                if let Err(stop) = stopped {
                    let what = match target {
                        Target::Window(_) => "Could not close this window",
                        Target::Panels(panels) if panels.len() > 1 => "Could not close the panels",
                        Target::Panels(_) => "Could not close the panel",
                    };
                    stop.show(what, window, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Asks about the programs and unsaved files of the panels bound to
    /// `worktree` before it is discarded. `None` means Cancel: the worktree
    /// stays, and a failure was already shown. Pass the map on to the removal
    /// unchanged, so that the runtime refuses when newer work turned up.
    #[expect(dead_code, reason = "lane R's worktree discard asks through this")]
    pub(in crate::native_ui) fn ask_worktree_close(
        &mut self,
        worktree: &WorktreeId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Option<BTreeMap<PanelId, Discard>>> {
        let panels: Vec<PanelId> = self
            .document
            .panels
            .iter()
            .filter(|(_, record)| record.worktree.as_ref() == Some(worktree))
            .map(|(panel, _)| panel.clone())
            .collect();
        let turn = Arc::clone(&self.closes.turn);
        cx.spawn_in(window, async move |view, cx| {
            let _turn = turn.lock().await;
            let asked = match epoch(&view, cx) {
                Ok(epoch) => ask(&view, &epoch, &panels, &mut BTreeMap::new(), cx).await,
                Err(stop) => Err(stop),
            };
            if let Err(stop) = &asked {
                let _ = view.update_in(cx, |_, window, cx| {
                    stop.show("Could not close the worktree's panels", window, cx);
                });
            }
            asked.ok()
        })
    }
}

fn epoch(view: &WeakEntity<WorkspaceCanvas>, cx: &mut AsyncWindowContext) -> Result<EpochId, Stop> {
    view.update(cx, |view, _| view.editable_epoch().cloned())
        .ok()
        .flatten()
        .ok_or(Stop::Failed(
            "The workspace cannot change its layout right now. Everything stays open.",
        ))
}

async fn run(
    view: &WeakEntity<WorkspaceCanvas>,
    target: &Target,
    cx: &mut AsyncWindowContext,
) -> Result<(), Stop> {
    epoch(view, cx)?;
    let mut moves = Moves::new();
    let left = |moves: &Moves, cx: &mut AsyncWindowContext| {
        view.update(cx, |view, _| removal(&view.document, target, moves))
            .ok()
            .flatten()
    };
    let Some(first) = left(&moves, cx) else {
        return Ok(());
    };
    if let Some(question) = bulk_question(target, &first) {
        let answer = view
            .update_in(cx, |_, window, cx| {
                window.prompt(PromptLevel::Info, &question, None, &["OK", "Cancel"], cx)
            })
            .map_err(|_| Stop::Kept)?;
        if answer.await != Ok(0) {
            return Err(Stop::Kept);
        }
    }
    let chosen = match target {
        Target::Panels(panels) => panels,
        Target::Window(_) => &first.roots,
    };
    for panel in &first.roots {
        moves.extend(
            ask_canvas(view, panel, chosen, cx)
                .await
                .ok_or(Stop::Kept)?,
        );
    }
    let mut answers = BTreeMap::new();
    let mut recover = true;
    for _ in 0..ROUNDS {
        let epoch = epoch(view, cx)?;
        let Some(removal) = left(&moves, cx) else {
            return Ok(());
        };
        let discard = ask(view, &epoch, &removal.removed, &mut answers, cx).await?;
        // Panels that came or went while a question was open start over.
        if left(&moves, cx).as_ref() != Some(&removal) {
            continue;
        }
        let batches = view
            .update(cx, |view, _| {
                batches(
                    &view.document,
                    target,
                    &removal,
                    &moves,
                    discard,
                    |panel| closes_recoverably(view.terminals.get(panel)),
                    recover,
                )
            })
            .map_err(|_| Stop::Kept)?;
        let mut refused = false;
        for batch in batches {
            let kept = batch.operations.iter().any(|operation| {
                matches!(
                    operation,
                    Operation::CloseRecoverableTerminal { .. }
                        | Operation::CloseRecoverableWindow { .. }
                )
            });
            match send(view, &epoch, batch, cx).await {
                CloseOutcome::Closed => {}
                CloseOutcome::Refused => {
                    refused = true;
                    // The runtime keeps no more than it can restore.
                    recover &= !kept;
                    break;
                }
                CloseOutcome::Unconfirmed => return Err(UNREACHABLE),
            }
        }
        if !refused {
            return Ok(());
        }
        cx.background_executor().timer(REFUSED_PAUSE).await;
    }
    Err(Stop::Failed(
        "The panels changed while they were closing. Those still shown are open. Try again.",
    ))
}

/// Asks about each program and unsaved file that removing `panels` would end
/// and `answers` does not cover yet. Returns what may be lost.
async fn ask(
    view: &WeakEntity<WorkspaceCanvas>,
    epoch: &EpochId,
    panels: &[PanelId],
    answers: &mut BTreeMap<PanelId, String>,
    cx: &mut AsyncWindowContext,
) -> Result<BTreeMap<PanelId, Discard>, Stop> {
    if panels.is_empty() {
        return Ok(BTreeMap::new());
    }
    let (reply, prepared) = oneshot::channel();
    let sent = view.update(cx, |view, _| {
        view.requests
            .try_send(Request::PrepareClose {
                folder: view.folder.clone(),
                epoch: epoch.clone(),
                panels: panels.to_vec(),
                reply,
            })
            .is_ok()
    });
    if !matches!(sent, Ok(true)) {
        return Err(UNREACHABLE);
    }
    let blockers = match prepared.await {
        Ok(Ok(blockers)) => blockers,
        Ok(Err(reason)) => return Err(Stop::Failed(reason)),
        Err(_) => return Err(UNREACHABLE),
    };
    let reported: BTreeMap<_, _> = blockers
        .iter()
        .map(|blocker| (blocker.panel.clone(), blocker.stamp.clone()))
        .collect();
    for (panels, work, stamp) in questions(blockers, answers) {
        let panel = &panels[0];
        let answer = view
            .update_in(cx, |view, window, cx| match &work {
                ClosingWork::Program { name } => {
                    let (message, detail) = close_question(name.as_deref());
                    window.prompt(
                        PromptLevel::Critical,
                        &message,
                        Some(detail),
                        &["Close", "Cancel"],
                        cx,
                    )
                }
                ClosingWork::UnsavedFile => {
                    let (message, detail) = view.unsaved_question(panel);
                    window.prompt(
                        PromptLevel::Warning,
                        &message,
                        Some(&detail),
                        &["Save", "Don't Save", "Cancel"],
                        cx,
                    )
                }
            })
            .map_err(|_| Stop::Kept)?
            .await;
        match (&work, answer) {
            (ClosingWork::UnsavedFile, Ok(0)) => {
                if !save_before_close(view, panel, cx).await {
                    return Err(Stop::Kept);
                }
            }
            (ClosingWork::Program { .. }, Ok(0)) | (ClosingWork::UnsavedFile, Ok(1)) => {
                answers.extend(panels.into_iter().map(|panel| (panel, stamp.clone())));
            }
            _ => return Err(Stop::Kept),
        }
    }
    Ok(reported
        .into_iter()
        .filter(|(panel, stamp)| answers.get(panel) == Some(stamp))
        .map(|(panel, stamp)| (panel, Discard::Work(stamp)))
        .collect())
}

async fn send(
    view: &WeakEntity<WorkspaceCanvas>,
    epoch: &EpochId,
    batch: Batch,
    cx: &mut AsyncWindowContext,
) -> CloseOutcome {
    let (reply, outcome) = oneshot::channel();
    let sent = view.update(cx, |view, _| {
        view.requests
            .try_send(Request::ClosePanels {
                folder: view.folder.clone(),
                epoch: epoch.clone(),
                batch,
                reply,
            })
            .is_ok()
    });
    if !matches!(sent, Ok(true)) {
        return CloseOutcome::Unconfirmed;
    }
    outcome.await.unwrap_or(CloseOutcome::Unconfirmed)
}

#[cfg(test)]
mod tests;
