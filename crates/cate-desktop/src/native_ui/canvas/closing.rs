//! Closing panels, the same on every path: a tab, a node, a selection, a
//! canvas, a detached window, the sidebar and a worktree (Electron
//! `client/host/close.ts`). The panels of a canvas may first move to another
//! one; then one question covers everything that would be lost. Any Cancel and
//! any save that fails keeps everything. One removal carries the answer, and
//! the panels leave the view only once the runtime accepted it. It refuses
//! when work started behind the answer, and the person is told.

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
use cate_protocol::{CloseBlocker, ClosingAgent, ClosingWork};
use gpui_kit::{App, AsyncApp, AsyncWindowContext, Context, PromptLevel, Task, WeakEntity, Window};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};
use tokio::sync::oneshot;

/// How often a change is sent before it gives up: the runtime also refuses
/// while it reads the name of a program.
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

/// What closing panels would lose, for a question about more than them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::native_ui) struct Losses {
    /// "1 running program and 2 editors with unsaved edits".
    pub lost: Option<String>,
    /// Goes to the runtime unchanged, so that it refuses newer work.
    pub discard: BTreeMap<PanelId, Discard>,
}

impl Losses {
    fn of(blockers: Vec<CloseBlocker>) -> Self {
        Self {
            lost: (!blockers.is_empty()).then(|| describe(&blockers)),
            discard: blockers.into_iter().map(discarded).collect(),
        }
    }
}

fn discarded(CloseBlocker { panel, stamp, .. }: CloseBlocker) -> (PanelId, Discard) {
    (panel, Discard::Work(stamp))
}

/// "3 running programs and 1 editor with unsaved edits"
fn describe(blockers: &[CloseBlocker]) -> String {
    let programs = blockers
        .iter()
        .filter(|blocker| matches!(blocker.work, ClosingWork::Program { .. }))
        .count();
    let counts = [
        (programs, "running program", "running programs"),
        (
            blockers.len() - programs,
            "editor with unsaved edits",
            "editors with unsaved edits",
        ),
    ];
    let counts = counts
        .into_iter()
        .filter(|(count, _, _)| *count > 0)
        .map(|(count, one, many)| format!("{count} {}", if count == 1 { one } else { many }));
    counts.collect::<Vec<_>>().join(" and ")
}

/// What the person wants done with the work that closes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Answer {
    /// Save what can be saved, lose the rest.
    Save,
    Discard,
}

/// The buttons of a question. The one without an answer is Cancel, which
/// Escape picks.
type Buttons = &'static [(&'static str, Option<Answer>)];
const CLOSE: Buttons = &[("Close", Some(Answer::Discard)), ("Cancel", None)];

#[derive(Debug, PartialEq)]
struct Question {
    level: PromptLevel,
    message: String,
    detail: Option<String>,
    buttons: Buttons,
}

/// How a close is named, and whether it asks although nothing is lost.
fn close_message(document: &Document, target: &Target, removal: &Removal) -> (String, bool) {
    let panels = |count| match count {
        1 => "1 panel".to_owned(),
        count => format!("{count} panels"),
    };
    let count = removal.removed.len();
    let (container, held) = match target {
        Target::Window(_) => ("this window", count),
        Target::Panels(named) | Target::Things { panels: named, .. } => {
            // What was agreed to is not asked again.
            let asks = !matches!(target, Target::Things { agreed: true, .. });
            let mut named = named.iter().filter_map(|id| document.panels.get(id));
            let first = named.next();
            if named.next().is_some() || first.is_none_or(|panel| panel.canvas.is_none()) {
                return (format!("Close {}?", panels(count)), asks && count > 1);
            }
            ("this canvas", count - 1)
        }
    };
    match held {
        // An empty window goes at once, a canvas never does.
        0 => (
            format!("Close {container}?"),
            matches!(target, Target::Panels(_)),
        ),
        held => (format!("Close {container} and its {}?", panels(held)), true),
    }
}

