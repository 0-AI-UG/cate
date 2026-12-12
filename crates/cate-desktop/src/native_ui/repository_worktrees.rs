use super::{RepositoryAction, RepositoryPane, bind_button_action, file_path_label};
use cate_protocol::{
    file_rpc::FilePath,
    repository_rpc::{
        CheckoutPullRequestRequest, InspectPullRequestRequest, LinkedCheckout, LinkedWorktree,
        PullRequestHead, WorktreeInventory, WorktreeRecord, WorktreeRepositorySelection,
    },
};
use gpui_kit::{
    Context, Div, Entity, Role,
    base::Disableable,
    component::{
        ActiveTheme,
        button::Button,
        input::{Input, InputState},
    },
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
    pub pull_request: Option<PullRequestForm>,
}

#[derive(Clone, PartialEq, Eq)]
pub(in crate::native_ui) enum PullRequestForm {
    Input,
    Review(Box<CheckoutPullRequestRequest>),
}

fn parse_pull_request_url(input: &str) -> Option<InspectPullRequestRequest> {
    let path = input.trim().strip_prefix("https://github.com/")?;
    let path = path.strip_suffix('/').unwrap_or(path);
    let mut components = path.split('/');
    let [owner, repository, "pull", number] = [
        components.next()?,
        components.next()?,
        components.next()?,
        components.next()?,
    ] else {
        return None;
    };
    let valid_component = |value: &str| {
        (1..=100).contains(&value.len())
            && !matches!(value, "." | "..")
            && value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
    };
    if components.next().is_some()
        || !valid_component(owner)
        || !valid_component(repository)
        || !number.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let number = number.parse().ok()?;
    (number != 0).then(|| InspectPullRequestRequest {
        repository: format!("{owner}/{repository}").to_ascii_lowercase(),
        number,
    })
}

pub(in crate::native_ui) fn pull_request_intent(
    selected: &InspectPullRequestRequest,
    observed: PullRequestHead,
) -> Option<CheckoutPullRequestRequest> {
    if observed.repository != selected.repository
        || observed.number != selected.number
        || observed.head.len() != 40
        || !observed
            .head
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return None;
    }
    Some(CheckoutPullRequestRequest {
        name: format!("pr-{}-{}", observed.number, observed.head),
        repository: observed.repository,
        number: observed.number,
        expected_head: observed.head,
    })
}

