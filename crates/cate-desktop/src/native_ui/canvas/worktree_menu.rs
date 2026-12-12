//! The canvas toolbar's Worktrees menu, ported from the legacy
//! `WorktreeToolbarMenu`: one row per ready checkout, primary first. A row
//! click selects that checkout and puts the canvas lens on it (Shift extends
//! the selection from the last clicked row; a second click clears both). Each
//! row has a color dot that opens the palette, its name (double-click renames
//! it in place), "base" on the primary, its status and open panels (see
//! `report`), buttons that start a panel there, also by dragging (see
//! `launch`), and "More actions". "Create new worktree…" below the rows opens
//! its form. Worktrees whose checkout is gone are listed last, and a folder
//! without a repository offers to create one (see `missing`). Rename and
//! recolor write the worktree's document record with a conditional
//! `CompareWorktree`, so a peer's newer edit wins. The primary checkout has no
//! record unless the runtime published one, and then it cannot be renamed or
//! recolored. Create, update, merge and discard go to the workspace's worktree
//! lifecycle session (see `lifecycle`).

use super::{
    WorkspaceCanvas,
    tools::SpawnKind,
    worktree_lens::LensSource,
    worktree_tint::{checkout_name, checkout_rows, is_root},
};
use crate::native_ui::{
    bind_button_action,
    design::{self, ActiveCateTheme, Glyph, ui_px},
    worker::Request,
    worktree_lifecycle::{WorktreeIntent, WorktreeLifecycleScreen},
};
use cate_model::{
    Document, Operation, PRIMARY_WORKTREE_COLOR, PanelId, WORKTREE_COLORS, Worktree, WorktreeId,
    WorktreeStatus,
};
use gpui_kit::{
    AnyElement, AnyWindowHandle, ClickEvent, Context, Div, Entity, FocusHandle, Hsla, KeyDownEvent,
    MouseButton, Role, Stateful, Subscription, Window,
    base::Selectable,
    component::{
        Icon, Sizable,
        button::{Button, ButtonVariants},
        input::{Input, InputEvent, InputState},
    },
    div,
    prelude::*,
};
use report::PullRequestItem;
use std::{collections::BTreeSet, sync::Arc};

mod create_form;
mod launch;
mod lifecycle;
mod missing;
mod report;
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
    /// The worktree whose palette is shown.
    recoloring: Option<WorktreeId>,
    /// The row whose "More actions" menu is open.
    more: Option<RowKey>,
    rename: Option<WorktreeRename>,
    create: Option<create_form::CreateForm>,
    /// A terminal tab's open Worktree switch list.
    pub tab_switch: Option<super::worktree_tab_switch::TabSwitchMenu>,
    /// The Editor move this window asked for last.
    pub editor_move: Option<super::worktree_tab_switch::EditorMove>,
    /// The open card, which keeps Tab and the arrow keys inside.
    pub focus: Option<FocusHandle>,
    /// The window the menu opened in.
    window: Option<AnyWindowHandle>,
    /// What had the keyboard before: the focused element and its terminal.
    before: Option<(Option<FocusHandle>, Option<PanelId>)>,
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
    /// How many panels of each launchable kind are bound to this checkout's
    /// record (legacy counts only bound panels, so unbound ones in the primary
    /// are not counted).
    pub open: Vec<(SpawnKind, usize)>,
}

/// The menu's rows: the checkouts a new terminal can start in, primary
/// first, each with its record, color and open terminal count.
pub(super) fn menu_rows(document: &Document, root: Option<&str>) -> Vec<MenuRow> {
    let root_record = root.and_then(|root| {
        document
            .worktrees
            .iter()
            .find(|(_, worktree)| is_root(&worktree.path, Some(root)))
            .map(|(id, _)| id.clone())
    });
    let removing = document
        .worktrees
        .iter()
        .filter(|(_, worktree)| worktree.status == WorktreeStatus::Removing)
        .map(|(id, worktree)| (Some(id.clone()), checkout_name(worktree)));
    checkout_rows(document, root)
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
            let open = launch::open_panels(document, record.as_ref());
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
                open,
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

/// The palette keys whose colors differ in the theme, in palette order
/// (legacy `worktreePalette`).
fn palette(resolve: impl Fn(&str) -> Option<Hsla>) -> Vec<(&'static str, Hsla)> {
    let mut seen: Vec<Hsla> = Vec::new();
    WORKTREE_COLORS
        .into_iter()
        .filter_map(|key| {
            let color = resolve(key)?;
            if seen.contains(&color) {
                return None;
            }
            seen.push(color);
            Some((key, color))
        })
        .collect()
}

impl WorktreeMenu {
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
    }

    /// Closing the menu drops its transient parts.
    fn close(&mut self) {
        self.recoloring = None;
        self.more = None;
        self.rename = None;
        self.create = None;
    }
}

