//! The canvas toolbar's Worktrees menu, ported from the Electron
//! `WorktreeToolbarMenu`: one line per checkout, primary first, with the one
//! fact that matters about its work (see `list` and `report`). A pick selects
//! that checkout and puts the canvas lens on it (Shift extends the selection
//! from the last clicked row; a second click clears both). The active row has
//! buttons that start a panel there, also by dragging (see `launch`), and the
//! menu with everything else (see `row_menu`). Below the rows: merged
//! worktrees to clean up, a new one (see `create_form`), and those whose
//! checkout is gone (see `missing`); a folder without a repository offers to
//! create one. Rename and recolor write the worktree's document record with a
//! conditional `CompareWorktree`, so a peer's newer edit wins. The rest goes
//! to the workspace's worktree lifecycle session (see `lifecycle`).

use super::{WorkspaceCanvas, flyouts::Flyout, worktree_tint::checkout_rows};
use crate::native_ui::{
    design::ListNav,
    worker::Request,
    worktree_lifecycle::{Fetch, WorktreeLifecycleScreen},
};
use cate_client::{branch_at, worktree_name};
use cate_model::is_workspace_folder;
use cate_model::{
    Document, Operation, PRIMARY_WORKTREE_COLOR, PanelId, Worktree, WorktreeId, WorktreeStatus,
};
use cate_protocol::repository_rpc::Checkouts;
use gpui_kit::{
    AnyWindowHandle, Context, Entity, FocusHandle, Subscription, Window,
    component::input::{InputEvent, InputState},
    prelude::*,
};
use std::{collections::BTreeSet, sync::Arc};

mod create_form;
mod launch;
mod lifecycle;
mod list;
mod missing;
mod report;
mod row_menu;
#[cfg(test)]
mod tests;

/// A checkout row's identity: its worktree, or `None` for the primary.
pub(super) type RowKey = Option<WorktreeId>;

/// Client-only state of the open menu.
#[derive(Default)]
pub(super) struct WorktreeMenu {
    selected: BTreeSet<RowKey>,
    /// The row a Shift-click extends from.
    anchor: Option<RowKey>,
    /// The row the pointer or the keys are on.
    nav: ListNav,
    /// Merged worktrees are listed one by one.
    merged_shown: bool,
    rename: Option<WorktreeRename>,
    create: Option<create_form::CreateForm>,
    /// The Editor move this window asked for last.
    pub editor_moves: Vec<super::worktree_tab_switch::EditorMove>,
    /// The open card, which keeps Tab and the arrow keys inside.
    pub focus: Option<FocusHandle>,
    /// The window the menu opened in.
    window: Option<AnyWindowHandle>,
    /// What had the keyboard before: the focused element and its terminal.
    before: Option<(Option<FocusHandle>, Option<PanelId>)>,
    /// Where to ask what this window waits for the session to ask.
    question: Option<AnyWindowHandle>,
    /// Panels of worktrees that are about to go still ask.
    asking: bool,
    /// The workspace's worktree lifecycle session, as last published.
    lifecycle: Arc<WorktreeLifecycleScreen>,
}

/// A worktree label edited in place; Enter or leaving the field commits it,
/// Escape cancels.
struct WorktreeRename {
    id: WorktreeId,
    input: Entity<InputState>,
    seed: String,
    _events: Subscription,
}

/// One checkout as the menu shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct MenuRow {
    pub key: RowKey,
    /// The document record a rename or recolor writes.
    pub record: Option<WorktreeId>,
    /// The visible name; the primary's ends in " (primary)".
    pub name: String,
    /// The label a rename starts from.
    pub label: String,
    pub primary: bool,
    /// Git is removing it: the row stays, and offers nothing.
    pub removing: bool,
    pub color: String,
    pub path: String,
    pub branch: Option<String>,
    /// It was made from one, so a new one is never offered.
    pub from_pull_request: bool,
}