/// The checkout Cate made for a pull request of the workspace's origin.
pub(in crate::native_ui) fn pull_request_checkout(
    inventory: &WorktreeInventory,
    number: u32,
) -> Option<&LinkedWorktree> {
    let prefix = format!("pr-{number}-");
    inventory.linked.iter().find(|linked| {
        matches!(&linked.registration, FilePath::Utf8(name) if name.starts_with(&prefix))
            && can_review(inventory, linked)
    })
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
        cx: &Context<RepositoryPane>,
    ) -> Div {
        let mut list = div()
            .id("repository-worktree-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        if let Some(inventory) = self.inventory.as_ref() {
            if inventory.repository_present {
                list = list.child(self.row(
                    "repository-worktree-primary",
                    "Primary checkout".into(),
                    None,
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
                    list = list.child(self.row(
                        format!("repository-worktree-{:?}", checkout.registration),
                        file_path_label(&checkout.registration),
                        Some(path),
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
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .when_some(self.status.as_ref(), |pane, status| {
                pane.child(self.status_label(status, cx))
            })
            .child(list)
    }

    fn row(
        &self,
        id: impl Into<gpui_kit::ElementId>,
        name: String,
        path: Option<&FilePath>,
        tag: Option<&'static str>,
        action: impl Fn() -> RepositoryAction + 'static,
        cx: &Context<RepositoryPane>,
    ) -> Button {
        let muted = cx.theme().muted_foreground;
        bind_button_action(
            Button::new(id)
                .w_full()
                .accessibility_label(name.clone())
                .disabled(self.busy)
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(div().text_ellipsis_middle().child(name))
                                .when_some(path, |column, path| {
                                    column.child(
                                        div()
                                            .text_sm()
                                            .text_ellipsis_middle()
                                            .text_color(muted)
                                            .child(file_path_label(path)),
                                    )
                                }),
                        )
                        .when_some(tag, |row, tag| {
                            row.child(div().flex_none().text_xs().text_color(muted).child(tag))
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
            .border_b_1()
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

    /// The Repository overlay's Pull Requests view: the pull request
    /// checkout (Open Pull Request, then its form) and its status.
    pub(super) fn pull_requests(
        &self,
        pull_request_url: Option<&Entity<InputState>>,
        cx: &Context<RepositoryPane>,
    ) -> Div {
        let present = self
            .inventory
            .as_ref()
            .is_some_and(|inventory| inventory.repository_present);
        div()
            .flex()
            .flex_col()
            .min_h_0()
            .child(
                div()
                    .flex()
                    .flex_none()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .px_4()
                    .py_2()
                    .when(self.pull_request.is_none(), |bar| {
                        bar.child(bind_button_action(
                            Button::new("repository-open-pull-request")
                                .label("Open Pull Request")
                                .disabled(self.busy || !present),
                            cx,
                            |view, _, cx| {
                                (view.on_action)(RepositoryAction::PreparePullRequestCheckout);
                                cx.stop_propagation();
                            },
                        ))
                    })
                    .when_some(self.status.as_ref(), |bar, status| {
                        bar.child(
                            div()
                                .id("repository-worktree-status")
                                .role(Role::Label)
                                .aria_value(status.clone())
                                .min_w_0()
                                .text_sm()
                                .child(status.clone()),
                        )
                    }),
            )
            .when_some(self.pull_request.as_ref(), |pane, form| {
                pane.child(self.pull_request_form(form, pull_request_url, cx))
            })
    }

    fn pull_request_form(
        &self,
        form: &PullRequestForm,
        input: Option<&Entity<InputState>>,
        cx: &Context<RepositoryPane>,
    ) -> Div {
        let border = cx.theme().border;
        let dismiss = bind_button_action(
            Button::new("repository-dismiss-pull-request")
                .label("Cancel")
                .disabled(self.busy),
            cx,
            |view, _, cx| {
                (view.on_action)(RepositoryAction::DismissPullRequestCheckout);
                cx.stop_propagation();
            },
        );
        if let PullRequestForm::Review(request) = form {
            let request = (**request).clone();
            let heading = format!("{} #{}", request.repository, request.number);
            return div()
                .flex_none()
                .flex()
                .flex_col()
                .gap_2()
                .px_4()
                .py_2()
                .border_b_1()
                .border_color(border)
                .child(
                    div()
                        .text_sm()
                        .font_family("Menlo")
                        .child(format!("Commit {}", request.expected_head)),
                )
                .child(div().text_sm().child(heading))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(bind_button_action(
                            Button::new("repository-checkout-pull-request")
                                .label("Check Out Pull Request")
                                .disabled(self.busy),
                            cx,
                            move |view, _, cx| {
                                (view.on_action)(RepositoryAction::CheckoutPullRequest(
                                    request.clone(),
                                ));
                                cx.stop_propagation();
                            },
                        ))
                        .child(dismiss),
                );
        }
        let Some(input) = input.cloned() else {
            return div();
        };
        let invalid = parse_pull_request_url(&input.read(cx).value()).is_none();
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(border)
            .child(
                div().flex_1().min_w_0().child(
                    Input::new(&input)
                        .id("repository-pull-request-url")
                        .disabled(self.busy)
                        .aria_label("Public GitHub pull request URL"),
                ),
            )
            .child(bind_button_action(
                Button::new("repository-inspect-pull-request")
                    .label("Inspect Pull Request")
                    .disabled(self.busy || invalid),
                cx,
                move |view, _, cx| {
                    if let Some(selected) = parse_pull_request_url(&input.read(cx).value()) {
                        (view.on_action)(RepositoryAction::InspectPullRequest(selected));
                    }
                    cx.stop_propagation();
                },
            ))
            .child(dismiss)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pull_request_accepts_only_a_direct_https_github_url() {
        assert_eq!(
            parse_pull_request_url(" https://github.com/Owner/Project-1/pull/42/ "),
            Some(InspectPullRequestRequest {
                repository: "owner/project-1".into(),
                number: 42
            }),
        );
        for invalid in [
            "http://github.com/a/b/pull/1",
            "https://github.com.example/a/b/pull/1",
            "https://user@github.com/a/b/pull/1",
            "https://github.com/a/../pull/1",
            "https://github.com/a/b/issues/1",
            "https://github.com/a/b/pull/0",
            "https://github.com/a/b/pull/4294967296",
            "https://github.com/a/b/pull/1/files",
        ] {
            assert!(parse_pull_request_url(invalid).is_none(), "{invalid}");
        }
    }

    #[test]
    fn pull_request_intent_rejects_a_mismatched_observation() {
        let selected = InspectPullRequestRequest {
            repository: "owner/project".into(),
            number: 42,
        };
        let head = "a".repeat(40);
        let observed = PullRequestHead {
            repository: selected.repository.clone(),
            number: selected.number,
            head: head.clone(),
        };
        let intent = pull_request_intent(&selected, observed.clone()).unwrap();
        assert_eq!(intent.expected_head, head);
        assert_eq!(intent.name, format!("pr-42-{head}"));
        assert!(
            pull_request_intent(
                &selected,
                PullRequestHead {
                    number: 43,
                    ..observed.clone()
                }
            )
            .is_none()
        );
        assert!(
            pull_request_intent(
                &selected,
                PullRequestHead {
                    repository: "other/project".into(),
                    ..observed.clone()
                }
            )
            .is_none()
        );
        assert!(
            pull_request_intent(
                &selected,
                PullRequestHead {
                    head: "HEAD".into(),
                    ..observed
                }
            )
            .is_none()
        );
    }
}