impl WorkspaceCanvas {
    /// The open menu's card of checkout rows.
    pub(super) fn render_worktree_menu(
        &self,
        cx: &Context<Self>,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        let missing = self.missing_worktrees();
        let mut rows = menu_rows(&self.document, self.workspace_root());
        rows.retain(|row| {
            row.key
                .as_ref()
                .is_none_or(|id| missing.iter().all(|(gone, _)| gone != id))
        });
        let keys: Vec<RowKey> = rows.iter().map(|row| row.key.clone()).collect();
        let theme = &cx.cate().app;
        let muted = theme.text_muted;
        let heading = div()
            .px_2()
            .pt(ui_px(2.0))
            .pb_1()
            .text_xs()
            .text_color(muted)
            .child("Parallel work");
        let primary = rows.first().filter(|row| row.primary).map_or_else(
            || "the primary checkout".to_owned(),
            |row| row.label.clone(),
        );
        let notices = self.worktree_lifecycle_notices(cx);
        let card = self
            .card(cx)
            .id("canvas-worktree-menu")
            .role(Role::Menu)
            .aria_label("Worktrees")
            .occlude()
            .min_w(ui_px(256.0))
            .max_w(ui_px(320.0))
            .p_1()
            .flex()
            .flex_col()
            .children(notices);
        if self.dock_state.worktree_menu.lifecycle.reports.plain_folder {
            return card.child(self.plain_folder_notice(cx));
        }
        if let Some(form) = self.render_worktree_create(cx) {
            return card.child(form);
        }
        let items: Vec<AnyElement> = rows
            .iter()
            .enumerate()
            .map(|(index, row)| self.worktree_row(index, row.clone(), &rows, &keys, &primary, cx))
            .collect();
        card.child(heading)
            .children(items)
            .child(div().my_1().mx_2().h(ui_px(1.0)).bg(theme.border_subtle))
            .child(self.create_worktree_button(cx))
            .children(self.missing_worktree_list(&missing, cx))
    }