/// The menu's rows: the checkouts a new terminal can start in, primary
/// first, then those that are being removed.
pub(super) fn menu_rows(document: &Document, root: Option<&str>, git: &Checkouts) -> Vec<MenuRow> {
    let root_record = root.and_then(|root| {
        document
            .worktrees
            .iter()
            .find(|(_, worktree)| is_workspace_folder(&worktree.path, Some(root)))
            .map(|(id, _)| id.clone())
    });
    let removing = document
        .worktrees
        .iter()
        .filter(|(_, worktree)| worktree.status == WorktreeStatus::Removing)
        .map(|(id, worktree)| (Some(id.clone()), worktree_name(worktree, git)));
    checkout_rows(document, root, git)
        .into_iter()
        .chain(removing)
        .map(|(key, name)| {
            let primary = key.is_none();
            let record = key.clone().or_else(|| root_record.clone());
            let worktree = record.as_ref().and_then(|id| document.worktrees.get(id));
            let label = name
                .strip_suffix(" (primary)")
                .filter(|_| primary)
                .unwrap_or(&name)
                .to_owned();
            let path = worktree.map_or(root.unwrap_or_default(), |worktree| &worktree.path);
            MenuRow {
                color: worktree.map_or_else(
                    || PRIMARY_WORKTREE_COLOR.to_owned(),
                    |worktree| worktree.color.clone(),
                ),
                key,
                record,
                name,
                label,
                primary,
                removing: worktree
                    .is_some_and(|worktree| worktree.status == WorktreeStatus::Removing),
                branch: branch_at(git, path).map(str::to_owned),
                from_pull_request: worktree.is_some_and(|worktree| worktree.pr_number.is_some()),
                path: path.to_owned(),
            }
        })
        .collect()
}

/// The edit renaming worktree `id` from `seed` to `label` (trimmed; empty
/// drops the label), or none when nothing changes.
pub(super) fn relabel(
    document: &Document,
    id: &WorktreeId,
    seed: &str,
    label: &str,
) -> Option<Operation> {
    let label = label.trim();
    if label == seed {
        return None;
    }
    let current = document.worktrees.get(id)?;
    let label = (!label.is_empty()).then(|| label.to_owned());
    (current.label != label).then(|| {
        compare(
            id,
            current,
            Worktree {
                label,
                ..current.clone()
            },
        )
    })
}

/// The edit giving worktree `id` the palette `color`, or none when it has
/// it already.
pub(super) fn recolor(document: &Document, id: &WorktreeId, color: &str) -> Option<Operation> {
    let current = document.worktrees.get(id)?;
    (current.color != color).then(|| {
        compare(
            id,
            current,
            Worktree {
                color: color.to_owned(),
                ..current.clone()
            },
        )
    })
}

fn compare(id: &WorktreeId, current: &Worktree, replacement: Worktree) -> Operation {
    Operation::CompareWorktree {
        id: id.clone(),
        expected: Box::new(current.clone()),
        replacement: Box::new(replacement),
    }
}

impl WorktreeMenu {
    /// Where the checkouts are and what they are on.
    pub(super) fn checkouts(&self) -> &Checkouts {
        &self.lifecycle.checkouts
    }

    /// A row click (legacy `selectWorktree`): Shift adds the rows from the
    /// anchor through `key`; otherwise `key` alone is selected, or nothing
    /// when it was the only selected row.
    pub(super) fn select(&mut self, rows: &[RowKey], key: RowKey, extend: bool) {
        if extend {
            let end = rows.iter().position(|row| *row == key);
            let anchor = self
                .anchor
                .as_ref()
                .and_then(|anchor| rows.iter().position(|row| row == anchor));
            if let Some(end) = end {
                let start = anchor.map_or(end, |anchor| anchor.min(end));
                let stop = anchor.map_or(end, |anchor| anchor.max(end));
                self.selected.extend(rows[start..=stop].iter().cloned());
            }
            if anchor.is_none() {
                self.anchor = Some(key);
            }
        } else {
            let only = self.selected.len() == 1 && self.selected.contains(&key);
            self.selected.clear();
            if only {
                self.anchor = None;
            } else {
                self.selected.insert(key.clone());
                self.anchor = Some(key);
            }
        }
    }

    pub(super) fn is_selected(&self, key: &RowKey) -> bool {
        self.selected.contains(key)
    }

    /// The menu opens with the focused checkout as its selection.
    fn open(&mut self, focused: Option<RowKey>) {
        self.selected = focused.iter().cloned().collect();
        self.anchor = focused;
        self.nav = ListNav::default();
    }

    /// Closing the menu drops its transient parts.
    fn close(&mut self) {
        self.rename = None;
        self.create = None;
        self.merged_shown = false;
    }
}

