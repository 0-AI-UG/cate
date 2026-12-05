use super::{RepositoryAction, RepositoryPane, bind_button_action, file_path_label};
use cate_model::{
    Dock, DockId, Document, NodeId, Operation, Panel, PanelId, PanelKind, PlacementTarget, Rect,
    TERMINAL_DEFINITION, WindowId, WorktreeStatus,
};
use cate_protocol::{
    file_rpc::FilePath,
    repository_rpc::{
        CheckoutPullRequestRequest, CreateWorktreeRequest, ForgetWorktreeRequest,
        InspectPullRequestRequest, LinkedCheckout, LinkedWorktree, MergeWorktreeRequest,
        PullRequestHead, UpdateWorktreeRequest, WorktreeArchive, WorktreeArchiveState,
        WorktreeInventory, WorktreeRecord,
    },
};
use gpui_kit::{
    Context, Div, Entity, Role,
    base::{Disableable, StyledExt},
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

#[cfg(test)]
#[path = "phase2_desktop_workspace_worktree_create.rs"]
mod phase2_desktop_workspace_worktree_create;

#[derive(Clone, Default, PartialEq, Eq)]
pub(in crate::native_ui) struct WorktreeView {
    pub inventory: Option<Arc<WorktreeInventory>>,
    pub busy: bool,
    pub status: Option<String>,
    pub captured_head: Option<String>,
    pub create_retry: Option<CreateWorktreeRequest>,
    pub pull_request: Option<PullRequestForm>,
    pub integration_target: Option<Arc<WorktreeIntegration>>,
    pub removal_target: Option<Box<LinkedWorktree>>,
    pub restore_target: Option<Box<WorktreeArchive>>,
    pub forget_target: Option<Box<ForgetWorktreeRequest>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::native_ui) enum WorktreeIntegrationDirection {
    IntoPrimary,
    FromPrimary,
}

#[derive(Clone, PartialEq, Eq)]
pub(in crate::native_ui) enum WorktreeIntegration {
    Merge(MergeWorktreeRequest),
    Update(UpdateWorktreeRequest),
}

#[derive(Clone, PartialEq, Eq)]
pub(in crate::native_ui) enum PullRequestForm {
    Input,
    Review(Box<CheckoutPullRequestRequest>),
    Retry(Box<CheckoutPullRequestRequest>),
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

pub(in crate::native_ui) fn valid_worktree_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name.as_bytes()[0].is_ascii_alphanumeric()
        && name
            .bytes()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_'))
}

fn create_worktree_intent(name: &str, commit: &str) -> Option<CreateWorktreeRequest> {
    valid_worktree_name(name).then(|| CreateWorktreeRequest {
        name: name.to_owned(),
        commit: commit.to_owned(),
    })
}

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

pub(in crate::native_ui) fn can_remove(
    inventory: &WorktreeInventory,
    selected: &LinkedWorktree,
) -> bool {
    inventory.repository_present
        // Managed checkouts carry a Cate-owned Git lock that the runtime verifies.
        && selected.locked
        && selected.observation.is_some()
        && matches!(selected.checkout, LinkedCheckout::Ready { .. })
        && inventory.linked.contains(selected)
        && inventory.records.iter().any(|record| {
            matches!(record, WorktreeRecord::Managed { registration } if registration == &selected.registration)
        })
}

pub(in crate::native_ui) fn can_open_terminal(
    inventory: &WorktreeInventory,
    selected: &LinkedWorktree,
) -> bool {
    can_remove(inventory, selected)
        && matches!(
            selected.checkout,
            LinkedCheckout::Ready {
                path: FilePath::Utf8(_)
            }
        )
}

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

pub(in crate::native_ui) fn terminal_operation(
    document: &Document,
    selected: &LinkedWorktree,
    suffix: u128,
) -> Option<Operation> {
    let LinkedCheckout::Ready {
        path: FilePath::Utf8(path),
    } = &selected.checkout
    else {
        return None;
    };
    let mut bindings = document
        .worktrees
        .iter()
        .filter(|(_, worktree)| &worktree.path == path);
    let (worktree, record) = bindings.next()?;
    if record.status != WorktreeStatus::Ready || bindings.next().is_some() {
        return None;
    }
    let stack = DockId::new(format!("worktree-terminal-stack-{suffix:032x}")).ok()?;
    let target = if let Some((id, canvas)) = document.canvases.iter().next() {
        let size = TERMINAL_DEFINITION.default_size;
        let rect = Rect {
            x: canvas
                .nodes
                .values()
                .map(|node| node.rect.x + node.rect.width)
                .reduce(f64::max)
                .map_or(0.0, |right| right + 24.0),
            y: canvas
                .nodes
                .values()
                .map(|node| node.rect.y)
                .reduce(f64::min)
                .unwrap_or(0.0),
            width: size.width,
            height: size.height,
        };
        if !rect.is_valid() {
            return None;
        }
        PlacementTarget::CanvasNode {
            canvas: id.clone(),
            node: NodeId::new(format!("worktree-terminal-node-{suffix:032x}")).ok()?,
            stack,
            rect,
        }
    } else {
        let window = WindowId::main();
        match document
            .windows
            .get(&window)
            .and_then(|window| window.dock.as_ref())
        {
            Some(dock) => PlacementTarget::Tab {
                stack: front_stack(dock).clone(),
                index: 0,
            },
            None => PlacementTarget::Window { window, stack },
        }
    };
    Some(Operation::CreatePanel {
        id: PanelId::new(format!("worktree-terminal-{suffix:032x}")).ok()?,
        panel: Panel {
            kind: PanelKind::Terminal,
            title: TERMINAL_DEFINITION.default_title.into(),
            canvas: None,
            worktree: Some(worktree.clone()),
            fields: Default::default(),
        },
        target,
    })
}

fn front_stack(dock: &Dock) -> &DockId {
    match dock {
        Dock::Stack { id, .. } => id,
        Dock::Split { children, .. } => front_stack(&children[0]),
    }
}

pub(in crate::native_ui) fn can_restore(
    inventory: &WorktreeInventory,
    selected: &WorktreeArchive,
) -> bool {
    inventory.repository_present
        && selected.state == WorktreeArchiveState::Recoverable
        && selected.observation.is_some()
        && inventory.archives.contains(selected)
}

pub(in crate::native_ui) fn can_forget(
    inventory: &WorktreeInventory,
    selected: &ForgetWorktreeRequest,
) -> bool {
    inventory.repository_present
        && inventory.records.iter().any(|record| {
            matches!(record, WorktreeRecord::StaleAdoption { registration, observation }
                if registration == &selected.registration && observation == &selected.observation)
        })
}

fn record_status(record: &WorktreeRecord) -> &'static str {
    match record {
        WorktreeRecord::Managed { .. } => "Managed",
        WorktreeRecord::Creating { .. } => "Creation pending",
        WorktreeRecord::Adopted { .. } => "Adopted",
        WorktreeRecord::Stale { .. } | WorktreeRecord::StaleAdoption { .. } => {
            "Recorded checkout stale"
        }
    }
}