/// The one question before a close that loses `blockers`.
fn work_question(message: String, blockers: &[CloseBlocker]) -> Question {
    const SAVE: Buttons = &[
        ("Save and Close", Some(Answer::Save)),
        ("Close Without Saving", Some(Answer::Discard)),
        ("Cancel", None),
    ];
    const PLAIN: Buttons = &[("OK", Some(Answer::Discard)), ("Cancel", None)];
    let saves = blockers
        .iter()
        .any(|blocker| blocker.work == ClosingWork::UnsavedFile);
    let (level, buttons) = match (blockers, saves) {
        ([], _) => (PromptLevel::Info, PLAIN),
        (_, true) => (PromptLevel::Warning, SAVE),
        // Enter alone must not end running work.
        (_, false) => (PromptLevel::Critical, CLOSE),
    };
    Question {
        level,
        message,
        detail: (!blockers.is_empty()).then(|| format!("Open work: {}.", describe(blockers))),
        buttons,
    }
}

/// Work of `now` that `agreed` does not cover.
fn newer(now: Vec<CloseBlocker>, agreed: &BTreeMap<PanelId, Discard>) -> Vec<CloseBlocker> {
    let covered = |blocker: &CloseBlocker| {
        agreed
            .get(&blocker.panel)
            .is_some_and(|answer| answer.covers(&blocker.stamp))
    };
    now.into_iter().filter(|work| !covered(work)).collect()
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
    /// The question about `program` in the terminal called `title`, its
    /// detail and its buttons.
    fn question(
        self,
        program: Option<&str>,
        agent: Option<&ClosingAgent>,
        title: &str,
    ) -> (String, Option<&'static str>, Buttons) {
        match self {
            Self::Close => {
                let (message, detail) = close_question(program);
                (message, Some(detail), CLOSE)
            }
            Self::Switch => (
                switch_question(program, agent, title),
                (!agent.is_some_and(|agent| agent.resumes))
                    .then_some("The process running in this terminal will be terminated."),
                &[("Switch", Some(Answer::Discard)), ("Cancel", None)],
            ),
            Self::Restart => (
                restart_question(program),
                Some("This stops the running process."),
                &[("Restart", Some(Answer::Discard)), ("Cancel", None)],
            ),
        }
    }

    fn unconfirmed(self) -> &'static str {
        match self {
            Self::Close => UNREACHABLE,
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

/// Why a close or a change of a panel ended without happening.
pub(super) enum Stop {
    /// The person cancelled, or what it was about is gone.
    Kept,
    Failed(String),
    /// It went to the runtime, whose answer never came.
    Unconfirmed,
}

impl Stop {
    fn show(self, what: &str, unconfirmed: &str, window: &mut Window, cx: &mut App) {
        let detail = match &self {
            Self::Kept => return,
            Self::Failed(reason) => reason,
            Self::Unconfirmed => unconfirmed,
        };
        drop(window.prompt(PromptLevel::Critical, what, Some(detail), &["OK"], cx));
    }

    /// A close says in one line that nothing went.
    fn show_close(self, window: &mut Window, cx: &mut App) {
        if let Self::Failed(reason) = &self {
            let message = format!("Nothing was closed. {reason}");
            drop(window.prompt(PromptLevel::Critical, &message, None, &["OK"], cx));
        } else {
            self.show(
                "The close was not confirmed",
                "The workspace could not be reached. Panels still shown are open.",
                window,
                cx,
            );
        }
    }
}

const UNREACHABLE: &str = "The workspace could not be reached.";

impl WorkspaceCanvas {
    /// Closes `panels` after asking once for everything that would be lost.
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
                let _ = cx.update(|window, cx| stop.show_close(window, cx));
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
                    let unconfirmed = Ending::Switch.unconfirmed();
                    stop.show("Could not switch the worktree", unconfirmed, window, cx);
                });
            }
        })
        .detach();
    }

    /// Moves the panels of an area into the worktree it was bound to, asking
    /// once about all that would lose work. Those stay on a no, the others
    /// move (Electron `switchPanelsWorktree`).
    pub(super) fn switch_area_panels(
        &mut self,
        panels: Vec<PanelId>,
        target: WorktreeId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if panels.is_empty() {
            return;
        }
        let turn = Arc::clone(&self.closes.turn);
        cx.spawn_in(window, async move |view, cx| {
            let _turn = turn.lock().await;
            if let Err(stop) = move_panels(&view, &panels, &target, cx).await {
                let _ = cx.update(|window, cx| {
                    let unconfirmed = Ending::Switch.unconfirmed();
                    stop.show("Could not switch the worktree", unconfirmed, window, cx);
                });
            }
        })
        .detach();
    }

    fn panel_title(&self, panel: &PanelId) -> String {
        let record = self.document.panels.get(panel);
        record.map_or_else(String::new, |record| record.title.clone())
    }

    /// Whether moving `panel` would leave its unsaved text behind: a draft
    /// travels with it.
    fn keeps_draft(&self, panel: &PanelId) -> bool {
        let file = self.document.panels.get(panel);
        let file = file.and_then(Panel::editor_file_path);
        matches!(file, Some(FilePath::Utf8(path)) if path.starts_with(".cate/tmp/"))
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
                        let unconfirmed = Ending::Switch.unconfirmed();
                        stop.show("Could not switch files", unconfirmed, window, cx);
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
                    let unconfirmed = Ending::Restart.unconfirmed();
                    stop.show("Could not restart the terminal", unconfirmed, window, cx);
                });
            }
        })
        .detach();
    }

    /// What the panels bound to `worktree` would lose with it, asking nobody:
    /// the question about the worktree names it (Electron `closeLosses`). The
    /// error says why it could not be read.
    pub(super) fn worktree_losses(
        &self,
        worktree: &WorktreeId,
        cx: &mut Context<Self>,
    ) -> Task<Result<Losses, String>> {
        let bound = self.document.panels.iter();
        let panels: Vec<PanelId> = bound
            .filter(|(_, record)| record.worktree.as_ref() == Some(worktree))
            .map(|(panel, _)| panel.clone())
            .collect();
        cx.spawn(async move |view, cx| {
            let lost = async {
                let epoch = epoch(&view, cx)?;
                losses(&view, &epoch, &panels, cx).await
            };
            match lost.await {
                Ok(blockers) => Ok(Losses::of(blockers)),
                Err(Stop::Failed(reason)) => Err(reason),
                Err(Stop::Kept | Stop::Unconfirmed) => Err(UNREACHABLE.into()),
            }
        })
    }
}

