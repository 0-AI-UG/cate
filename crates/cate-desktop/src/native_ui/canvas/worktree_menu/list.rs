//! The card of the Worktrees menu and its lines (Electron `WorktreeList` and
//! `WorktreeRow`). The list has the keys of every menu; its last row is "New
//! worktree…".

use super::{
    super::{WorkspaceCanvas, flyouts::Flyout, worktree_lens::LensSource},
    MenuRow, RowKey, lifecycle, menu_rows, report,
};
use crate::native_ui::{
    bind_button_action,
    design::{
        self, ActiveCateTheme, At, Glyph, ListKey, Menu, MenuButton, Tipped, digit_of, kbd,
        menu_shows, show_menu, ui_px,
    },
    worktree_lifecycle::Fetch,
};
use cate_client::WorktreeStage;
use cate_model::WorktreeId;
use gpui_kit::{
    AnyElement, ClickEvent, Context, Div, KeyDownEvent, MouseButton, MouseDownEvent, Role,
    Stateful, Window,
    base::Disableable,
    component::{
        Sizable,
        button::{Button, ButtonVariants},
        input::Input,
        spinner::Spinner,
    },
    div,
    prelude::*,
};

const WIDTH: f32 = 236.0;
const ROW: f32 = design::metrics::ROW_HEIGHT;
/// What a row says about its work, and the lines between the groups.
const SMALL: f32 = 11.0;

/// The rows of the menu now.
pub(super) struct Shown {
    /// Every checkout that is there.
    pub all: Vec<MenuRow>,
    /// Those with a line of their own.
    pub lines: Vec<MenuRow>,
    /// The linked worktrees whose pull request is merged, and its number.
    pub merged: Vec<(WorktreeId, u32)>,
}

impl WorkspaceCanvas {
    pub(super) fn shown_worktrees(&self) -> Shown {
        let missing = self.missing_worktrees();
        let mut all = menu_rows(&self.document, self.workspace_root(), self.git_checkouts());
        all.retain(|row| {
            row.key
                .as_ref()
                .is_none_or(|id| missing.iter().all(|(gone, _)| gone != id))
        });
        let merged: Vec<_> = all
            .iter()
            .filter(|row| !row.removing)
            .filter_map(|row| {
                let work = self.row_work(row);
                let pull = work.pull_request?;
                (work.stage == WorktreeStage::Merged)
                    .then(|| Some((row.key.clone()?, pull.number)))?
            })
            .collect();
        let mut lines = all.clone();
        if !self.dock_state.worktree_menu.merged_shown {
            lines.retain(|row| merged.iter().all(|(id, _)| row.key.as_ref() != Some(id)));
        }
        Shown { all, lines, merged }
    }

    /// Which rows the keys reach; the last is "New worktree…".
    fn worktree_lines_enabled(&self, lines: &[MenuRow]) -> Vec<bool> {
        let menu = &self.dock_state.worktree_menu;
        let free = !menu.lifecycle.discarding;
        lines
            .iter()
            .map(|row| free && !row.removing && !menu.busy(&row.key))
            .chain([free])
            .collect()
    }

    /// The open menu's card.
    pub(in crate::native_ui::canvas) fn render_worktree_menu(
        &self,
        horizontal: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let height = self.popup_height(Flyout::Worktrees, horizontal, window);
        // The toolbar's card frames it.
        let frame = if horizontal {
            div().w_full()
        } else {
            self.card(cx).w(ui_px(WIDTH))
        };
        let menu = &self.dock_state.worktree_menu;
        let lifecycle = &menu.lifecycle;
        let card = frame
            .id("canvas-worktree-menu")
            .role(Role::Menu)
            .aria_label("Worktrees")
            .max_h(height)
            .flex()
            .flex_col()
            .text_size(ui_px(13.0));
        if let Some(form) = self.render_worktree_create(height, cx) {
            return card.child(form);
        }
        let card = card.overflow_y_scroll();
        if lifecycle.loading && lifecycle.checkouts.primary.is_none() {
            card.child(
                div()
                    .id("canvas-worktree-loading")
                    .role(Role::Label)
                    .aria_label("Loading worktrees")
                    .py_6()
                    .flex()
                    .justify_center()
                    .child(Spinner::new().small()),
            )
        } else if lifecycle.reports.plain_folder {
            card.child(self.plain_folder_notice(cx))
        } else {
            card.child(self.worktree_list(window, cx))
        }
    }

