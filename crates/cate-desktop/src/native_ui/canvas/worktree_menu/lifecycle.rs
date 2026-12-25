//! The Worktrees menu's lifecycle controls (legacy `parallelWork`): the
//! "Create new worktree…" button, the rows' Update, Merge and Discard, the
//! confirmation the session prepares for a merge or discard, and its last
//! error. The canvas only asks; the workspace's worktree lifecycle session
//! calls the runtime.

use super::{
    super::{WorkspaceCanvas, detached::update_in_window},
    MenuRow, RowKey, WorktreeMenu,
};
use crate::native_ui::{
    bind_button_action,
    design::{self, ActiveCateTheme, Glyph},
    worker::Request,
    worktree_lifecycle::{
        CloseAnswers, PanelAnswers, WorktreeBusy, WorktreeIntent, WorktreeLifecycleScreen,
    },
};
use cate_model::WorktreeId;
use gpui_kit::{
    AnyElement, Context, Role, Window,
    base::Disableable,
    component::{
        Icon, Sizable,
        button::{Button, ButtonVariants},
    },
    div,
    prelude::*,
};
use std::sync::Arc;

/// The worktrees a row's Discard removes (legacy `deleteSelected`): the
/// selected linked worktrees when the row is one of them, else the row's
/// own worktree. The primary is never discarded.
pub(super) fn discard_targets(
    menu: &WorktreeMenu,
    rows: &[MenuRow],
    row: &MenuRow,
) -> Vec<WorktreeId> {
    let Some(own) = row.key.clone() else {
        return Vec::new();
    };
    if !menu.is_selected(&row.key) {
        return vec![own];
    }
    rows.iter()
        .filter(|candidate| menu.is_selected(&candidate.key) && !candidate.removing)
        .filter_map(|candidate| candidate.key.clone())
        .collect()
}

/// The label of a row's Discard item.
pub(super) fn discard_label(count: usize) -> String {
    if count > 1 {
        format!("Discard selected work ({count})…")
    } else {
        "Discard this work…".into()
    }
}

impl WorktreeMenu {
    pub(super) fn busy(&self, key: &RowKey) -> bool {
        match (&self.lifecycle.busy, key) {
            (Some(WorktreeBusy::Worktree(busy)), Some(id)) => busy == id,
            (Some(WorktreeBusy::Primary), None) => true,
            _ => false,
        }
    }
}

impl WorkspaceCanvas {
    /// The workspace's worktree lifecycle screen, as the worker last
    /// published it.
    pub(in crate::native_ui) fn update_worktree_lifecycle(
        &mut self,
        screen: &Arc<WorktreeLifecycleScreen>,
        cx: &mut Context<Self>,
    ) {
        let menu = &mut self.dock_state.worktree_menu;
        if !Arc::ptr_eq(&menu.lifecycle, screen) {
            let created = menu.lifecycle.created != screen.created;
            // The work this menu waited for is over.
            let finished = menu.lifecycle.busy.is_some() && screen.busy.is_none();
            let page = (menu.lifecycle.busy.is_some()
                && menu.lifecycle.pull_request != screen.pull_request)
                .then(|| screen.pull_request.as_ref().map(|(_, page)| page.clone()))
                .flatten();
            let kept = (menu.lifecycle.kept_editor != screen.kept_editor)
                .then(|| screen.kept_editor.as_ref().map(|(_, kept)| kept.clone()))
                .flatten();
            menu.lifecycle = Arc::clone(screen);
            // A created worktree closes the form, as legacy `onSubmit`.
            if created && menu.create.take().is_some() {
                let (window, card) = (menu.window, menu.focus.clone());
                cx.defer(move |cx| {
                    if let (Some(window), Some(card)) = (window, card) {
                        let _ = window.update(cx, |_, window, cx| card.focus(window, cx));
                    }
                });
            }
            if let Some(kept) = kept {
                self.editor_kept(kept, cx);
            }
            if let Some(page) = page {
                cx.open_url(&page);
            }
            if finished && self.worktrees_open() {
                self.load_worktree_reports();
            }
            cx.notify();
        }
    }

