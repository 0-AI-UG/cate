//! The branches of the Repository dialog (Electron `BranchPicker`): a click on
//! one checks it out, and each can be reviewed or deleted.

use super::{
    RepositoryAction, RepositoryPane, RepositorySources, bind_button_action,
    branch_cleanup_candidates, chrome,
    design::{self, Glyph},
    file_path_label, valid_branch_name,
};
use crate::native_ui::design::{ActiveCateTheme, ui_px};
use cate_protocol::repository_rpc::{Branch, BranchInventory, MAX_BRANCHES};
use gpui_kit::{
    AnyElement, Context, Div, Entity, IntoElement, Role, Window,
    base::Disableable,
    component::{
        Sizable,
        button::Button,
        input::{Input, InputEvent, InputState},
    },
    div,
    prelude::*,
    uniform_list,
};
use std::{ops::Range, sync::Arc};

const ROW_HEIGHT: f32 = 44.0;
const SHOWN_ROWS: usize = 9;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    Branch(usize),
    /// Above the branches of the remotes.
    Remote,
}

/// The branch as a person writes it: `main` and `origin/main`.
fn short_name(branch: &Branch) -> String {
    let name = file_path_label(&branch.name);
    name.strip_prefix("refs/heads/")
        .or_else(|| name.strip_prefix("refs/remotes/"))
        .unwrap_or(&name)
        .to_owned()
}

/// The local branches and then the remote ones whose name contains `filter`.
fn rows(inventory: &BranchInventory, filter: &str) -> Vec<Row> {
    let filter = filter.to_lowercase();
    let of = |remote: bool| {
        let filter = &filter;
        inventory
            .branches
            .iter()
            .enumerate()
            .filter(move |(_, branch)| {
                branch.remote == remote && short_name(branch).to_lowercase().contains(filter)
            })
            .map(|(index, _)| Row::Branch(index))
    };
    let mut rows: Vec<_> = of(false).collect();
    let local = rows.len();
    rows.extend(of(true));
    if rows.len() > local {
        rows.insert(local, Row::Remote);
    }
    rows
}