impl WorktreeView {
    pub(in crate::native_ui) fn confirming_checkout(&self) -> bool {
        self.integration_target.is_some()
            || self.removal_target.is_some()
            || self.restore_target.is_some()
            || self.forget_target.is_some()
            || self.pull_request.is_some()
    }

    pub(super) fn render(
        &self,
        name: Option<&Entity<InputState>>,
        pull_request_url: Option<&Entity<InputState>>,
        cx: &Context<RepositoryPane>,
    ) -> Div {
        let theme = cx.theme();
        let (border, muted) = (theme.border, theme.muted_foreground);
        let mut list = div()
            .id("repository-worktree-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        if let Some(inventory) = self.inventory.as_ref() {
            if !inventory.repository_present {
                list = list.child(
                    div()
                        .px_4()
                        .py_2()
                        .text_color(muted)
                        .child("No Git repository"),
                );
            } else if inventory.linked.is_empty() && inventory.records.is_empty() {
                list = list.child(
                    div()
                        .px_4()
                        .py_2()
                        .text_color(muted)
                        .child("No linked worktrees"),
                );
            }
            for checkout in &inventory.linked {
                let name = &checkout.registration;
                let recorded = inventory
                    .records
                    .iter()
                    .find(|record| record.registration() == name);
                let (path, checkout_status) = match &checkout.checkout {
                    LinkedCheckout::Ready { path } => (Some(path), None),
                    LinkedCheckout::Missing { path } => (Some(path), Some("Checkout missing")),
                    LinkedCheckout::Unverified => (None, Some("Checkout unverified")),
                };
                let adoption_status = match recorded {
                    Some(record) => Some(record_status(record)),
                    None if can_adopt(inventory, checkout) => Some("Available to adopt"),
                    None => None,
                };
                let status = [
                    adoption_status,
                    checkout_status,
                    checkout.locked.then_some("Git locked"),
                ]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · ");
                let mut row = worktree_row(name, path, status, cx).flex_wrap();
                let disabled = self.busy || self.confirming_checkout();
                if can_adopt(inventory, checkout) {
                    let target = Box::new(checkout.clone());
                    row = row.child(bind_button_action(
                        Button::new(format!("repository-adopt-worktree-{name:?}"))
                            .label("Adopt Worktree")
                            .accessibility_label(format!(
                                "Adopt Worktree {}",
                                file_path_label(name)
                            ))
                            .disabled(disabled),
                        cx,
                        move |view, _, cx| {
                            (view.on_action)(RepositoryAction::AdoptWorktree(target.clone()));
                            cx.stop_propagation();
                        },
                    ));
                } else if can_remove(inventory, checkout) {
                    let target = Box::new(checkout.clone());
                    row = row.child(bind_button_action(
                        Button::new(format!("repository-remove-worktree-{name:?}"))
                            .label("Remove Worktree")
                            .accessibility_label(format!(
                                "Remove Worktree {}",
                                file_path_label(name)
                            ))
                            .disabled(
                                disabled
                                    || self.captured_head.is_some()
                                    || self.create_retry.is_some(),
                            ),
                        cx,
                        move |view, _, cx| {
                            (view.on_action)(RepositoryAction::PrepareWorktreeRemoval(
                                target.clone(),
                            ));
                            cx.stop_propagation();
                        },
                    ));
                } else if let Some(record) = recorded {
                    row = self.stale_action(row, record, cx);
                }
                if can_open_terminal(inventory, checkout) {
                    let target = Box::new(checkout.clone());
                    row = row.child(bind_button_action(
                        Button::new(format!("repository-open-worktree-terminal-{name:?}"))
                            .label("Open Terminal")
                            .accessibility_label(format!(
                                "Open Terminal in {}",
                                file_path_label(name)
                            ))
                            .disabled(disabled),
                        cx,
                        move |view, _, cx| {
                            (view.on_action)(RepositoryAction::OpenWorktreeTerminal(
                                target.clone(),
                            ));
                            cx.stop_propagation();
                        },
                    ));
                }
                if can_review(inventory, checkout) {
                    let target = Box::new(checkout.clone());
                    row = row.child(bind_button_action(
                        Button::new(format!("repository-review-worktree-{name:?}"))
                            .label("Review Changes")
                            .accessibility_label(format!(
                                "Review Changes in {}",
                                file_path_label(name)
                            ))
                            .disabled(disabled),
                        cx,
                        move |view, _, cx| {
                            (view.on_action)(RepositoryAction::ReviewWorktree(target.clone()));
                            cx.stop_propagation();
                        },
                    ));
                    for (direction, id, label, accessible_label) in [
                        (
                            WorktreeIntegrationDirection::IntoPrimary,
                            "merge",
                            "Merge into Primary",
                            format!("Merge {} into Primary", file_path_label(name)),
                        ),
                        (
                            WorktreeIntegrationDirection::FromPrimary,
                            "update",
                            "Update from Primary",
                            format!("Update {} from Primary", file_path_label(name)),
                        ),
                    ] {
                        let target = Box::new(checkout.clone());
                        let inventory = Arc::clone(inventory);
                        row = row.child(bind_button_action(
                            Button::new(format!("repository-{id}-worktree-{name:?}"))
                                .label(label)
                                .accessibility_label(accessible_label)
                                .disabled(
                                    disabled
                                        || self.captured_head.is_some()
                                        || self.create_retry.is_some(),
                                ),
                            cx,
                            move |view, _, cx| {
                                (view.on_action)(RepositoryAction::PrepareWorktreeIntegration {
                                    inventory: Arc::clone(&inventory),
                                    target: target.clone(),
                                    direction,
                                });
                                cx.stop_propagation();
                            },
                        ));
                    }
                }
                list = list.child(row);
            }
            for record in &inventory.records {
                let name = record.registration();
                if !inventory
                    .linked
                    .iter()
                    .any(|checkout| &checkout.registration == name)
                {
                    let row = worktree_row(name, None, record_status(record).into(), cx);
                    list = list.child(self.stale_action(row, record, cx));
                }
            }
            if !inventory.archives.is_empty() {
                list = list.child(
                    div()
                        .px_4()
                        .py_2()
                        .font_semibold()
                        .child("Worktree Archives"),
                );
                for archive in &inventory.archives {
                    let status = match archive.state {
                        WorktreeArchiveState::Pending => "Archive pending",
                        WorktreeArchiveState::Recoverable => "Recoverable archive",
                        WorktreeArchiveState::RestoreBlocked => "Archive restore blocked",
                        WorktreeArchiveState::Unverified => "Archive unverified",
                    };
                    let name = &archive.registration;
                    let mut row = worktree_row(name, None, status.into(), cx);
                    if can_restore(inventory, archive) {
                        let verify = Box::new(archive.clone());
                        let target = Box::new(archive.clone());
                        row = row.child(bind_button_action(
                            Button::new(format!("repository-verify-worktree-{name:?}"))
                                .label("Verify Archive")
                                .accessibility_label(format!(
                                    "Verify Archive {}",
                                    file_path_label(name)
                                ))
                                .disabled(
                                    self.busy
                                        || self.confirming_checkout()
                                        || self.captured_head.is_some()
                                        || self.create_retry.is_some(),
                                ),
                            cx,
                            move |view, _, cx| {
                                (view.on_action)(RepositoryAction::VerifyWorktreeArchive(
                                    verify.clone(),
                                ));
                                cx.stop_propagation();
                            },
                        ));
                        row = row.child(bind_button_action(
                            Button::new(format!("repository-restore-worktree-{name:?}"))
                                .label("Restore Worktree")
                                .accessibility_label(format!(
                                    "Restore Worktree {}",
                                    file_path_label(name)
                                ))
                                .disabled(
                                    self.busy
                                        || self.confirming_checkout()
                                        || self.captured_head.is_some()
                                        || self.create_retry.is_some(),
                                ),
                            cx,
                            move |view, _, cx| {
                                (view.on_action)(RepositoryAction::PrepareWorktreeRestore(
                                    target.clone(),
                                ));
                                cx.stop_propagation();
                            },
                        ));
                    }
                    list = list.child(row);
                }
            }
        }
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_3()
                    .px_4()
                    .py_2()
                    .border_b_1()
                    .border_color(border)
                    .child(bind_button_action(
                        Button::new("repository-refresh-worktrees")
                            .label("Refresh Worktrees")
                            .disabled(self.busy || self.confirming_checkout()),
                        cx,
                        |view, _, cx| {
                            (view.on_action)(RepositoryAction::Worktrees);
                            cx.stop_propagation();
                        },
                    ))
                    .when(
                        self.captured_head.is_none() && self.create_retry.is_none(),
                        |bar| {
                            bar.child(bind_button_action(
                                Button::new("repository-create-worktree")
                                    .label("Create Worktree")
                                    .disabled(
                                        self.busy
                                            || self.confirming_checkout()
                                            || !self.inventory.as_ref().is_some_and(|inventory| {
                                                inventory.repository_present
                                            }),
                                    ),
                                cx,
                                |view, _, cx| {
                                    (view.on_action)(RepositoryAction::PrepareWorktreeCreation);
                                    cx.stop_propagation();
                                },
                            ))
                        },
                    )
                    .when(
                        self.captured_head.is_none()
                            && self.create_retry.is_none()
                            && self.pull_request.is_none(),
                        |bar| {
                            bar.child(bind_button_action(
                                Button::new("repository-open-pull-request")
                                    .label("Open Pull Request")
                                    .disabled(
                                        self.busy
                                            || self.confirming_checkout()
                                            || !self.inventory.as_ref().is_some_and(|inventory| {
                                                inventory.repository_present
                                            }),
                                    ),
                                cx,
                                |view, _, cx| {
                                    (view.on_action)(RepositoryAction::PreparePullRequestCheckout);
                                    cx.stop_propagation();
                                },
                            ))
                        },
                    )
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
            .when_some(
                name.zip(self.captured_head.as_ref()),
                |pane, (name, commit)| pane.child(self.create_form(name, commit, cx)),
            )
            .when_some(self.create_retry.as_ref(), |pane, request| {
                pane.child(self.retry_form(request, cx))
            })
            .when_some(self.pull_request.as_ref(), |pane, form| {
                pane.child(self.pull_request_form(form, pull_request_url, cx))
            })
            .when_some(self.removal_target.as_deref(), |pane, target| {
                pane.child(self.removal_confirmation(target, cx))
            })
            .when_some(self.integration_target.as_ref(), |pane, target| {
                pane.child(self.integration_confirmation(target, cx))
            })
            .when_some(self.restore_target.as_deref(), |pane, target| {
                pane.child(self.restore_confirmation(target, cx))
            })
            .when_some(self.forget_target.as_deref(), |pane, target| {
                pane.child(self.forget_confirmation(target, cx))
            })
            .child(list)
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
                    .when(
                        self.captured_head.is_none() && self.pull_request.is_none(),
                        |bar| {
                            bar.child(bind_button_action(
                                Button::new("repository-open-pull-request")
                                    .label("Open Pull Request")
                                    .disabled(self.busy || self.confirming_checkout() || !present),
                                cx,
                                |view, _, cx| {
                                    (view.on_action)(RepositoryAction::PreparePullRequestCheckout);
                                    cx.stop_propagation();
                                },
                            ))
                        },
                    )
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
        if let PullRequestForm::Review(request) | PullRequestForm::Retry(request) = form {
            let label = if matches!(form, PullRequestForm::Retry(_)) {
                "Retry Checkout"
            } else {
                "Check Out Pull Request"
            };
            let request = (**request).clone();
            let heading = format!("{} #{}", request.repository, request.number);
            return self
                .form_shell(&request.expected_head, cx)
                .child(div().text_sm().child(heading))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(bind_button_action(
                            Button::new("repository-checkout-pull-request")
                                .label(label)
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
            .border_color(cx.theme().border)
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

    fn stale_action(&self, row: Div, record: &WorktreeRecord, cx: &Context<RepositoryPane>) -> Div {
        let WorktreeRecord::StaleAdoption {
            registration,
            observation,
        } = record
        else {
            return row;
        };
        let target = Box::new(ForgetWorktreeRequest {
            registration: registration.clone(),
            observation: observation.clone(),
        });
        row.child(bind_button_action(
            Button::new(format!("repository-forget-worktree-{registration:?}"))
                .label("Forget Worktree Record")
                .accessibility_label(format!(
                    "Forget Worktree Record {}",
                    file_path_label(registration)
                ))
                .disabled(
                    self.busy
                        || self.confirming_checkout()
                        || self.captured_head.is_some()
                        || self.create_retry.is_some(),
                ),
            cx,
            move |view, _, cx| {
                (view.on_action)(RepositoryAction::PrepareWorktreeForget(target.clone()));
                cx.stop_propagation();
            },
        ))
    }

    fn forget_confirmation(
        &self,
        target: &ForgetWorktreeRequest,
        cx: &Context<RepositoryPane>,
    ) -> Div {
        let name = file_path_label(&target.registration);
        let target = Box::new(target.clone());
        div()
            .flex_none().flex().flex_col().gap_2().px_4().py_2()
            .border_b_1().border_color(cx.theme().border)
            .child(div().font_semibold().child(format!("Forget worktree record for {name}?")))
            .child(div().text_sm().child(
                "Remove this adoption record from Cate’s worktree list. A repaired checkout can be adopted again."
            ))
            .child(
                div().flex().items_center().gap_2()
                    .child(bind_button_action(
                        Button::new("repository-confirm-forget-worktree").label("Confirm Forget Worktree Record"),
                        cx,
                        move |view, _, cx| {
                            (view.on_action)(RepositoryAction::ConfirmWorktreeForget(target.clone()));
                            cx.stop_propagation();
                        },
                    ))
                    .child(bind_button_action(
                        Button::new("repository-cancel-forget-worktree").label("Cancel Forget Worktree Record"),
                        cx,
                        |view, _, cx| {
                            (view.on_action)(RepositoryAction::CancelWorktreeForget);
                            cx.stop_propagation();
                        },
                    )),
            )
    }

    fn restore_confirmation(&self, target: &WorktreeArchive, cx: &Context<RepositoryPane>) -> Div {
        let name = file_path_label(&target.registration);
        let target = Box::new(target.clone());
        div()
            .flex_none().flex().flex_col().gap_2().px_4().py_2()
            .border_b_1().border_color(cx.theme().border)
            .child(div().font_semibold().child(format!("Restore worktree {name}?")))
            .child(div().text_sm().child(
                "Restore the checkout and its Git registration to their former locations. Both locations must be vacant."
            ))
            .child(
                div().flex().items_center().gap_2()
                    .child(bind_button_action(
                        Button::new("repository-confirm-restore-worktree").label("Confirm Restore Worktree"),
                        cx,
                        move |view, _, cx| {
                            (view.on_action)(RepositoryAction::ConfirmWorktreeRestore(target.clone()));
                            cx.stop_propagation();
                        },
                    ))
                    .child(bind_button_action(
                        Button::new("repository-cancel-restore-worktree").label("Cancel Worktree Restore"),
                        cx,
                        |view, _, cx| {
                            (view.on_action)(RepositoryAction::CancelWorktreeRestore);
                            cx.stop_propagation();
                        },
                    )),
            )
    }

    fn removal_confirmation(&self, target: &LinkedWorktree, cx: &Context<RepositoryPane>) -> Div {
        let name = file_path_label(&target.registration);
        let checkout_path = match &target.checkout {
            LinkedCheckout::Ready { path } => file_path_label(path),
            _ => return div(),
        };
        let target = Box::new(target.clone());
        div()
            .flex_none().flex().flex_col().gap_2().px_4().py_2()
            .border_b_1().border_color(cx.theme().border)
            .child(div().font_semibold().child(format!("Archive worktree {name}?")))
            .child(div().text_sm().text_ellipsis_middle().child(checkout_path))
            .child(div().text_sm().child(
                "The runtime archives a clean checkout with no bound panels. Local changes or bound panels prevent removal."
            ))
            .child(
                div().flex().items_center().gap_2()
                    .child(bind_button_action(
                        Button::new("repository-confirm-archive-worktree")
                            .label("Confirm Archive Worktree"),
                        cx,
                        move |view, _, cx| {
                            (view.on_action)(RepositoryAction::ConfirmWorktreeRemoval(target.clone()));
                            cx.stop_propagation();
                        },
                    ))
                    .child(bind_button_action(
                        Button::new("repository-cancel-remove-worktree").label("Cancel Worktree Removal"),
                        cx,
                        |view, _, cx| {
                            (view.on_action)(RepositoryAction::CancelWorktreeRemoval);
                            cx.stop_propagation();
                        },
                    )),
            )
    }

    fn integration_confirmation(
        &self,
        target: &Arc<WorktreeIntegration>,
        cx: &Context<RepositoryPane>,
    ) -> Div {
        let branch_label = |branch: &cate_protocol::repository_rpc::Branch| {
            let name = file_path_label(&branch.name);
            let name = name.strip_prefix("refs/heads/").unwrap_or(&name);
            let commit = branch.commit.get(..12).unwrap_or(&branch.commit);
            format!("{name} ({commit})")
        };
        let (source, destination, confirm_label, details) = match target.as_ref() {
            WorktreeIntegration::Merge(request) => (
                &request.source,
                &request.destination,
                "Confirm Merge into Primary",
                "The primary checkout must be clean.",
            ),
            WorktreeIntegration::Update(request) => (
                &request.primary,
                &request.linked,
                "Confirm Update from Primary",
                "The linked checkout must be clean. Git leaves conflicts there for you to resolve.",
            ),
        };
        let source = branch_label(source);
        let destination = branch_label(destination);
        let title = format!("Merge {source} into {destination}?");
        let confirm = Arc::clone(target);
        let cancel = Arc::clone(target);
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_2()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .id("repository-worktree-integration-title")
                    .role(Role::Label)
                    .aria_value(title.clone())
                    .font_semibold()
                    .child(title),
            )
            .child(div().text_sm().child(details))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(bind_button_action(
                        Button::new("repository-confirm-worktree-integration").label(confirm_label),
                        cx,
                        move |view, _, cx| {
                            (view.on_action)(RepositoryAction::ConfirmWorktreeIntegration(
                                Arc::clone(&confirm),
                            ));
                            cx.stop_propagation();
                        },
                    ))
                    .child(bind_button_action(
                        Button::new("repository-cancel-worktree-integration").label("Cancel"),
                        cx,
                        move |view, _, cx| {
                            (view.on_action)(RepositoryAction::CancelWorktreeIntegration(
                                Arc::clone(&cancel),
                            ));
                            cx.stop_propagation();
                        },
                    )),
            )
    }

    fn create_form(
        &self,
        name: &Entity<InputState>,
        commit: &str,
        cx: &Context<RepositoryPane>,
    ) -> Div {
        let name = name.clone();
        let input = Input::new(&name)
            .id("repository-worktree-name")
            .aria_label("Worktree name");
        let invalid = !valid_worktree_name(&name.read(cx).value());
        let commit = commit.to_owned();
        self.form_shell(&commit, cx)
            .child(div().text_sm().child(
                "Use up to 64 lowercase letters, numbers, hyphens, or underscores. Start with a letter or number."
            ))
            .child(
                div().flex().items_center().gap_2()
                    .child(div().min_w_0().flex_1().child(input))
                    .child(bind_button_action(
                        Button::new("repository-confirm-create-worktree")
                            .label("Confirm Create Worktree")
                            .disabled(self.busy || invalid),
                        cx,
                        move |view, _, cx| {
                            if let Some(request) =
                                create_worktree_intent(&name.read(cx).value(), &commit)
                            {
                                (view.on_action)(RepositoryAction::CreateWorktree(request));
                            }
                            cx.stop_propagation();
                        },
                    ))
                    .child(self.dismiss_creation_button("Cancel Create Worktree", cx)),
            )
    }

    fn retry_form(&self, request: &CreateWorktreeRequest, cx: &Context<RepositoryPane>) -> Div {
        self.form_shell(&request.commit, cx).child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_ellipsis_middle()
                        .child(request.name.clone()),
                )
                .child(bind_button_action(
                    Button::new("repository-retry-create-worktree")
                        .label("Retry Create Worktree")
                        .disabled(self.busy),
                    cx,
                    |view, _, cx| {
                        (view.on_action)(RepositoryAction::RetryWorktreeCreation);
                        cx.stop_propagation();
                    },
                ))
                .child(self.dismiss_creation_button("Dismiss Create Worktree", cx)),
        )
    }

