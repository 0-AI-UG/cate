//! Closing panels, the same on every path: a tab, a node, a selection, a
//! canvas, a detached window, the sidebar and a worktree (Electron
//! `client/host/close.ts`). It asks once for a bulk close, then about each
//! canvas, running program and unsaved file. Any Cancel keeps everything.
//! One removal then carries the answers, and the panels leave the view only
//! once the runtime accepted it.

use super::{
    WorkspaceCanvas,
    canvas_close::ask_canvas,
    detached::update_in_window,
    editor_close::save_before_close,
    terminal_close::{close_question, closes_recoverably, restart_question},
    worktree_tab_switch::{switch_operation, switch_question},
};
use crate::native_ui::{
    files::file_title,
    worker::{CloseOutcome, Request},
};
use cate_model::{
    Batch, CanvasId, CanvasItemId, CanvasThings, Discard, Document, EpochId, FilePath, Operation,
    Panel, PanelId, PanelKind, Placement, PlacementTarget, WindowId, WorktreeId,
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
    /// Panels of a canvas and items on it, as one step.
    Things {
        canvas: CanvasId,
        panels: Vec<PanelId>,
        items: Vec<CanvasItemId>,
        /// The person already chose to close them all.
        agreed: bool,
    },
}

impl Target {
    /// Its items that are still on their canvas.
    fn items(&self, document: &Document) -> Vec<Operation> {
        let Self::Things { canvas, items, .. } = self else {
            return Vec::new();
        };
        let Some(record) = document.canvases.get(canvas) else {
            return Vec::new();
        };
        let left = items.iter().filter(|id| record.has_item(id));
        let remove = left.map(|id| Operation::RemoveItem {
            canvas: canvas.clone(),
            item: id.clone(),
        });
        remove.collect()
    }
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
        Target::Panels(panels) | Target::Things { panels, .. } => panels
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
    if roots.is_empty() && !matches!(target, Target::Window(_)) && target.items(document).is_empty()
    {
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

/// The one edit that closes `removal`, so that one Undo brings all of it back.
/// A finished terminal on its own, or with only such panels in its window,
/// also gets its last screen back, unless the runtime refused to keep it
/// before (`recover`).
fn batch(
    document: &Document,
    target: &Target,
    removal: &Removal,
    moves: &Moves,
    discard: BTreeMap<PanelId, Discard>,
    finished: impl Fn(&PanelId) -> bool,
    recover: bool,
) -> Batch {
    let kind = |panel: &PanelId| document.panels.get(panel).map(|record| record.kind);
    let finished = |panel: &PanelId| kind(panel) == Some(PanelKind::Terminal) && finished(panel);
    let mut operations: Vec<_> = moves
        .iter()
        .filter(|(panel, _)| document.panels.contains_key(panel))
        .map(|(id, target)| Operation::MovePanel {
            id: id.clone(),
            target: target.clone(),
        })
        .collect();
    let items = target.items(document);
    let recover = recover && operations.is_empty() && items.is_empty() && discard.is_empty();
    match target {
        Target::Window(window) => {
            let window = window.clone();
            let terminals = removal
                .removed
                .iter()
                .filter(|panel| kind(panel) == Some(PanelKind::Terminal));
            let restorable = terminals.count() <= RECOVERABLE_TERMINALS
                && removal.removed.iter().all(|panel| {
                    matches!(kind(panel), Some(PanelKind::Surface | PanelKind::Canvas))
                        || finished(panel)
                });
            operations.push(if recover && restorable {
                Operation::CloseRecoverableWindow { window }
            } else {
                Operation::CloseWindow { window }
            });
        }
        Target::Panels(_) | Target::Things { .. } => match removal.roots.as_slice() {
            [id] if recover && finished(id) => {
                operations.push(Operation::CloseRecoverableTerminal { id: id.clone() });
            }
            roots => operations.extend(
                roots
                    .iter()
                    .map(|id| Operation::RemovePanel { id: id.clone() }),
            ),
        },
    }
    operations.extend(items);
    Batch {
        operations,
        discard,
    }
}

/// Electron `confirmBulkClose`: the question before closing several panels,
/// or a window with its panels.
fn bulk_question(target: &Target, removal: &Removal) -> Option<String> {
    match target {
        Target::Things { agreed: true, .. } => None,
        Target::Panels(panels) | Target::Things { panels, .. } => {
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

/// What ends the programs a question is about.
#[derive(Clone, Copy)]
enum Ending {
    Close,
    /// The terminal starts again in another checkout.
    Switch,
    /// The terminal starts again where it is.
    Restart,
}

impl Ending {
    /// The question, its detail and the button that goes ahead.
    fn question(self, program: Option<&str>) -> (String, &'static str, &'static str) {
        match self {
            Self::Close => {
                let (message, detail) = close_question(program);
                (message, detail, "Close")
            }
            Self::Switch => (
                switch_question(program),
                "The process running in this terminal will be terminated.",
                "Switch",
            ),
            Self::Restart => (
                restart_question(program),
                "This stops the running process.",
                "Restart",
            ),
        }
    }

    fn unconfirmed(self) -> &'static str {
        match self {
            Self::Close => "The workspace could not be reached, so the close was not confirmed.",
            Self::Switch => "The workspace could not be reached, so the switch was not confirmed.",
            Self::Restart => {
                "The workspace could not be reached, so the restart was not confirmed."
            }
        }
    }

    fn refused(self) -> &'static str {
        match self {
            Self::Close => "The workspace refused the close. The panel stays open.",
            Self::Switch => "The workspace refused the switch. The panel stays in its worktree.",
            Self::Restart => "The workspace refused the restart. The terminal is unchanged.",
        }
    }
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

    /// Takes nodes with their panels and items off a canvas as one step.
    /// `agreed`: the person already chose to close them all.
    pub(super) fn close_things(
        &mut self,
        canvas: CanvasId,
        things: CanvasThings,
        agreed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panels = self.document.panels_of_nodes(&canvas, &things.nodes);
        if things.items.is_empty() {
            return self.close(&panels, window, cx);
        }
        let target = Target::Things {
            canvas,
            panels,
            items: things.items.into_iter().collect(),
            agreed,
        };
        self.start_close(target, window, cx);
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
            // The window that asked is usually gone once it closed.
            let _ = view.update(cx, |view, cx| {
                view.closes.started.retain(|started| *started != target);
                cx.notify();
            });
            if let Err(stop) = stopped {
                let _ = cx.update(|window, cx| {
                    let what = match target {
                        Target::Window(_) => "Could not close this window",
                        Target::Panels(panels) if panels.len() > 1 => "Could not close the panels",
                        Target::Things { .. } => "Could not delete the selection",
                        Target::Panels(_) => "Could not close the panel",
                    };
                    stop.show(what, window, cx);
                });
            }
        })
        .detach();
    }

    /// Moves terminal or Review `panel` to checkout `target`, after asking
    /// about the program that ends with it. The runtime starts a terminal
    /// again there (Electron `switchPanelWorktree`).
    pub(super) fn switch_panel_worktree(
        &mut self,
        panel: &PanelId,
        target: Option<WorktreeId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panel = panel.clone();
        let turn = Arc::clone(&self.closes.turn);
        cx.spawn_in(window, async move |view, cx| {
            let _turn = turn.lock().await;
            let operation =
                |document: &Document| switch_operation(document, &panel, target.clone());
            if let Err(stop) = replace(&view, &panel, Ending::Switch, operation, cx).await {
                let _ = cx.update(|window, cx| {
                    stop.show("Could not switch the worktree", window, cx);
                });
            }
        })
        .detach();
    }

    /// Shows `path` in Files `panel` instead of the file it shows now, after
    /// asking about unsaved text there (Electron `EditorView` `openFiles`).
    pub(in crate::native_ui) fn open_file_in_panel(
        &mut self,
        panel: &PanelId,
        path: FilePath,
        line: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panel = panel.clone();
        let turn = Arc::clone(&self.closes.turn);
        cx.spawn_in(window, async move |view, cx| {
            let _turn = turn.lock().await;
            match change_file(&view, &panel, &path, cx).await {
                Ok(()) if line.is_some() => {
                    let _ = view.update(cx, |view, _| {
                        drop(view.requests.try_send(Request::RevealCanvasFile {
                            folder: view.folder.clone(),
                            panel,
                            path,
                            line,
                        }));
                    });
                }
                Ok(()) => {}
                Err(stop) => {
                    let _ = cx.update(|window, cx| {
                        stop.show("Could not switch files", window, cx);
                    });
                }
            }
        })
        .detach();
    }

    /// Starts terminal `panel` again as a fresh shell in its checkout, after
    /// asking about the program that ends with it. A panel replaced by its
    /// own record gets a new session.
    pub(super) fn restart_terminal(
        &mut self,
        panel: &PanelId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panel = panel.clone();
        let turn = Arc::clone(&self.closes.turn);
        cx.spawn_in(window, async move |view, cx| {
            let _turn = turn.lock().await;
            let operation = |document: &Document| {
                Some(Operation::ReplacePanel {
                    id: panel.clone(),
                    panel: document.panels.get(&panel)?.clone(),
                })
            };
            if let Err(stop) = replace(&view, &panel, Ending::Restart, operation, cx).await {
                let _ = cx.update(|window, cx| {
                    stop.show("Could not restart the terminal", window, cx);
                });
            }
        })
        .detach();
    }

    /// Asks about the programs and unsaved files of the panels bound to
    /// `worktree` before it is discarded. `None` means Cancel: the worktree
    /// stays, and a failure was already shown. Pass the map on to the removal
    /// unchanged, so that the runtime refuses when newer work turned up.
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
                Ok(epoch) => {
                    let mut answers = BTreeMap::new();
                    ask(&view, &epoch, &panels, Ending::Close, &mut answers, cx).await
                }
                Err(stop) => Err(stop),
            };
            if let Err(stop) = &asked {
                let _ = cx.update(|window, cx| {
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
        let answer = cx
            .update(|window, cx| {
                window.prompt(PromptLevel::Info, &question, None, &["OK", "Cancel"], cx)
            })
            .map_err(|_| Stop::Kept)?;
        if answer.await != Ok(0) {
            return Err(Stop::Kept);
        }
    }
    let chosen = match target {
        Target::Panels(panels) | Target::Things { panels, .. } => panels,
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
        let discard = ask(
            view,
            &epoch,
            &removal.removed,
            Ending::Close,
            &mut answers,
            cx,
        )
        .await?;
        // Panels that came or went while a question was open start over.
        if left(&moves, cx).as_ref() != Some(&removal) {
            continue;
        }
        let batch = view
            .update(cx, |view, _| {
                batch(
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
        let kept = batch.operations.iter().any(|operation| {
            matches!(
                operation,
                Operation::CloseRecoverableTerminal { .. }
                    | Operation::CloseRecoverableWindow { .. }
            )
        });
        match send(view, &epoch, batch, cx).await {
            CloseOutcome::Closed => return Ok(()),
            // The runtime keeps no more than it can restore.
            CloseOutcome::Refused => recover &= !kept,
            CloseOutcome::Unconfirmed => return Err(UNREACHABLE),
        }
        cx.background_executor().timer(REFUSED_PAUSE).await;
    }
    Err(Stop::Failed(
        "The panels changed while they were closing. Those still shown are open. Try again.",
    ))
}

/// Sends the edit that starts `panel` again, once the person let its work go.
async fn replace(
    view: &WeakEntity<WorkspaceCanvas>,
    panel: &PanelId,
    ending: Ending,
    operation: impl Fn(&Document) -> Option<Operation>,
    cx: &mut AsyncWindowContext,
) -> Result<(), Stop> {
    let mut answers = BTreeMap::new();
    for _ in 0..ROUNDS {
        let epoch = epoch(view, cx)?;
        let panels = std::slice::from_ref(panel);
        let discard = ask(view, &epoch, panels, ending, &mut answers, cx).await?;
        let operation = view
            .update(cx, |view, _| operation(&view.document))
            .map_err(|_| Stop::Kept)?;
        let Some(operation) = operation else {
            return Ok(());
        };
        // Only a replaced panel may lose work: its session starts again.
        let operations = match (
            operation,
            view.read_with(cx, |view, _| view.document.panels.get(panel).cloned()),
        ) {
            (Operation::SetPanelWorktree { id, worktree }, Ok(Some(record)))
                if !discard.is_empty() =>
            {
                vec![Operation::ReplacePanel {
                    id,
                    panel: Panel { worktree, ..record },
                }]
            }
            (operation, _) => vec![operation],
        };
        let batch = Batch {
            operations,
            discard,
        };
        match send(view, &epoch, batch, cx).await {
            CloseOutcome::Closed => return Ok(()),
            CloseOutcome::Refused => {}
            CloseOutcome::Unconfirmed => {
                return Err(Stop::Failed(ending.unconfirmed()));
            }
        }
        cx.background_executor().timer(REFUSED_PAUSE).await;
    }
    Err(Stop::Failed(ending.refused()))
}

async fn change_file(
    view: &WeakEntity<WorkspaceCanvas>,
    panel: &PanelId,
    path: &FilePath,
    cx: &mut AsyncWindowContext,
) -> Result<(), Stop> {
    let mut answers = BTreeMap::new();
    for _ in 0..ROUNDS {
        let epoch = epoch(view, cx)?;
        let record = |cx: &AsyncWindowContext| {
            view.read_with(cx, |view, _| view.document.panels.get(panel).cloned())
                .ok()
                .flatten()
                .filter(|record| record.kind == PanelKind::Editor)
                .ok_or(Stop::Kept)
        };
        let before = record(cx)?;
        if before.editor_file_path().as_ref() == Some(path) {
            return Ok(());
        }
        let panels = std::slice::from_ref(panel);
        let discard = ask(view, &epoch, panels, Ending::Close, &mut answers, cx).await?;
        // The answer was about the file shown then.
        let mut changed = record(cx)?;
        if changed.editor_file_path() != before.editor_file_path() {
            return Err(Stop::Kept);
        }
        changed.title = file_title(path).unwrap_or(changed.title);
        let value = serde_json::to_value(path).map_err(|_| Stop::Kept)?;
        changed.fields.insert("filePath".into(), value);
        let batch = Batch {
            operations: vec![Operation::ReplacePanel {
                id: panel.clone(),
                panel: changed,
            }],
            discard,
        };
        match send(view, &epoch, batch, cx).await {
            CloseOutcome::Closed => return Ok(()),
            CloseOutcome::Refused => {}
            CloseOutcome::Unconfirmed => {
                return Err(Stop::Failed(
                    "The workspace could not be reached, so the switch was not confirmed.",
                ));
            }
        }
        cx.background_executor().timer(REFUSED_PAUSE).await;
    }
    Err(Stop::Failed(
        "The file changed while it was closing. The panel still shows it. Try again.",
    ))
}

/// Asks about each program and unsaved file that removing `panels` would end
/// and `answers` does not cover yet. Returns what may be lost.
async fn ask(
    view: &WeakEntity<WorkspaceCanvas>,
    epoch: &EpochId,
    panels: &[PanelId],
    ending: Ending,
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
        let answer = update_in_window(view, cx, |view, window, cx| match &work {
            ClosingWork::Program { name } => {
                let (message, detail, go) = ending.question(name.as_deref());
                window.prompt(
                    PromptLevel::Critical,
                    &message,
                    Some(detail),
                    &[go, "Cancel"],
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
        .ok_or(Stop::Kept)?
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
