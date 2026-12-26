//! Worktrees whose checkout Git no longer lists, with their cleanup, and the
//! folder that is not a repository yet (legacy `WorktreeToolbarMenu`).

use super::super::{Losses, WorkspaceCanvas};
use crate::native_ui::{
    bind_button_action,
    design::{self, ActiveCateTheme, Glyph, Tipped, ui_px},
    worktree_lifecycle::WorktreeIntent,
};
use cate_model::{Document, WorktreeId};
use cate_protocol::repository_rpc::ForgetMissingWorktreesRequest;
use gpui_kit::{
    AnyElement, Context, PromptLevel, Role, Window,
    base::Disableable,
    component::{
        Icon, Sizable,
        button::{Button, ButtonVariants},
    },
    div,
    prelude::*,
};
use std::collections::BTreeSet;

/// The missing worktrees that still have a record, and their names.
pub(super) fn missing_records(
    document: &Document,
    missing: &BTreeSet<WorktreeId>,
) -> Vec<(WorktreeId, String)> {
    missing
        .iter()
        .filter_map(|id| {
            let record = document.worktrees.get(id)?;
            let folder = record.path.trim_end_matches('/').rsplit('/').next();
            let name = record.label.as_deref().filter(|label| !label.is_empty());
            Some((id.clone(), name.or(folder)?.to_owned()))
        })
        .collect()
}

pub(super) fn missing_title(count: usize) -> String {
    let branches = if count == 1 { "branch" } else { "branches" };
    format!("Couldn’t find {count} {branches}")
}

/// Electron `agreeToLose`: the question before saved entries go, or `None`
/// when their panels lose nothing.
pub(super) fn forget_question(
    only: bool,
    losses: &[(WorktreeId, Losses)],
) -> Option<(String, String)> {
    let lost: Vec<_> = losses
        .iter()
        .filter_map(|(_, losses)| losses.lost.as_deref())
        .collect();
    let message = match losses.len() {
        _ if only => "Remove this saved entry?".into(),
        1 => "Remove the saved entry of 1 missing worktree?".into(),
        count => format!("Remove the saved entries of {count} missing worktrees?"),
    };
    (!lost.is_empty()).then(|| (message, format!("{} will be lost.", lost.join(" and "))))
}

impl WorkspaceCanvas {
    pub(super) fn missing_worktrees(&self) -> Vec<(WorktreeId, String)> {
        let checkouts = &self.dock_state.worktree_menu.lifecycle.checkouts;
        missing_records(&self.document, &checkouts.missing)
    }

    pub(super) fn missing_worktree_list(
        &self,
        missing: &[(WorktreeId, String)],
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        if missing.is_empty() {
            return None;
        }
        let theme = &cx.cate().app;
        let menu = &self.dock_state.worktree_menu;
        let busy = menu.lifecycle.busy.is_some() || menu.asking;
        let forget = |button: Button, worktrees: Vec<WorktreeId>, all: bool| {
            bind_button_action(
                button.ghost().xsmall().disabled(busy),
                cx,
                move |view, window, cx| {
                    cx.stop_propagation();
                    view.focus_worktree_menu(window, cx);
                    let only = worktrees.first().filter(|_| !all).cloned();
                    view.with_losses(worktrees.clone(), window, cx, |view, losses, window, cx| {
                        view.forget_missing(only, losses, window, cx);
                    });
                },
            )
        };
        let clean_up = forget(
            Button::new("canvas-worktree-clean-up")
                .label("Clean up")
                .tip("Remove missing worktrees")
                .accessibility_label("Remove missing worktrees"),
            missing.iter().map(|(id, _)| id.clone()).collect(),
            true,
        );
        let rows = missing.iter().enumerate().map(|(index, (id, name))| {
            let color = self.document.worktrees.get(id);
            let color = color.and_then(|record| cx.cate().worktree_color(&record.color));
            div()
                .id(format!("canvas-worktree-missing-{index}"))
                .role(Role::ListItem)
                .aria_label(name.clone())
                .h(ui_px(24.0))
                .px(ui_px(6.0))
                .flex()
                .items_center()
                .gap_2()
                .opacity(0.6)
                .child(
                    div()
                        .flex_none()
                        .size(ui_px(8.0))
                        .rounded_full()
                        .bg(color.unwrap_or(theme.text_muted)),
                )
                .child(div().flex_1().min_w_0().truncate().child(name.clone()))
                .child(forget(
                    Button::new(format!("canvas-worktree-missing-remove-{index}"))
                        .label("Remove")
                        .accessibility_label(format!("Remove {name}")),
                    vec![id.clone()],
                    false,
                ))
        });
        Some(
            div()
                .mt_1()
                .pt_1()
                .border_t_1()
                .border_color(theme.border_subtle)
                .text_xs()
                .child(
                    div()
                        .px_2()
                        .flex()
                        .items_center()
                        .gap(ui_px(6.0))
                        .text_color(theme.text_muted)
                        .child(design::icon(Glyph::TriangleAlert).size(ui_px(11.0)))
                        .child(div().flex_1().child(missing_title(missing.len())))
                        .child(clean_up),
                )
                .children(rows)
                .into_any_element(),
        )
    }

    /// Drops the entries, asking only when their panels would lose work.
    fn forget_missing(
        &mut self,
        only: Option<WorktreeId>,
        losses: Vec<(WorktreeId, Losses)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let question = forget_question(only.is_some(), &losses);
        let discard = losses.into_iter().flat_map(|(_, losses)| losses.discard);
        let intent = WorktreeIntent::ForgetMissing(ForgetMissingWorktreesRequest {
            worktree: only,
            discard: discard.collect(),
        });
        let Some((message, detail)) = question else {
            return self.send_worktree_intent(intent);
        };
        let buttons = ["OK", "Cancel"];
        // Enter alone must not end running work.
        let level = PromptLevel::Critical;
        let answer = window.prompt(level, &message, Some(&detail), &buttons, cx);
        cx.spawn(async move |view, cx| {
            if answer.await == Ok(0) {
                let _ = view.update(cx, |view, cx| {
                    view.send_worktree_intent(intent);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(super) fn plain_folder_notice(&self, cx: &Context<Self>) -> AnyElement {
        let muted = cx.cate().app.text_muted;
        let busy = self.dock_state.worktree_menu.lifecycle.busy.is_some();
        div()
            .px_3()
            .py_4()
            .flex()
            .flex_col()
            .items_center()
            .gap(ui_px(10.0))
            .text_xs()
            .text_center()
            .text_color(muted)
            .child(Icon::default().path(Glyph::Split.path()).size(ui_px(18.0)))
            .child(
                div()
                    .child("Parallel branches need a git repository.")
                    .child(div().child("This folder isn’t one yet.")),
            )
            .child(bind_button_action(
                Button::new("canvas-worktree-initialize")
                    .small()
                    .label("Initialize git repository")
                    .disabled(busy),
                cx,
                |view, window, cx| {
                    cx.stop_propagation();
                    view.focus_worktree_menu(window, cx);
                    view.send_worktree_intent(WorktreeIntent::Initialize);
                    cx.notify();
                },
            ))
            .into_any_element()
    }
}