fn epoch(view: &WeakEntity<WorkspaceCanvas>, cx: &mut AsyncApp) -> Result<EpochId, Stop> {
    view.update(cx, |view, _| view.editable_epoch().cloned())
        .ok()
        .flatten()
        .ok_or_else(|| Stop::Failed("The workspace cannot change its layout right now.".into()))
}

async fn run(
    view: &WeakEntity<WorkspaceCanvas>,
    target: &Target,
    cx: &mut AsyncWindowContext,
) -> Result<(), Stop> {
    let left = |moves: &Moves, cx: &mut AsyncWindowContext| {
        view.update(cx, |view, _| removal(&view.document, target, moves))
            .ok()
            .flatten()
    };
    let asked = epoch(view, cx)?;
    let mut moves = Moves::new();
    let Some(first) = left(&moves, cx) else {
        return Ok(());
    };
    let (chosen, alone) = match target {
        Target::Panels(panels) | Target::Things { panels, .. } => (panels, panels.len() == 1),
        Target::Window(_) => (&first.roots, false),
    };
    // Already agreed to by the answer about its canvas.
    let mut sure = false;
    for panel in &first.roots {
        if let Some(moved) = ask_canvas(view, panel, chosen, cx).await? {
            moves.extend(moved);
            sure = alone;
        }
    }
    let Some(removal) = left(&moves, cx) else {
        return Ok(());
    };
    let blockers = losses(view, &asked, &removal.removed, cx).await?;
    let (message, asks) = view
        .read_with(cx, |view, _| {
            close_message(&view.document, target, &removal)
        })
        .map_err(|_| Stop::Kept)?;
    let answer = match blockers.as_slice() {
        [] if sure || !asks => Answer::Discard,
        [only] if sure || !asks => ask_own(view, only, Ending::Close, cx).await?,
        _ => ask(view, work_question(message, &blockers), cx).await?,
    };
    let agreed = settle(view, blockers, answer, cx).await?;
    let mut recover = true;
    for _ in 0..ROUNDS {
        let epoch = epoch(view, cx)?;
        let Some(removal) = left(&moves, cx) else {
            return Ok(());
        };
        let mut discard = agreed.clone();
        discard.retain(|panel, _| removal.removed.contains(panel));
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
            CloseOutcome::Unconfirmed => return Err(Stop::Unconfirmed),
        }
        cx.background_executor().timer(REFUSED_PAUSE).await;
        let Some(removal) = left(&moves, cx) else {
            return Ok(());
        };
        let started = newer(losses(view, &epoch, &removal.removed, cx).await?, &agreed);
        if !started.is_empty() {
            return Err(Stop::Failed(format!(
                "New work started meanwhile: {}.",
                describe(&started)
            )));
        }
    }
    Err(Stop::Failed(
        "The panels changed meanwhile. Try again.".into(),
    ))
}