    fn worktree_row(
        &self,
        index: usize,
        row: MenuRow,
        rows: &[MenuRow],
        keys: &[RowKey],
        primary: &str,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = &cx.cate().app;
        let (text, muted, hover, border) = (
            theme.text_primary,
            theme.text_muted,
            theme.hover,
            theme.border_subtle,
        );
        let ring = theme.border_focus;
        let color = cx.cate().worktree_color(&row.color).unwrap_or(muted);
        let menu = &self.dock_state.worktree_menu;
        let selected = menu.is_selected(&row.key);
        let renaming = menu
            .rename
            .as_ref()
            .filter(|rename| Some(&rename.id) == row.record.as_ref());
        let recoloring = row.record.is_some() && menu.recoloring == row.record;
        let more_open = menu.more.as_ref() == Some(&row.key);
        let busy = row.removing || menu.busy(&row.key);

        let dot = {
            let record = row.record.clone();
            div()
                .id(format!("canvas-worktree-color-{index}"))
                .role(Role::Button)
                .aria_label("Change color")
                .when(record.is_some(), |dot| reachable(dot, ring))
                .flex_none()
                .size(ui_px(14.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .when(record.is_some(), |dot| dot.cursor_pointer())
                .child(div().size(ui_px(8.0)).rounded_full().bg(color))
                .on_click(cx.listener(move |view, _, _, cx| {
                    cx.stop_propagation();
                    let menu = &mut view.dock_state.worktree_menu;
                    if record.is_some() {
                        menu.recoloring = if menu.recoloring == record {
                            None
                        } else {
                            record.clone()
                        };
                        cx.notify();
                    }
                }))
        };
        let name: AnyElement = match renaming {
            Some(rename) => div()
                .flex_1()
                .min_w_0()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .capture_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        view.dock_state.worktree_menu.rename = None;
                        view.focus_worktree_menu(window, cx);
                        cx.stop_propagation();
                        cx.notify();
                    }
                }))
                .child(
                    Input::new(&rename.input)
                        .xsmall()
                        .aria_label("Worktree name"),
                )
                .into_any_element(),
            None => {
                let record = row.record.clone();
                let seed = row.label.clone();
                div()
                    .id(format!("canvas-worktree-name-{index}"))
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(text)
                    .child(row.name.clone())
                    .on_click(cx.listener(move |view, event: &ClickEvent, window, cx| {
                        if event.click_count() == 2
                            && !event.modifiers().shift
                            && let Some(id) = record.clone()
                        {
                            cx.stop_propagation();
                            view.begin_worktree_rename(id, seed.clone(), window, cx);
                        }
                    }))
                    .into_any_element()
            }
        };
        let more = {
            let key = row.key.clone();
            bind_button_action(
                Button::new(format!("canvas-worktree-more-{index}"))
                    .ghost()
                    .xsmall()
                    .icon(Icon::default().path("icons/ellipsis.svg"))
                    .tooltip("More actions")
                    .accessibility_label("More actions")
                    .selected(more_open),
                cx,
                move |view, _, cx| {
                    cx.stop_propagation();
                    let menu = &mut view.dock_state.worktree_menu;
                    menu.more = if menu.more.as_ref() == Some(&key) {
                        None
                    } else {
                        Some(key.clone())
                    };
                    cx.notify();
                },
            )
        };
        let line = div()
            .flex()
            .items_center()
            .gap(ui_px(6.0))
            .child(dot)
            .child(name)
            .when(row.primary && renaming.is_none(), |line| {
                line.child(div().flex_none().text_color(muted).child("base"))
            })
            .when(selected && renaming.is_none(), |line| {
                line.child(design::icon(Glyph::Check).size(ui_px(11.0)))
            })
            .when(busy, |line| {
                line.child(div().flex_none().text_color(muted).child("Working…"))
            })
            .when(renaming.is_none() && !busy, |line| {
                line.children(self.launch_buttons(index, &row, cx))
                    .child(more)
            });
        let report = renaming
            .is_none()
            .then(|| self.render_row_report(index, &row, primary, cx))
            .flatten();
        let swatches = recoloring.then(|| {
            let record = row.record.clone().expect("recoloring rows have a record");
            let current = row.color.clone();
            let resolve = |key: &str| cx.cate().worktree_color(key);
            let options = palette(resolve);
            div()
                .flex()
                .flex_wrap()
                .gap(ui_px(6.0))
                .pl(ui_px(20.0))
                .pt_1()
                .children(options.into_iter().map(|(key, swatch)| {
                    let record = record.clone();
                    div()
                        .id(format!("canvas-worktree-swatch-{index}-{key}"))
                        .role(Role::Button)
                        .aria_label(key)
                        .map(|swatch| reachable(swatch, ring))
                        .size(ui_px(14.0))
                        .rounded_full()
                        .cursor_pointer()
                        .bg(swatch)
                        .when(key == current, |dot| dot.border_2().border_color(text))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            cx.stop_propagation();
                            view.dock_state.worktree_menu.recoloring = None;
                            view.focus_worktree_menu(window, cx);
                            if let Some(operation) = recolor(&view.document, &record, key) {
                                view.send_worktree_edit(operation);
                            }
                            cx.notify();
                        }))
                }))
        });
        let actions = more_open.then(|| self.worktree_row_actions(index, &row, rows, primary, cx));
        let key = row.key.clone();
        let pointed = row.key.clone();
        let keys = keys.to_vec();
        div()
            .id(format!("canvas-worktree-row-{index}"))
            .role(Role::ListItem)
            .aria_label(row.name.clone())
            .aria_selected(selected)
            .map(|row| reachable(row, ring))
            .px(ui_px(6.0))
            .py_1()
            .rounded_md()
            .text_xs()
            .cursor_pointer()
            .hover(move |row| row.bg(hover))
            .when(selected, |item| item.bg(color.opacity(0.16)))
            .when(more_open, |item| item.border_1().border_color(border))
            .child(line)
            .children(report)
            .children(swatches)
            .children(actions)
            .on_hover(cx.listener(move |view, hovered: &bool, _, cx| {
                view.hover_checkout(LensSource::MenuRow, pointed.clone(), *hovered, cx);
            }))
            .on_click(cx.listener(move |view, event: &ClickEvent, _, cx| {
                let extend = event.modifiers().shift;
                let menu = &mut view.dock_state.worktree_menu;
                menu.select(&keys, key.clone(), extend);
                if !extend {
                    let focused = menu.is_selected(&key).then(|| key.clone());
                    view.focus_checkout(focused);
                }
                cx.notify();
            }))
            .into_any_element()
    }

    /// A row's "More actions" list (legacy `runWorktreeContextMenu`):
    /// Publish branch and the pull request, then Update from and Merge into
    /// the primary for a linked worktree, then
    /// Rename… and Change color…, then Discard for a linked worktree.
    fn worktree_row_actions(
        &self,
        index: usize,
        row: &MenuRow,
        rows: &[MenuRow],
        primary: &str,
        cx: &Context<Self>,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        let theme = &cx.cate().app;
        let (text, hover, border) = (theme.text_primary, theme.hover, theme.border_subtle);
        let ring = theme.border_focus;
        let item = |id: String, label: String| {
            reachable(div().id(id), ring)
                .role(Role::MenuItem)
                .aria_label(label.clone())
                .h(ui_px(24.0))
                .px_2()
                .flex()
                .items_center()
                .rounded_md()
                .text_color(text)
                .cursor_pointer()
                .hover(move |item| item.bg(hover))
                .child(label)
        };
        let separator = || div().my_1().h(ui_px(1.0)).bg(border);
        let mut list = div()
            .id(format!("canvas-worktree-actions-{index}"))
            .role(Role::Menu)
            .aria_label("Worktree Actions")
            .mt_1()
            .flex()
            .flex_col();
        let publish = row.key.clone();
        let pull = PullRequestItem::of(row, &self.document, self.row_pull_request(row));
        list = list
            .child(
                item(
                    format!("canvas-worktree-publish-{index}"),
                    "Publish branch".into(),
                )
                .on_click(cx.listener(move |view, _, window, cx| {
                    cx.stop_propagation();
                    view.close_row_actions(window, cx);
                    view.send_worktree_intent(WorktreeIntent::Publish(publish.clone()));
                    cx.notify();
                })),
            )
            .child(
                item(
                    format!("canvas-worktree-pull-request-item-{index}"),
                    pull.label().into(),
                )
                .on_click(cx.listener(move |view, _, window, cx| {
                    cx.stop_propagation();
                    view.close_row_actions(window, cx);
                    view.run_pull_request_item(&pull, cx);
                    cx.notify();
                })),
            );
        if let Some(id) = row.key.clone() {
            let merge = id.clone();
            list = list
                .child(
                    item(
                        format!("canvas-worktree-update-{index}"),
                        format!("Update from {primary}"),
                    )
                    .on_click(cx.listener(move |view, _, window, cx| {
                        cx.stop_propagation();
                        view.close_row_actions(window, cx);
                        view.send_worktree_intent(WorktreeIntent::Update(id.clone()));
                        cx.notify();
                    })),
                )
                .child(
                    item(
                        format!("canvas-worktree-merge-{index}"),
                        format!("Merge into {primary}"),
                    )
                    .on_click(cx.listener(move |view, _, window, cx| {
                        cx.stop_propagation();
                        view.close_row_actions(window, cx);
                        view.send_worktree_intent(WorktreeIntent::PrepareMerge(merge.clone()));
                        cx.notify();
                    })),
                );
        }
        if let Some(record) = row.record.clone() {
            let seed = row.label.clone();
            let rename_record = record.clone();
            list = list
                .child(separator())
                .child(
                    item(format!("canvas-worktree-rename-{index}"), "Rename…".into()).on_click(
                        cx.listener(move |view, _, window, cx| {
                            cx.stop_propagation();
                            view.close_row_actions(window, cx);
                            view.begin_worktree_rename(
                                rename_record.clone(),
                                seed.clone(),
                                window,
                                cx,
                            );
                        }),
                    ),
                )
                .child(
                    item(
                        format!("canvas-worktree-recolor-{index}"),
                        "Change color…".into(),
                    )
                    .on_click(cx.listener(move |view, _, window, cx| {
                        cx.stop_propagation();
                        view.close_row_actions(window, cx);
                        view.dock_state.worktree_menu.recoloring = Some(record.clone());
                        cx.notify();
                    })),
                );
        }
        let targets = lifecycle::discard_targets(&self.dock_state.worktree_menu, rows, row);
        if !targets.is_empty() {
            list = list.child(separator()).child(
                item(
                    format!("canvas-worktree-discard-{index}"),
                    lifecycle::discard_label(targets.len()),
                )
                .on_click(cx.listener(move |view, _, window, cx| {
                    cx.stop_propagation();
                    view.close_row_actions(window, cx);
                    view.send_worktree_intent(WorktreeIntent::PrepareDiscard(targets.clone()));
                    cx.notify();
                })),
            );
        }
        list
    }

    /// A picked row of "More actions" takes the list along.
    fn close_row_actions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dock_state.worktree_menu.more = None;
        self.focus_worktree_menu(window, cx);
    }

    fn begin_worktree_rename(
        &mut self,
        id: WorktreeId,
        seed: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editable_epoch().is_none() {
            return;
        }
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

    /// Opens or closes the toolbar's Worktrees menu. The keyboard goes along.
    pub(super) fn toggle_worktree_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dock_state.toolbar_worktrees {
            return self.close_worktree_menu(window, cx);
        }
        let focused = self.focused_checkout();
        let before = (window.focused(cx), self.terminal_focus.clone());
        self.report_terminal_focus(false);
        self.terminal_focus = None;
        let menu = &mut self.dock_state.worktree_menu;
        menu.open(focused);
        menu.before = Some(before);
        menu.window = Some(window.window_handle());
        menu.focus.get_or_insert_with(|| cx.focus_handle());
        self.dock_state.toolbar_worktrees = true;
        self.focus_worktree_menu(window, cx);
        self.load_worktree_reports();
    }

    pub(super) fn close_worktree_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let menu = &mut self.dock_state.worktree_menu;
        let has_keyboard = window.focused(cx).is_none()
            || menu
                .focus
                .as_ref()
                .is_some_and(|focus| focus.contains_focused(window, cx));
        if let Some((focused, terminal)) = menu.before.take()
            && has_keyboard
        {
            self.terminal_focus = terminal.filter(|panel| self.document.panels.contains_key(panel));
            focused
                .unwrap_or_else(|| self.focus.clone())
                .focus(window, cx);
        }
        self.dock_state.toolbar_worktrees = false;
        self.dock_state.worktree_menu.close();
    }

    /// Gives the keyboard to the menu, also when the pressed control is gone.
    fn focus_worktree_menu(&self, window: &mut Window, cx: &mut Context<Self>) {
        let menu = &self.dock_state.worktree_menu;
        match menu.focus.as_ref() {
            Some(focus) if self.dock_state.toolbar_worktrees => focus.focus(window, cx),
            _ => self.focus.focus(window, cx),
        }
    }

    /// The arrows move between the controls as Tab does, and stop at the ends.
    /// Escape closes what is open in a row, then the menu. A text field keeps
    /// its own keys.
    pub(super) fn worktree_menu_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let menu = &mut self.dock_state.worktree_menu;
        if event.keystroke.modifiers.modified() || menu.create.is_some() || menu.rename.is_some() {
            return;
        }
        match event.keystroke.key.as_str() {
            "escape" if menu.more.take().is_some() | menu.recoloring.take().is_some() => {
                self.focus_worktree_menu(window, cx);
            }
            "escape" => self.close_worktree_menu(window, cx),
            key @ ("up" | "down") => {
                let before = window.focused(cx);
                if key == "down" {
                    window.focus_next(cx);
                } else {
                    window.focus_prev(cx);
                }
                let card = menu.focus.as_ref();
                if !card.is_some_and(|card| card.contains_focused(window, cx))
                    && let Some(before) = before
                {
                    before.focus(window, cx);
                }
            }
            // The canvas has its own meaning for a plain key.
            _ => {}
        }
        cx.stop_propagation();
        cx.notify();
    }
}

/// Puts a control that is not a button in the Tab order. Return and Space
/// press it.
fn reachable(control: Stateful<Div>, ring: Hsla) -> Stateful<Div> {
    control
        .tab_index(0)
        .focus_visible(move |style| style.border_1().border_color(ring))
}