    fn form_shell(&self, commit: &str, cx: &Context<RepositoryPane>) -> Div {
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_2()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .text_sm()
                    .font_family("Menlo")
                    .child(format!("Commit {commit}")),
            )
    }

    fn dismiss_creation_button(&self, label: &'static str, cx: &Context<RepositoryPane>) -> Button {
        bind_button_action(
            Button::new("repository-dismiss-create-worktree")
                .label(label)
                .disabled(self.busy),
            cx,
            |view, _, cx| {
                (view.on_action)(RepositoryAction::DismissWorktreeCreation);
                cx.stop_propagation();
            },
        )
    }
}

fn worktree_row(
    name: &FilePath,
    path: Option<&FilePath>,
    status: String,
    cx: &Context<RepositoryPane>,
) -> Div {
    let theme = cx.theme();
    div()
        .flex()
        .items_center()
        .gap_3()
        .px_4()
        .py_2()
        .border_b_1()
        .border_color(theme.border)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(div().text_ellipsis_middle().child(file_path_label(name)))
                .when_some(path, |column, path| {
                    column.child(
                        div()
                            .text_sm()
                            .text_ellipsis_middle()
                            .text_color(theme.muted_foreground)
                            .child(file_path_label(path)),
                    )
                }),
        )
        .child(
            div()
                .flex_none()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(status),
        )
}