impl RepositoryPane {
    /// The filter lives as long as branches are shown.
    pub(super) fn sync_branch_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.snapshot.sources, Some(RepositorySources::Branches(_))) {
            self.branch_filter = None;
        } else if self.branch_filter.is_none() {
            let input =
                cx.new(|cx| InputState::new(window, cx).placeholder("Filter branches\u{2026}"));
            cx.subscribe(&input, |_, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            })
            .detach();
            self.branch_filter = Some(input);
        }
    }

    pub(super) fn branch_list(
        &self,
        inventory: &Arc<BranchInventory>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let muted = cx.cate().app.text_muted;
        let note = |text: String| div().text_xs().text_color(muted).child(text);
        let filter = self.branch_filter.as_ref();
        let wanted = filter.map(|filter| filter.read(cx).value());
        let shown = rows(inventory, wanted.as_deref().unwrap_or_default().trim());
        let unborn = inventory
            .current
            .as_ref()
            .filter(|_| inventory.repository_present && inventory.head.is_none())
            .map(|current| {
                let current = file_path_label(current);
                let name = current.strip_prefix("refs/heads/").unwrap_or(&current);
                note(format!("{name} (no commits yet)"))
            });
        let nothing = shown.is_empty() && unborn.is_none();
        let height = ui_px(ROW_HEIGHT) * shown.len().min(SHOWN_ROWS) as f32;
        let listed = Arc::clone(inventory);
        let list = uniform_list(
            "repository-branches",
            shown.len(),
            cx.processor(move |pane, range: Range<usize>, _, cx| {
                shown[range]
                    .iter()
                    .map(|row| match row {
                        Row::Branch(index) => {
                            pane.branch_row(&listed, &listed.branches[*index], cx)
                        }
                        Row::Remote => remote_heading(cx),
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .h(height);
        div()
            .flex()
            .flex_col()
            .children(self.branch_search(cx))
            .children(unborn)
            .child(list)
            .when(nothing, |list| {
                list.child(note(
                    if inventory.branches.is_empty() {
                        "No branches"
                    } else {
                        "No matching branches"
                    }
                    .into(),
                ))
            })
            .when(inventory.branches.len() >= MAX_BRANCHES, |list| {
                list.child(note(format!(
                    "Only the {MAX_BRANCHES} newest branches are listed."
                )))
            })
            .into_any_element()
    }

    fn branch_row(
        &self,
        inventory: &Arc<BranchInventory>,
        branch: &Branch,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = &cx.cate().app;
        let name = short_name(branch);
        let id = file_path_label(&branch.name);
        let current = inventory.current.as_ref() == Some(&branch.name);
        let idle = !self.snapshot.branch_mutating
            && self.snapshot.branch_cleanup.is_none()
            && self.snapshot.refresh_error.is_none();
        let act = |button: Button, action: fn(Checkout, Arc<BranchInventory>, Branch) -> Action| {
            let checkout = self.snapshot.checkout.clone();
            let inventory = Arc::clone(inventory);
            let branch = branch.clone();
            bind_button_action(button, cx, move |view, _, cx| {
                (view.on_action)(action(
                    checkout.clone(),
                    Arc::clone(&inventory),
                    branch.clone(),
                ));
                cx.stop_propagation();
            })
        };
        let check_out = act(
            chrome::row(
                format!("repository-branch-{id}"),
                gpui_kit::transparent_black(),
                cx,
            )
            .p_0()
            .w_full()
            .accessibility_label(name.clone())
            .disabled(!idle)
            .child(
                div()
                    .flex()
                    .w_full()
                    .min_w_0()
                    .items_center()
                    .gap_2()
                    .text_size(ui_px(13.0))
                    .text_color(if current {
                        theme.text_primary
                    } else {
                        theme.text_secondary
                    })
                    .child(design::icon(Glyph::GitBranch).size(ui_px(11.0)))
                    .child(div().min_w_0().truncate().child(name.clone())),
            ),
            |checkout, inventory, target| RepositoryAction::SwitchBranch {
                checkout,
                inventory,
                target,
            },
        );
        let same = inventory
            .head
            .as_ref()
            .is_none_or(|head| head == &branch.commit);
        let review = (!current).then(|| {
            act(
                design::icon_button(
                    format!("repository-review-branch-{id}"),
                    Glyph::GitCompare,
                    "Review branch against current",
                )
                .xsmall()
                .accessibility_label(format!("Review branch {name}"))
                .disabled(same),
                |checkout, inventory, branch| RepositoryAction::CompareBranch {
                    checkout,
                    inventory,
                    name: branch.name,
                },
            )
        });
        let delete = (!current && !branch.remote).then(|| {
            act(
                design::icon_button(
                    format!("repository-delete-branch-{id}"),
                    Glyph::Trash2,
                    "Delete branch",
                )
                .xsmall()
                .accessibility_label(format!("Delete branch {name}"))
                .disabled(!idle),
                |checkout, inventory, target| RepositoryAction::DeleteBranch {
                    checkout,
                    inventory,
                    target,
                },
            )
        });
        let group = format!("repository-branch-row-{id}");
        div()
            .id(group.clone())
            .group(group.clone())
            .w_full()
            .h(ui_px(ROW_HEIGHT))
            .flex()
            .items_center()
            .gap_1()
            .px_4()
            .border_b(crate::native_ui::design::HAIRLINE)
            .border_color(theme.border_subtle)
            .hover(|row| row.bg(theme.hover))
            .child(div().flex_1().min_w_0().child(check_out))
            .when(current, |row| {
                row.child(
                    div()
                        .flex_none()
                        .text_size(ui_px(9.0))
                        .text_color(theme.activity_green)
                        .child("current"),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_none()
                    // A local branch shows its buttons under the pointer.
                    .when(!branch.remote, |buttons| {
                        buttons
                            .opacity(0.0)
                            .group_hover(group, |buttons| buttons.opacity(1.0))
                    })
                    .children(review)
                    .children(delete),
            )
            .into_any_element()
    }
}

type Action = RepositoryAction;
type Checkout = Option<cate_protocol::repository_rpc::WorktreeRepositorySelection>;

fn filter_field(filter: &Entity<InputState>) -> Input {
    Input::new(filter)
        .id("repository-branch-filter")
        .aria_label("Filter branches")
}

impl RepositoryPane {
    /// The filter with what makes and cleans up branches, or the field for a
    /// new branch's name.
    fn branch_search(&self, cx: &Context<Self>) -> Option<Div> {
        let filter = self.branch_filter.as_ref()?;
        let theme = &cx.cate().app;
        let form = self.branch_input.as_ref();
        let naming = form.filter(|_| self.naming_branch);
        let row = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .p_3()
            .border_b(crate::native_ui::design::HAIRLINE)
            .border_color(theme.border_subtle)
            .bg(theme.surface[1].opacity(0.5));
        let toggle = |id: &'static str, glyph, label: &'static str| {
            bind_button_action(
                design::icon_button(id, glyph, label).size(ui_px(32.0)),
                cx,
                |view, _, cx| {
                    view.naming_branch = !view.naming_branch;
                    cx.notify();
                    cx.stop_propagation();
                },
            )
        };
        if let Some(form) = naming {
            let input = form.input.clone();
            let disabled = self.snapshot.branch_mutating
                || self.snapshot.refresh_error.is_some()
                || !valid_branch_name(input.read(cx).value().trim());
            let label = if self.snapshot.branch_mutating {
                "Updating branches…"
            } else {
                "Create and Switch"
            };
            let create = design::icon_button("repository-create-branch", Glyph::Check, label)
                .size(ui_px(24.0))
                .disabled(disabled);
            let name = Input::new(&input)
                .id("repository-branch-name")
                .small()
                .aria_label("Branch name");
            return Some(
                row.child(div().flex_1().min_w_0().child(name))
                    .child(bind_button_action(create, cx, move |view, _, cx| {
                        view.submit_branch(&input, cx);
                        cx.stop_propagation();
                    }))
                    .child(toggle("repository-cancel-branch", Glyph::Close, "Cancel")),
            );
        }
        let cleanup = form.and_then(|form| {
            branch_cleanup_candidates(&form.inventory).next()?;
            let checkout = form.checkout.clone();
            let inventory = Arc::clone(&form.inventory);
            let button = design::icon_button(
                "repository-branch-cleanup",
                Glyph::Trash2,
                "Clean Up Merged Branches",
            )
            .size(ui_px(32.0))
            .disabled(
                self.snapshot.branch_mutating
                    || self.snapshot.branch_cleanup.is_some()
                    || self.snapshot.refresh_error.is_some(),
            );
            Some(bind_button_action(button, cx, move |view, _, cx| {
                (view.on_action)(RepositoryAction::PrepareBranchCleanup {
                    checkout: checkout.clone(),
                    inventory: Arc::clone(&inventory),
                });
                cx.stop_propagation();
            }))
        });
        Some(
            row.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(chrome::field(filter_field(filter), cx)),
            )
            .children(form.map(|_| toggle("repository-new-branch", Glyph::Plus, "New branch")))
            .children(cleanup),
        )
    }
}

fn remote_heading(cx: &Context<RepositoryPane>) -> AnyElement {
    div()
        .id("repository-remote-branches")
        .role(Role::Heading)
        .aria_label("Remote")
        .h(ui_px(ROW_HEIGHT))
        .flex()
        .items_center()
        .px_2()
        .text_xs()
        .text_color(cx.cate().app.text_secondary)
        .child("Remote")
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_protocol::file_rpc::FilePath;

    #[test]
    fn the_filter_ignores_case_and_a_heading_stands_above_matching_remote_branches() {
        let branch = |name: &str, remote| Branch {
            name: FilePath::Utf8(name.into()),
            commit: "a".repeat(40),
            remote,
        };
        let inventory = BranchInventory {
            repository_present: true,
            current: None,
            head: None,
            branches: vec![
                branch("refs/remotes/origin/Topic", true),
                branch("refs/heads/topic", false),
                branch("refs/heads/main", false),
            ],
        };
        assert_eq!(
            rows(&inventory, ""),
            [Row::Branch(1), Row::Branch(2), Row::Remote, Row::Branch(0)]
        );
        assert_eq!(
            rows(&inventory, "TOP"),
            [Row::Branch(1), Row::Remote, Row::Branch(0)]
        );
        assert_eq!(rows(&inventory, "main"), [Row::Branch(2)]);
        // `heads` and `remotes` are no part of a name.
        assert!(rows(&inventory, "refs/").is_empty());
    }
}