/// The one question about the panels of `blockers` that change worktree.
fn move_question(blockers: &[CloseBlocker], only_title: &str) -> Question {
    const SWITCH: Buttons = &[("Switch", Some(Answer::Discard)), ("Cancel", None)];
    let unsaved = blockers
        .iter()
        .any(|blocker| blocker.work == ClosingWork::UnsavedFile);
    let resumes = blockers.iter().any(|blocker| {
        matches!(&blocker.work, ClosingWork::Program { agent: Some(agent), .. } if agent.resumes)
    });
    let note = match resumes && blockers.len() > 1 {
        true => " Interrupted agents continue their session in the other worktree.",
        false => "",
    };
    let message = match blockers {
        [
            CloseBlocker {
                work: ClosingWork::Program { name, agent },
                ..
            },
        ] => switch_question(name.as_deref(), agent.as_ref(), only_title),
        [_] => "Switch the worktree anyway?".into(),
        _ => format!("Switch these {} panels anyway?", blockers.len()),
    };
    Question {
        level: if unsaved {
            PromptLevel::Warning
        } else {
            PromptLevel::Critical
        },
        message,
        detail: Some(format!("Open work: {}.{note}", describe(blockers))),
        buttons: SWITCH,
    }
}

async fn move_panels(
    view: &WeakEntity<WorkspaceCanvas>,
    panels: &[PanelId],
    target: &WorktreeId,
    cx: &mut AsyncWindowContext,
) -> Result<(), Stop> {
    // None until it has asked.
    let mut agreed: Option<BTreeMap<PanelId, Discard>> = None;
    // Editors are moved by the runtime, once.
    let mut sent = BTreeSet::new();
    for _ in 0..ROUNDS {
        let epoch = epoch(view, cx)?;
        let left: Vec<PanelId> = view
            .read_with(cx, |view, _| {
                let left = panels.iter().filter(|panel| !sent.contains(*panel));
                let records = &view.document.panels;
                left.filter(|panel| {
                    let record = records.get(*panel);
                    record.is_some_and(|record| record.worktree.as_ref() != Some(target))
                })
                .cloned()
                .collect()
            })
            .map_err(|_| Stop::Kept)?;
        if left.is_empty() {
            return Ok(());
        }
        let mut blockers = losses(view, &epoch, &left, cx).await?;
        view.read_with(cx, |view, _| {
            blockers.retain(|blocker| !view.keeps_draft(&blocker.panel));
        })
        .map_err(|_| Stop::Kept)?;
        if agreed.is_none() && !blockers.is_empty() {
            // An agent at its prompt goes along without a question.
            let (quiet, asked): (Vec<_>, Vec<_>) = blockers.iter().cloned().partition(at_prompt);
            let mut yes: BTreeMap<_, _> = quiet.into_iter().map(discarded).collect();
            if let Some(first) = asked.first() {
                let title = view
                    .read_with(cx, |view, _| view.panel_title(&first.panel))
                    .map_err(|_| Stop::Kept)?;
                match ask(view, move_question(&asked, &title), cx).await {
                    Ok(_) => yes.extend(asked.into_iter().map(discarded)),
                    Err(Stop::Kept) => {}
                    Err(stop) => return Err(stop),
                }
            }
            agreed = Some(yes);
        }
        let discard = agreed.clone().unwrap_or_default();
        let stays: BTreeSet<_> = newer(blockers, &discard)
            .into_iter()
            .map(|blocker| blocker.panel)
            .collect();
        let window = cx.window_handle();
        let (operations, discard) = view
            .update(cx, |view, _| {
                let mut operations = Vec::new();
                let mut lost = BTreeMap::new();
                for panel in left.iter().filter(|panel| !stays.contains(*panel)) {
                    let Some(record) = view.document.panels.get(panel).cloned() else {
                        continue;
                    };
                    let worktree = Some(target.clone());
                    let work = discard.get(panel);
                    if record.kind == PanelKind::Editor {
                        sent.insert(panel.clone());
                        view.move_editor_to(panel.clone(), worktree, work.is_some(), window);
                    } else if let Some(work) = work {
                        lost.insert(panel.clone(), work.clone());
                        operations.push(Operation::ReplacePanel {
                            id: panel.clone(),
                            panel: Panel { worktree, ..record },
                        });
                    } else {
                        operations.push(Operation::SetPanelWorktree {
                            id: panel.clone(),
                            worktree,
                        });
                    }
                }
                (operations, lost)
            })
            .map_err(|_| Stop::Kept)?;
        if operations.is_empty() {
            return Ok(());
        }
        let batch = Batch {
            operations,
            discard,
        };
        match send(view, &epoch, batch, cx).await {
            CloseOutcome::Closed => return Ok(()),
            CloseOutcome::Refused => {}
            CloseOutcome::Unconfirmed => return Err(Stop::Unconfirmed),
        }
        cx.background_executor().timer(REFUSED_PAUSE).await;
    }
    Err(Stop::Failed(Ending::Switch.refused().into()))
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
        let discard = ask_about(view, &epoch, panel, ending, &mut answers, cx).await?;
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
            CloseOutcome::Unconfirmed => return Err(Stop::Unconfirmed),
        }
        cx.background_executor().timer(REFUSED_PAUSE).await;
    }
    Err(Stop::Failed(ending.refused().into()))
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
        let discard = ask_about(view, &epoch, panel, Ending::Close, &mut answers, cx).await?;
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
            CloseOutcome::Unconfirmed => return Err(Stop::Unconfirmed),
        }
        cx.background_executor().timer(REFUSED_PAUSE).await;
    }
    Err(Stop::Failed(
        "The file changed while it was closing. The panel still shows it. Try again.".into(),
    ))
}

