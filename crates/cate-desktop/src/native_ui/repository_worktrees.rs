use super::chrome;
use super::{CheckoutNames, RepositoryAction, RepositoryPane, bind_button_action, file_path_label};
use crate::native_ui::design::ActiveCateTheme as _;
use crate::native_ui::design::{self, Glyph, ui_px};
use cate_protocol::repository_rpc::{
    LinkedCheckout, LinkedWorktree, WorktreeInventory, WorktreeRecord, WorktreeRepositorySelection,
};
use gpui_kit::base::StyledExt as _;
use gpui_kit::{
    Context, Div, Role,
    base::Disableable,
    component::{ActiveTheme, button::Button},
    div,
    prelude::*,
};
use std::sync::Arc;

#[cfg(test)]
#[path = "phase2_desktop_workspace_worktree_colors.rs"]
mod phase2_desktop_workspace_worktree_colors;

#[derive(Clone, Default, PartialEq, Eq)]
pub(in crate::native_ui) struct WorktreeView {
    pub inventory: Option<Arc<WorktreeInventory>>,
    pub busy: bool,
    pub status: Option<String>,
}

/// A verified linked checkout Cate does not own yet. Showing its Changes
/// adopts it first, since the runtime reads only owned checkouts.
pub(in crate::native_ui) fn can_adopt(
    inventory: &WorktreeInventory,
    selected: &LinkedWorktree,
) -> bool {
    inventory.repository_present
        && selected.observation.is_some()
        && matches!(selected.checkout, LinkedCheckout::Ready { .. })
        && inventory.linked.contains(selected)
        && !inventory
            .records
            .iter()
            .any(|record| record.registration() == &selected.registration)
        && !inventory
            .archives
            .iter()
            .any(|archive| archive.registration == selected.registration)
}

/// A linked checkout whose Changes can be shown: a verified checkout that
/// Cate owns.
pub(in crate::native_ui) fn can_review(
    inventory: &WorktreeInventory,
    selected: &LinkedWorktree,
) -> bool {
    inventory.repository_present
        && selected.observation.is_some()
        && matches!(selected.checkout, LinkedCheckout::Ready { .. })
        && inventory.linked.contains(selected)
        && inventory.records.iter().any(|record| {
            matches!(record,
            WorktreeRecord::Managed { registration } | WorktreeRecord::Adopted { registration }
                if registration == &selected.registration)
        })
}

impl WorktreeView {
    /// Legacy read-only worktree list: the primary checkout and each linked
    /// checkout. A row shows that checkout's Changes.
    pub(super) fn render(
        &self,
        current: Option<&WorktreeRepositorySelection>,
        names: &CheckoutNames,
        folder: &str,
        folder_path: &str,
        cx: &Context<RepositoryPane>,
    ) -> (usize, Div) {
        let mut total = 0;
        let mut list = div()
            .id("repository-worktree-list")
            .min_h_0()
            .overflow_y_scroll();
        if let Some(inventory) = self.inventory.as_ref() {
            if inventory.repository_present {
                total += 1;
                list = list.child(self.row(
                    "repository-worktree-primary",
                    names.primary(folder),
                    Some(folder_path.to_owned()),
                    Some(if current.is_none() {
                        "changes"
                    } else {
                        "primary"
                    }),
                    || RepositoryAction::ReviewPrimary,
                    cx,
                ));
                for checkout in &inventory.linked {
                    let (LinkedCheckout::Ready { path }, Some(observation)) =
                        (&checkout.checkout, &checkout.observation)
                    else {
                        continue;
                    };
                    if !can_review(inventory, checkout) && !can_adopt(inventory, checkout) {
                        continue;
                    }
                    let selected = current.is_some_and(|current| {
                        current.registration == checkout.registration
                            && &current.observation == observation
                    });
                    let target = checkout.clone();
                    total += 1;
                    list = list.child(self.row(
                        format!("repository-worktree-{:?}", checkout.registration),
                        names.linked(checkout),
                        Some(file_path_label(path)),
                        selected.then_some("changes"),
                        move || RepositoryAction::ReviewWorktree(Box::new(target.clone())),
                        cx,
                    ));
                }
            } else {
                list = list.child(
                    div()
                        .px_4()
                        .py_2()
                        .text_color(cx.theme().muted_foreground)
                        .child("No Git repository"),
                );
            }
        }
        let shown = div()
            .flex()
            .flex_col()
            .min_h_0()
            .when_some(self.status.as_ref(), |pane, status| {
                pane.child(self.status_label(status, cx))
            })
            .child(list);
        (total, shown)
    }

    fn row(
        &self,
        id: impl Into<gpui_kit::ElementId>,
        name: String,
        path: Option<String>,
        tag: Option<&'static str>,
        action: impl Fn() -> RepositoryAction + 'static,
        cx: &Context<RepositoryPane>,
    ) -> Button {
        let theme = &cx.cate().app;
        let selected = tag == Some("changes");
        bind_button_action(
            chrome::row(id, theme.hover, cx)
                .w_full()
                .h(ui_px(if path.is_some() { 64.0 } else { 44.0 }))
                .px_4()
                .rounded(gpui_kit::px(0.0))
                .when(selected, |row| row.bg(theme.text_primary.opacity(0.07)))
                .accessibility_label(name.clone())
                .disabled(self.busy)
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(design::icon(Glyph::GitBranch).size(ui_px(12.0)).flex_none())
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .text_ellipsis_middle()
                                        .text_size(ui_px(13.0))
                                        .font_medium()
                                        .child(name),
                                )
                                .when_some(path, |column, path| {
                                    column.child(
                                        div()
                                            .mt_1()
                                            .text_size(ui_px(12.0))
                                            .text_ellipsis_middle()
                                            .text_color(theme.text_muted)
                                            .child(path),
                                    )
                                }),
                        )
                        .when_some(tag, |row, tag| {
                            row.child(
                                div()
                                    .flex_none()
                                    .text_size(ui_px(10.0))
                                    .text_color(if selected {
                                        theme.activity_green
                                    } else {
                                        theme.text_muted
                                    })
                                    .child(tag),
                            )
                        }),
                ),
            cx,
            move |view, _, cx| {
                (view.on_action)(action());
                cx.stop_propagation();
            },
        )
    }

    fn status_label(&self, status: &str, cx: &Context<RepositoryPane>) -> Div {
        div()
            .flex_none()
            .px_4()
            .py_2()
            .border_b(crate::native_ui::design::HAIRLINE)
            .border_color(cx.theme().border)
            .child(
                div()
                    .id("repository-worktree-status")
                    .role(Role::Label)
                    .aria_value(status.to_owned())
                    .min_w_0()
                    .text_sm()
                    .child(status.to_owned()),
            )
    }

    /// What the Pull Requests view tells about opening one of them.
    pub(super) fn pull_request_status(&self) -> Div {
        div()
            .flex_none()
            .when_some(self.status.as_ref(), |bar, status| {
                bar.px_4().py_2().child(
                    div()
                        .id("repository-worktree-status")
                        .role(Role::Label)
                        .aria_value(status.clone())
                        .min_w_0()
                        .text_sm()
                        .child(status.clone()),
                )
            })
    }
}