impl WorkspaceCanvas {
    fn begin_worktree_rename(
        &mut self,
        row: &MenuRow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editable_epoch().is_none() {
            return;
        }
        let Some(id) = row.record.clone() else {
            return self.worktree_not_recorded();
        };
        let seed = row.label.clone();
        let input = cx.new(|cx| InputState::new(window, cx).default_value(seed.clone()));
        let events = cx.subscribe_in(&input, window, |view, input, event, window, cx| {
            if view
                .dock_state
                .worktree_menu
                .rename
                .as_ref()
                .is_some_and(|rename| &rename.input == input)
                && matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur)
            {
                view.commit_worktree_rename(window, cx);
            }
        });
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        self.terminal_focus = None;
        self.dock_state.worktree_menu.rename = Some(WorktreeRename {
            id,
            input,
            seed,
            _events: events,
        });
        cx.notify();
    }

    fn commit_worktree_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(rename) = self.dock_state.worktree_menu.rename.take() else {
            return;
        };
        let label = rename.input.read(cx).value().to_string();
        if let Some(operation) = relabel(&self.document, &rename.id, &rename.seed, &label) {
            self.send_worktree_edit(operation);
        }
        self.focus_worktree_menu(window, cx);
        cx.notify();
    }

    fn send_worktree_edit(&mut self, operation: Operation) {
        let Some(epoch) = self.editable_epoch().cloned() else {
            return;
        };
        self.layout_send_failed = self
            .requests
            .try_send(Request::DockLayout {
                folder: self.folder.clone(),
                epoch,
                operation: Box::new(operation),
            })
            .is_err();
    }

    /// The key of the Worktrees menu opens and closes it.
    pub(super) fn toggle_worktree_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.worktrees_open() {
            return self.close_flyout(window, cx);
        }
        self.open_flyout(Flyout::Worktrees, window, cx);
    }

    /// The menu opened, and gets the keyboard like every menu.
    pub(super) fn worktrees_shown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focused = self.focused_checkout();
        let menu = &mut self.dock_state.worktree_menu;
        menu.open(focused);
        menu.before = Some((window.focused(cx), self.terminal_focus.clone()));
        menu.window = Some(window.window_handle());
        menu.focus.get_or_insert_with(|| cx.focus_handle());
        self.focus_worktree_menu(window, cx);
        self.load_worktree_reports(Fetch::IfOld);
        self.resume_worktree_question(window, cx);
    }

    pub(super) fn worktrees_hidden(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let has_keyboard = window.focused(cx).is_none() || self.worktrees_have_keyboard(window, cx);
        if let Some((focused, terminal)) = self.dock_state.worktree_menu.before.take()
            && has_keyboard
        {
            self.terminal_focus = terminal.filter(|panel| self.document.panels.contains_key(panel));
            focused
                .unwrap_or_else(|| self.focus.clone())
                .focus(window, cx);
        }
        self.dock_state.worktree_menu.close();
    }

    pub(super) fn worktrees_have_keyboard(&self, window: &Window, cx: &Context<Self>) -> bool {
        let card = self.dock_state.worktree_menu.focus.as_ref();
        card.is_some_and(|card| card.contains_focused(window, cx))
    }

    /// A field being typed in keeps the menu open.
    pub(super) fn typing_in_worktrees(&self, window: &Window, cx: &Context<Self>) -> bool {
        let menu = &self.dock_state.worktree_menu;
        (menu.create.is_some() || menu.rename.is_some()) && self.worktrees_have_keyboard(window, cx)
    }

    /// The form of a new worktree has the menu to itself.
    pub(super) fn creates_worktree(&self) -> bool {
        self.dock_state.worktree_menu.create.is_some()
    }

    /// A question waits for its answer in the menu.
    pub(super) fn worktrees_ask(&self) -> bool {
        let menu = &self.dock_state.worktree_menu;
        // Also before the session has answered, so the card stays for it.
        menu.question.is_some()
            || menu.asking
            || menu.lifecycle.discarding
            || menu.lifecycle.confirmation.is_some()
    }

    /// Gives the keyboard to the menu, also when the pressed control is gone.
    fn focus_worktree_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self.dock_state.worktree_menu.focus.clone();
        match focus.filter(|_| self.worktrees_open()) {
            Some(focus) => {
                self.report_terminal_focus(false);
                self.terminal_focus = None;
                focus.focus(window, cx);
            }
            None => self.focus.focus(window, cx),
        }
    }
}