#[cfg(test)]
mod terminal_tests {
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
        assert!(valid_worktree_name(&intent.name));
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
    use cate_model::{Batch, CanvasId, Placement, Worktree, WorktreeId};

    fn setup() -> (LinkedWorktree, Document, WorktreeId) {
        let path = "/project/.cate/worktrees/test";
        let linked = LinkedWorktree {
            registration: FilePath::Utf8("test".into()),
            locked: true,
            checkout: LinkedCheckout::Ready {
                path: FilePath::Utf8(path.into()),
            },
            observation: Some("1".repeat(64)),
        };
        let mut document = Document::default();
        let id = WorktreeId::new("managed-test").unwrap();
        document.worktrees.insert(
            id.clone(),
            Worktree {
                path: path.into(),
                color: "green".into(),
                label: None,
                pr_number: None,
                status: WorktreeStatus::Ready,
            },
        );
        (linked, document, id)
    }

    fn apply(document: &mut Document, operation: Operation) {
        document
            .apply_batch(
                &Batch {
                    operations: vec![operation],
                    discard: Default::default(),
                },
                |_| Ok(()),
            )
            .unwrap();
    }

    #[test]
    fn worktree_terminal_requires_current_managed_observation_and_unique_ready_binding() {
        let (linked, mut document, id) = setup();
        let mut inventory = WorktreeInventory {
            repository_present: true,
            linked: vec![linked.clone()],
            records: vec![WorktreeRecord::Managed {
                registration: linked.registration.clone(),
            }],
            archives: vec![],
        };
        assert!(can_open_terminal(&inventory, &linked));
        inventory.linked[0].observation = Some("2".repeat(64));
        assert!(!can_open_terminal(&inventory, &linked));
        document.worktrees.get_mut(&id).unwrap().status = WorktreeStatus::Removing;
        assert!(terminal_operation(&document, &linked, 1).is_none());
        document.worktrees.get_mut(&id).unwrap().status = WorktreeStatus::Ready;
        document.worktrees.insert(
            WorktreeId::new("duplicate").unwrap(),
            document.worktrees[&id].clone(),
        );
        assert!(terminal_operation(&document, &linked, 1).is_none());
        document.worktrees.clear();
        assert!(terminal_operation(&document, &linked, 1).is_none());
    }