    /// Asks about the panels of every one of `worktrees` before the first of
    /// them goes (legacy `prepareWorktreeClose`), then hands over the answers.
    /// One Cancel gives `None` and keeps them all.
    pub(super) fn ask_then(
        &mut self,
        worktrees: Vec<WorktreeId>,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Option<CloseAnswers>) + 'static,
    ) {
        if std::mem::replace(&mut self.dock_state.worktree_menu.asking, true) {
            return;
        }
        cx.notify();
        cx.spawn_in(window, async move |view, cx| {
            let answers = async {
                let mut answers = CloseAnswers::new();
                for worktree in worktrees {
                    let (edited, asked) = update_in_window(&view, cx, |view, window, cx| {
                        let edited = view.document.panels.iter().any(|(panel, record)| {
                            record.worktree.as_ref() == Some(&worktree)
                                && view.unsaved_editor(panel, cx).is_some()
                        });
                        (edited, view.ask_worktree_close(&worktree, window, cx))
                    })?;
                    let discard = asked.await?;
                    answers.insert(worktree, PanelAnswers { discard, edited });
                }
                Some(answers)
            }
            .await;
            let _ = view.update(cx, |view, cx| {
                view.dock_state.worktree_menu.asking = false;
                then(view, answers);
                cx.notify();
            });
        })
        .detach();
    }

    pub(in crate::native_ui::canvas) fn send_worktree_intent(&mut self, intent: WorktreeIntent) {
        self.layout_send_failed = self
            .requests
            .try_send(Request::WorktreeLifecycle {
                folder: self.folder.clone(),
                intent,
            })
            .is_err();
    }

    /// The session's last error and its open confirmation, above the rows.
    pub(super) fn worktree_lifecycle_notices(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let lifecycle = Arc::clone(&self.dock_state.worktree_menu.lifecycle);
        let theme = &cx.cate().app;
        let (danger, muted, border) = (theme.git_deleted, theme.text_muted, theme.border_subtle);
        let mut notices = Vec::new();
        if let Some(error) = lifecycle.error.clone() {
            notices.push(
                div()
                    .mx_1()
                    .mb_1()
                    .flex()
                    .items_start()
                    .gap_1()
                    .text_xs()
                    .text_color(danger)
                    .child(
                        div()
                            .id("canvas-worktree-error")
                            .role(Role::Label)
                            .aria_value(error.clone())
                            .flex_1()
                            .child(error),
                    )
                    .child(bind_button_action(
                        design::Tone::Muted
                            .of(
                                design::icon_button(
                                    "canvas-worktree-error-dismiss",
                                    Glyph::Close,
                                    "Dismiss",
                                ),
                                cx,
                            )
                            .xsmall(),
                        cx,
                        |view, window, cx| {
                            cx.stop_propagation();
                            view.focus_worktree_menu(window, cx);
                            view.send_worktree_intent(WorktreeIntent::DismissError);
                            cx.notify();
                        },
                    ))
                    .into_any_element(),
            );
        }
        if let Some(confirmation) = lifecycle.confirmation.clone() {
            let (confirm, cancel) = (Arc::clone(&confirmation), Arc::clone(&confirmation));
            notices.push(
                div()
                    .id("canvas-worktree-confirmation")
                    .role(Role::Group)
                    .aria_label(confirmation.message.clone())
                    .mx_1()
                    .mb_1()
                    .p_2()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .rounded_md()
                    .border_1()
                    .border_color(border)
                    .text_xs()
                    .child(div().child(confirmation.message.clone()))
                    .child(div().text_color(muted).child(confirmation.detail.clone()))
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_1()
                            .child(bind_button_action(
                                Button::new("canvas-worktree-confirm-cancel")
                                    .ghost()
                                    .xsmall()
                                    .label("Cancel"),
                                cx,
                                move |view, window, cx| {
                                    cx.stop_propagation();
                                    view.focus_worktree_menu(window, cx);
                                    view.send_worktree_intent(WorktreeIntent::Cancel(Arc::clone(
                                        &cancel,
                                    )));
                                    cx.notify();
                                },
                            ))
                            .child(bind_button_action(
                                Button::new("canvas-worktree-confirm")
                                    .danger()
                                    .xsmall()
                                    .label(confirmation.confirm)
                                    .disabled(self.dock_state.worktree_menu.asking),
                                cx,
                                move |view, window, cx| {
                                    cx.stop_propagation();
                                    view.focus_worktree_menu(window, cx);
                                    let confirmed = Arc::clone(&confirm);
                                    view.ask_then(
                                        confirm.discards(),
                                        window,
                                        cx,
                                        move |view, answers| {
                                            view.send_worktree_intent(match answers {
                                                Some(answers) => {
                                                    WorktreeIntent::Confirm(confirmed, answers)
                                                }
                                                None => WorktreeIntent::Cancel(confirmed),
                                            });
                                        },
                                    );
                                },
                            )),
                    )
                    .into_any_element(),
            );
        }
        notices
    }

    /// "Create new worktree…" below the rows.
    pub(super) fn create_worktree_button(&self, cx: &Context<Self>) -> AnyElement {
        let busy = self.dock_state.worktree_menu.lifecycle.busy.is_some();
        bind_button_action(
            Button::new("canvas-worktree-create")
                .ghost()
                .small()
                .w_full()
                .icon(Icon::default().path("icons/plus.svg"))
                .label("Create new worktree…")
                .accessibility_label("Create new worktree…")
                .disabled(busy),
            cx,
            |view, window, cx| {
                cx.stop_propagation();
                view.begin_worktree_create(window, cx);
            },
        )
        .into_any_element()
    }
}
