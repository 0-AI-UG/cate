//! The Worktrees menu and the workspace's worktree lifecycle session (Electron
//! `parallelWork`): what the menu asks for, the question the session prepares
//! for a merge or discard, and its last error. The canvas only asks; the
//! session calls the runtime.

use super::{
    super::{WorkspaceCanvas, detached::update_in_window},
    MenuRow, RowKey, WorktreeMenu,
};
use crate::native_ui::{
    bind_button_action,
    design::{self, ActiveCateTheme, Glyph, ui_px},
    worker::Request,
    worktree_lifecycle::{
        CloseAnswers, Fetch, PanelAnswers, WorktreeBusy, WorktreeConfirmation, WorktreeIntent,
        WorktreeLifecycleScreen,
    },
};
use cate_model::WorktreeId;
use gpui_kit::{
    AnyElement, Context, PromptLevel, Role, Window, component::Sizable, div, prelude::*,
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
        let view = cx.weak_entity();
        let menu = &mut self.dock_state.worktree_menu;
        if !Arc::ptr_eq(&menu.lifecycle, screen) {
            let created = menu.lifecycle.created != screen.created;
            // The work this menu waited for is over, or what it shows moved.
            let finished = menu.lifecycle.busy.is_some() && screen.busy.is_none()
                || menu.lifecycle.fetches != screen.fetches
                || menu.lifecycle.checkouts != screen.checkouts;
            let page = (menu.lifecycle.busy.is_some()
                && menu.lifecycle.pull_request != screen.pull_request)
                .then(|| screen.pull_request.as_ref().map(|(_, page)| page.clone()))
                .flatten();
            let kept = (menu.lifecycle.kept_editor != screen.kept_editor)
                .then(|| screen.kept_editor.as_ref().map(|(_, kept)| kept.clone()))
                .flatten();
            let question = screen.confirmation.clone();
            let asks = question.is_some() && menu.lifecycle.confirmation != question;
            // The session answers with a question or an error.
            let answered = menu.lifecycle.busy.is_some() && screen.busy.is_none()
                || screen.error.is_some() && menu.lifecycle.error != screen.error;
            let asked_in = (asks || answered).then(|| menu.question.take()).flatten();
            menu.lifecycle = Arc::clone(screen);
            if let (true, Some(question), Some(window)) = (asks, question, asked_in) {
                cx.defer(move |cx| {
                    let asked = window.update(cx, |_, window, cx| {
                        view.update(cx, |view, cx| {
                            view.ask_worktree_question(question, window, cx)
                        })
                    });
                    drop(asked);
                });
            }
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
                self.load_worktree_reports(Fetch::No);
            }
            cx.notify();
        }
    }

    /// Whether the session takes something to do.
    pub(super) fn worktrees_idle(&self) -> bool {
        let menu = &self.dock_state.worktree_menu;
        menu.lifecycle.busy.is_none() && !self.worktrees_ask()
    }

    /// The question the session prepares is asked in this window.
    pub(super) fn expect_worktree_question(&mut self, window: &Window) {
        self.dock_state.worktree_menu.question = Some(window.window_handle());
    }

    /// Has the session look at `worktrees`, then asks once about them all.
    pub(super) fn discard_worktrees(
        &mut self,
        worktrees: Vec<WorktreeId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.worktrees_idle() {
            return;
        }
        self.focus_worktree_menu(window, cx);
        self.expect_worktree_question(window);
        self.send_worktree_intent(WorktreeIntent::PrepareDiscard(worktrees));
        cx.notify();
    }

    /// A question whose window closed before it was answered comes back.
    pub(super) fn resume_worktree_question(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let menu = &self.dock_state.worktree_menu;
        if let Some(question) = menu.lifecycle.confirmation.clone()
            && !menu.asking
            && !window.has_active_prompt()
        {
            self.ask_worktree_question(question, window, cx);
        }
    }

    fn ask_worktree_question(
        &mut self,
        question: Arc<WorktreeConfirmation>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let answer = window.prompt(
            PromptLevel::Warning,
            &question.message,
            Some(&question.detail),
            &[question.confirm, "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |view, cx| {
            let agreed = answer.await == Ok(0);
            let _ = update_in_window(&view, cx, |view, window, cx| {
                if !agreed {
                    view.send_worktree_intent(WorktreeIntent::Cancel(question));
                    return;
                }
                view.ask_then(question.discards(), window, cx, move |view, answers| {
                    view.send_worktree_intent(match answers {
                        Some(answers) => WorktreeIntent::Confirm(question, answers),
                        None => WorktreeIntent::Cancel(question),
                    });
                });
            });
        })
        .detach();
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

    /// The session's last error, above the rows.
    pub(super) fn worktree_error(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let error = self.dock_state.worktree_menu.lifecycle.error.clone()?;
        Some(
            div()
                .px_3()
                .pt_2()
                .flex()
                .items_start()
                .gap(ui_px(6.0))
                .text_size(ui_px(11.0))
                .text_color(cx.cate().app.git_deleted)
                .child(
                    div()
                        .id("canvas-worktree-error")
                        .role(Role::Label)
                        .aria_value(error.clone())
                        .flex_1()
                        .min_w_0()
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
        )
    }
}