    #[test]
    fn worktree_terminal_places_a_bound_panel_in_the_visible_dock_or_canvas() {
        let (linked, mut document, worktree) = setup();
        for nonce in [1, 2] {
            let operation = terminal_operation(&document, &linked, nonce).unwrap();
            let Operation::CreatePanel { id, panel, .. } = &operation else {
                panic!("terminal creation")
            };
            assert_eq!(panel.worktree.as_ref(), Some(&worktree));
            let id = id.clone();
            apply(&mut document, operation);
            assert!(matches!(
                document.placements().unwrap()[&id],
                Placement::Window { index: 0, .. }
            ));
        }
        let canvas_id = CanvasId::new("fixture-canvas").unwrap();
        let stack =
            DockId::new("worktree-terminal-stack-00000000000000000000000000000001").unwrap();
        apply(
            &mut document,
            Operation::CreatePanel {
                id: PanelId::new("fixture-canvas").unwrap(),
                panel: Panel {
                    kind: PanelKind::Canvas,
                    title: "Canvas".into(),
                    canvas: Some(canvas_id.clone()),
                    worktree: None,
                    fields: Default::default(),
                },
                target: PlacementTarget::Tab { stack, index: 0 },
            },
        );
        let operation = terminal_operation(&document, &linked, 3).unwrap();
        let Operation::CreatePanel { id, .. } = &operation else {
            panic!("terminal creation")
        };
        let id = id.clone();
        apply(&mut document, operation);
        assert!(
            matches!(&document.placements().unwrap()[&id], Placement::Canvas { canvas, .. } if canvas == &canvas_id)
        );
        assert_eq!(document.panels[&id].worktree.as_ref(), Some(&worktree));
    }
}