    fn worktree_list(&self, window: &Window, cx: &Context<Self>) -> AnyElement {
        let theme = &cx.cate().app;
        let menu = &self.dock_state.worktree_menu;
        let shown = self.shown_worktrees();
        let enabled = self.worktree_lines_enabled(&shown.lines);
        // Digits show while they work.
        let counts = menu
            .focus
            .as_ref()
            .is_some_and(|focus| focus.is_focused(window));
        let digit = |index: usize| {
            digit_of(index, &enabled).filter(|_| counts).map(|digit| {
                kbd(digit.to_string(), cx)
                    .bg(theme.text_primary.opacity(0.07))
                    .text_color(theme.text_muted)
            })
        };
        let line = || {
            div()
                .flex_none()
                .mx_2()
                .my_1()
                .h(ui_px(1.0))
                .bg(theme.text_primary.opacity(0.07))
        };
        let rows = shown.lines.iter().enumerate();
        let rows: Vec<_> = rows
            .map(|(index, row)| {
                self.worktree_row(index, row, enabled[index], digit(index), window, cx)
            })
            .collect();
        let last = shown.lines.len();
        let create = div()
            .id("canvas-worktree-create")
            .role(Role::MenuItem)
            .aria_label("New worktree…")
            .h(ui_px(ROW))
            .px_2()
            .flex()
            .items_center()
            .gap_2()
            .rounded_md()
            .text_color(theme.text_primary)
            .when(menu.nav.active == Some(last), |row| {
                row.bg(theme.hover).aria_active_descendant()
            })
            .child(
                design::icon(Glyph::Plus)
                    .size(ui_px(14.0))
                    .text_color(theme.text_muted),
            )
            .child(div().flex_1().child("New worktree…"))
            .children(digit(last))
            .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                view.point_at_worktree(last, *over, cx);
            }))
            .when(enabled[last], |row| {
                row.cursor_pointer()
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.begin_worktree_create(None, window, cx);
                    }))
            });
        div()
            .id("canvas-worktree-list")
            .p_1()
            .flex()
            .flex_col()
            .children(rows)
            .children(self.merged_worktrees(&shown.merged, cx))
            .child(line())
            .child(create)
            .children(self.fetch_failure(cx))
            .children(
                self.missing_worktree_list(cx)
                    .map(|missing| div().child(line()).child(missing)),
            )
            .into_any_element()
    }

    fn worktree_row(
        &self,
        index: usize,
        row: &MenuRow,
        enabled: bool,
        digit: Option<Div>,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = &cx.cate().app;
        let (hover, muted) = (theme.hover, theme.text_muted);
        let color = cx.cate().worktree_color(&row.color);
        let color = color.unwrap_or(theme.text_primary);
        let menu = &self.dock_state.worktree_menu;
        let selected = menu.is_selected(&row.key);
        let active = menu.nav.active == Some(index);
        let busy = row.removing || menu.busy(&row.key);
        let actions = format!("canvas-worktree-actions-{index}");
        // Its buttons take the place of the fact, also while its menu is open.
        let points = active || menu_shows(&actions, window, cx);
        let rename = menu.rename.as_ref();
        let rename = rename.filter(|rename| Some(&rename.id) == row.record.as_ref());
        let renaming = rename.is_some();

        let name: AnyElement = match rename {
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
                let renamed = row.clone();
                div()
                    .id(format!("canvas-worktree-name-{index}"))
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(color)
                    .child(row.label.clone())
                    .tip(if busy {
                        "Working…".to_owned()
                    } else {
                        row.path.clone()
                    })
                    .when(enabled, |name| {
                        name.on_click(cx.listener(move |view, event: &ClickEvent, window, cx| {
                            if event.click_count() == 2 && !event.modifiers().shift {
                                cx.stop_propagation();
                                view.begin_worktree_rename(&renamed, window, cx);
                            }
                        }))
                    })
                    .into_any_element()
            }
        };
        let end: Vec<AnyElement> = if renaming {
            Vec::new()
        } else if busy {
            vec![Spinner::new().xsmall().color(muted).into_any_element()]
        } else if points {
            let mut buttons = self.launch_buttons(index, row, cx);
            buttons.push(self.worktree_more_button(index, &actions, row, enabled, cx));
            buttons
        } else {
            let work = self.row_work(row);
            let fact = report::fact(self.row_summary(row), &work);
            let word = |part: &str, text: String, color| {
                div()
                    .id(format!("canvas-worktree-{part}-{index}"))
                    .role(Role::Label)
                    .aria_label(text.clone())
                    .flex_none()
                    .text_size(ui_px(SMALL))
                    .text_color(color)
                    .child(text)
                    .into_any_element()
            };
            let base = row.primary.then(|| word("base", "base".into(), muted));
            let fact = fact.map(|(text, tone)| word("fact", text, tone.color(cx)));
            base.into_iter().chain(fact).collect()
        };
        let line = div()
            .h(ui_px(ROW))
            .px_2()
            .flex()
            .items_center()
            .gap(ui_px(if points { 2.0 } else { 6.0 }))
            .child(name)
            .children(end)
            .children(digit);

        let (key, pointed, menu_row) = (row.key.clone(), row.key.clone(), row.clone());
        div()
            .id(format!("canvas-worktree-row-{index}"))
            .role(Role::ListItem)
            .aria_label(row.label.clone())
            .aria_selected(selected)
            .rounded_md()
            .when(busy, |row| row.opacity(0.6))
            .when(active, |row| row.bg(hover).aria_active_descendant())
            .when(selected, |row| row.bg(color.opacity(0.16)))
            .child(line)
            .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                view.hover_checkout(LensSource::MenuRow, pointed.clone(), *over, cx);
                view.point_at_worktree(index, *over, cx);
            }))
            .when(enabled, |item| {
                item.cursor_pointer()
                    .on_click(cx.listener(move |view, event: &ClickEvent, _, cx| {
                        view.pick_worktree(key.clone(), event.modifiers().shift, cx);
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            let targets = view.worktree_targets(&menu_row);
                            let menu = Menu {
                                id: actions.clone().into(),
                                label: "Worktree Actions".into(),
                                groups: view.worktree_actions(&menu_row, targets, cx),
                                at: At::Pointer(event.position),
                            };
                            show_menu(menu, window, cx);
                            cx.notify();
                        }),
                    )
            })
            .into_any_element()
    }

    fn worktree_targets(&self, row: &MenuRow) -> Vec<WorktreeId> {
        let rows = self.shown_worktrees().all;
        lifecycle::discard_targets(&self.dock_state.worktree_menu, &rows, row)
    }

    fn worktree_more_button(
        &self,
        index: usize,
        actions: &str,
        row: &MenuRow,
        enabled: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let (view, row) = (cx.weak_entity(), row.clone());
        MenuButton::new(
            design::icon_button(
                format!("canvas-worktree-more-{index}"),
                Glyph::Ellipsis,
                "More actions",
            )
            .xsmall(),
            actions.to_owned(),
            "Worktree Actions",
            move |_, cx| {
                view.update(cx, |view, cx| {
                    let targets = view.worktree_targets(&row);
                    view.worktree_actions(&row, targets, cx)
                })
                .unwrap_or_default()
            },
        )
        .disabled(!enabled)
        .into_any_element()
    }

    /// The merged worktrees in one line, with what removes them all.
    fn merged_worktrees(
        &self,
        merged: &[(WorktreeId, u32)],
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        if merged.is_empty() {
            return None;
        }
        let theme = &cx.cate().app;
        let (primary, expanded) = (
            theme.text_primary,
            self.dock_state.worktree_menu.merged_shown,
        );
        let numbers: Vec<_> = merged.iter().map(|(_, pull)| format!("#{pull}")).collect();
        let label = format!("{} merged ({})", merged.len(), numbers.join(", "));
        let all: Vec<_> = merged.iter().map(|(id, _)| id.clone()).collect();
        Some(
            div()
                .h(ui_px(ROW))
                .px_2()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    design::icon(Glyph::Check)
                        .size(ui_px(14.0))
                        .text_color(theme.git_added),
                )
                .child(
                    div()
                        .id("canvas-worktree-merged")
                        .role(Role::Button)
                        .aria_label(label.clone())
                        .aria_expanded(expanded)
                        .tab_index(0)
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .cursor_pointer()
                        .text_color(theme.text_secondary)
                        .hover(move |text| text.text_color(primary))
                        .child(label)
                        .on_click(cx.listener(|view, _, _, cx| {
                            let menu = &mut view.dock_state.worktree_menu;
                            menu.merged_shown = !menu.merged_shown;
                            cx.notify();
                        })),
                )
                .child(bind_button_action(
                    Button::new("canvas-worktree-merged-clean-up")
                        .ghost()
                        .xsmall()
                        .label("Clean up")
                        .accessibility_label("Remove merged worktrees")
                        .disabled(!self.worktrees_idle()),
                    cx,
                    move |view, window, cx| {
                        cx.stop_propagation();
                        view.discard_worktrees(all.clone(), window, cx);
                    },
                ))
                .into_any_element(),
        )
    }

    fn fetch_failure(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let lifecycle = &self.dock_state.worktree_menu.lifecycle;
        if !lifecycle.fetch_failed || lifecycle.fetching {
            return None;
        }
        Some(
            div()
                .px_2()
                .py_1()
                .flex()
                .items_center()
                .gap(ui_px(6.0))
                .text_size(ui_px(SMALL))
                .text_color(cx.cate().app.text_muted)
                .child(
                    div()
                        .id("canvas-worktree-fetch-failed")
                        .role(Role::Label)
                        .aria_label("Couldn’t fetch from the remote")
                        .flex_1()
                        .child("Couldn’t fetch from the remote"),
                )
                .child(bind_button_action(
                    Button::new("canvas-worktree-fetch-retry")
                        .ghost()
                        .xsmall()
                        .label("Retry"),
                    cx,
                    |view, window, cx| {
                        cx.stop_propagation();
                        view.focus_worktree_menu(window, cx);
                        view.load_worktree_reports(Fetch::Now);
                        cx.notify();
                    },
                ))
                .into_any_element(),
        )
    }

    fn point_at_worktree(&mut self, index: usize, over: bool, cx: &mut Context<Self>) {
        let nav = &mut self.dock_state.worktree_menu.nav;
        if over {
            nav.active = Some(index);
        } else if nav.active == Some(index) {
            // The row shows its fact again, not its buttons.
            nav.active = None;
        }
        cx.notify();
    }

    fn pick_worktree(&mut self, key: RowKey, extend: bool, cx: &mut Context<Self>) {
        // Only rows on screen are in a range.
        let lines = self.shown_worktrees().lines;
        let lines: Vec<_> = lines.into_iter().map(|row| row.key).collect();
        let menu = &mut self.dock_state.worktree_menu;
        menu.select(&lines, key.clone(), extend);
        if !extend {
            let focused = menu.is_selected(&key).then_some(key);
            self.focus_checkout(focused);
        }
        cx.notify();
    }

    /// The keys of a list. Tab goes on to the buttons, which keep Return and
    /// Space; Escape closes the menu. A field keeps its own keys.
    pub(in crate::native_ui::canvas) fn worktree_menu_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let menu = &self.dock_state.worktree_menu;
        if event.keystroke.modifiers.modified() || menu.create.is_some() || menu.rename.is_some() {
            return;
        }
        let on_list = menu
            .focus
            .as_ref()
            .is_some_and(|focus| focus.is_focused(window));
        let key = event.keystroke.key.as_str();
        if key == "escape" {
            cx.stop_propagation();
            return self.close_flyout(window, cx);
        }
        if !on_list && matches!(key, "enter" | "space") {
            return;
        }
        // The canvas has its own meaning for a plain key.
        cx.stop_propagation();
        let lifecycle = &menu.lifecycle;
        if lifecycle.reports.plain_folder {
            return;
        }
        let lines = self.shown_worktrees().lines;
        let enabled = self.worktree_lines_enabled(&lines);
        let nav = &mut self.dock_state.worktree_menu.nav;
        match nav.key(&event.keystroke, &enabled) {
            Some(ListKey::Moved) if !on_list => self.focus_worktree_menu(window, cx),
            Some(ListKey::Pick(index)) => match lines.get(index) {
                Some(row) => self.pick_worktree(row.key.clone(), false, cx),
                None => self.begin_worktree_create(None, window, cx),
            },
            _ => {}
        }
        cx.notify();
    }
}