/// What removing `panels` together would lose, one entry for each panel.
async fn losses(
    view: &WeakEntity<WorkspaceCanvas>,
    epoch: &EpochId,
    panels: &[PanelId],
    cx: &mut AsyncApp,
) -> Result<Vec<CloseBlocker>, Stop> {
    if panels.is_empty() {
        return Ok(Vec::new());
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
        return Err(Stop::Failed(UNREACHABLE.into()));
    }
    match prepared.await {
        Ok(Ok(blockers)) => Ok(blockers),
        Ok(Err(reason)) => Err(Stop::Failed(reason.into())),
        Err(_) => Err(Stop::Failed(UNREACHABLE.into())),
    }
}

async fn ask(
    view: &WeakEntity<WorkspaceCanvas>,
    question: Question,
    cx: &mut AsyncWindowContext,
) -> Result<Answer, Stop> {
    let labels: Vec<_> = question.buttons.iter().map(|(label, _)| *label).collect();
    let picked = update_in_window(view, cx, |_, window, cx| {
        window.prompt(
            question.level,
            &question.message,
            question.detail.as_deref(),
            &labels,
            cx,
        )
    })
    .ok_or(Stop::Kept)?
    .await;
    let answer = picked.ok().and_then(|index| question.buttons.get(index)?.1);
    answer.ok_or(Stop::Kept)
}

/// Whether the program is an agent waiting at its prompt.
fn at_prompt(blocker: &CloseBlocker) -> bool {
    matches!(
        &blocker.work,
        ClosingWork::Program {
            agent: Some(agent),
            ..
        } if agent.ready
    )
}

/// The question about one program or file, when nothing else is lost.
async fn ask_own(
    view: &WeakEntity<WorkspaceCanvas>,
    blocker: &CloseBlocker,
    ending: Ending,
    cx: &mut AsyncWindowContext,
) -> Result<Answer, Stop> {
    let question = match &blocker.work {
        ClosingWork::Program { name, agent } => {
            // Switching a terminal whose agent is at its prompt interrupts
            // nothing.
            if matches!(ending, Ending::Switch) && at_prompt(blocker) {
                return Ok(Answer::Discard);
            }
            let title = view
                .read_with(cx, |view, _| view.panel_title(&blocker.panel))
                .map_err(|_| Stop::Kept)?;
            let (message, detail, buttons) =
                ending.question(name.as_deref(), agent.as_ref(), &title);
            Question {
                level: PromptLevel::Critical,
                message,
                detail: detail.map(Into::into),
                buttons,
            }
        }
        ClosingWork::UnsavedFile => {
            let (message, detail) = view
                .read_with(cx, |view, _| view.unsaved_question(&blocker.panel))
                .map_err(|_| Stop::Kept)?;
            Question {
                level: PromptLevel::Warning,
                message,
                detail: Some(detail),
                buttons: &[
                    ("Save", Some(Answer::Save)),
                    ("Don't Save", Some(Answer::Discard)),
                    ("Cancel", None),
                ],
            }
        }
    };
    ask(view, question, cx).await
}

/// Saves what `answer` saves and returns what may be lost.
async fn settle(
    view: &WeakEntity<WorkspaceCanvas>,
    blockers: Vec<CloseBlocker>,
    answer: Answer,
    cx: &mut AsyncWindowContext,
) -> Result<BTreeMap<PanelId, Discard>, Stop> {
    let mut discard = BTreeMap::new();
    // Two Editors of one file have the same text, which saves once.
    let mut saved = BTreeSet::new();
    for blocker in blockers {
        if answer == Answer::Discard || blocker.work != ClosingWork::UnsavedFile {
            discard.extend([discarded(blocker)]);
        } else if saved.insert(blocker.stamp) {
            save_before_close(view, &blocker.panel, cx)
                .await
                .map_err(Stop::Failed)?;
        }
    }
    Ok(discard)
}

/// Asks about the work of the one panel that starts again or changes its
/// file, unless `answered` covers it already. Returns what may be lost.
async fn ask_about(
    view: &WeakEntity<WorkspaceCanvas>,
    epoch: &EpochId,
    panel: &PanelId,
    ending: Ending,
    answered: &mut BTreeMap<PanelId, Discard>,
    cx: &mut AsyncWindowContext,
) -> Result<BTreeMap<PanelId, Discard>, Stop> {
    let blockers = losses(view, epoch, std::slice::from_ref(panel), cx).await?;
    if blockers.is_empty() {
        return Ok(BTreeMap::new());
    }
    let started = newer(blockers, answered);
    if let Some(blocker) = started.first() {
        let answer = ask_own(view, blocker, ending, cx).await?;
        *answered = settle(view, started, answer, cx).await?;
    }
    Ok(answered.clone())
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
