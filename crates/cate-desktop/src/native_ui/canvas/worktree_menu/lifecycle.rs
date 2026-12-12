//! The Worktrees menu's lifecycle controls (legacy `parallelWork`): the
//! "Create new worktree…" form, the rows' Update, Merge and Discard, the
//! confirmation the session prepares for a merge or discard, and its last
//! error. The canvas only asks; the workspace's worktree lifecycle session
//! calls the runtime.

use super::{
    super::{WorkspaceCanvas, terminal_close::close_asks},
    MenuRow, RowKey, WorktreeMenu,
};
use crate::native_ui::{
    bind_button_action,
    design::ActiveCateTheme,
    worker::Request,
    worktree_lifecycle::{DiscardTargets, WorktreeBusy, WorktreeIntent, WorktreeLifecycleScreen},
};
use cate_model::WorktreeId;
use gpui_kit::{
    AnyElement, Context, Entity, KeyDownEvent, MouseButton, Role, Subscription, Window,
    base::Disableable,
    component::{
        Icon, Sizable,
        button::{Button, ButtonVariants},
        input::{Input, InputEvent, InputState},
    },
    div,
    prelude::*,
};
use std::sync::Arc;

/// The open "Create new worktree…" form.
pub(super) struct CreateForm {
    input: Entity<InputState>,
    _events: Subscription,
}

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
        .filter(|candidate| menu.is_selected(&candidate.key))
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
            let created = menu.lifecycle.busy == Some(WorktreeBusy::Creating)
                && screen.busy.is_none()
                && screen.error.is_none();
            menu.lifecycle = Arc::clone(screen);
            // A created worktree closes the form, as legacy `onSubmit`.
            if created {
                menu.create = None;
            }
            cx.notify();
        }
    }

    /// Discarding `worktrees`, with their panels that ask before they close.
    pub(super) fn discard_request(
        &self,
        worktrees: &[WorktreeId],
        cx: &Context<Self>,
    ) -> DiscardTargets {
        let bound = self.document.panels.iter().filter(|(_, panel)| {
            panel
                .worktree
                .as_ref()
                .is_some_and(|id| worktrees.contains(id))
        });
        DiscardTargets {
            worktrees: worktrees.to_vec(),
            asking: bound
                .map(|(panel, _)| panel)
                .filter(|panel| {
                    close_asks(self.terminals.get(*panel)).is_some()
                        || self.unsaved_editor(panel, cx).is_some()
                })
                .cloned()
                .collect(),
        }
    }

    pub(super) fn send_worktree_intent(&mut self, intent: WorktreeIntent) {
        self.layout_send_failed = self
            .requests
            .try_send(Request::WorktreeLifecycle {
                folder: self.folder.clone(),
                intent,
            })
            .is_err();
    }

    fn begin_worktree_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editable_epoch().is_none() {
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Worktree name"));
        let events = cx.subscribe_in(&input, window, |view, input, event, window, cx| {
            if view
                .dock_state
                .worktree_menu
                .create
                .as_ref()
                .is_some_and(|form| &form.input == input)
                && matches!(event, InputEvent::PressEnter { .. })
            {
                view.submit_worktree_create(window, cx);
            }
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        self.terminal_focus = None;
        let menu = &mut self.dock_state.worktree_menu;
        menu.more = None;
        menu.create = Some(CreateForm {
            input,
            _events: events,
        });
        cx.notify();
    }

    fn submit_worktree_create(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.dock_state.worktree_menu.create.as_ref() else {
            return;
        };
        let name = form.input.read(cx).value().trim().to_owned();
        if name.is_empty() || self.dock_state.worktree_menu.lifecycle.busy.is_some() {
            return;
        }
        self.send_worktree_intent(WorktreeIntent::Create { name });
        cx.notify();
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
                        Button::new("canvas-worktree-error-dismiss")
                            .ghost()
                            .xsmall()
                            .icon(Icon::default().path("icons/close.svg"))
                            .accessibility_label("Dismiss"),
                        cx,
                        |view, _, cx| {
                            cx.stop_propagation();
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
                                move |view, _, cx| {
                                    cx.stop_propagation();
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
                                    .label(confirmation.confirm),
                                cx,
                                move |view, _, cx| {
                                    cx.stop_propagation();
                                    view.send_worktree_intent(WorktreeIntent::Confirm(Arc::clone(
                                        &confirm,
                                    )));
                                    cx.notify();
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

    /// The open create form (legacy `CreateWorktreeForm`): a name, then
    /// Create from the primary checkout's HEAD, or Cancel.
    pub(super) fn render_worktree_create(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let form = self.dock_state.worktree_menu.create.as_ref()?;
        let creating = self.dock_state.worktree_menu.lifecycle.busy == Some(WorktreeBusy::Creating);
        let muted = cx.cate().app.text_muted;
        let empty = form.input.read(cx).value().trim().is_empty();
        Some(
            div()
                .id("canvas-worktree-create-form")
                .role(Role::Group)
                .aria_label("Create new worktree")
                .p_1()
                .flex()
                .flex_col()
                .gap_1()
                .text_xs()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .capture_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        view.dock_state.worktree_menu.create = None;
                        view.focus.focus(window, cx);
                        cx.stop_propagation();
                        cx.notify();
                    }
                }))
                .child(
                    div()
                        .text_color(muted)
                        .child("New worktree from the primary checkout"),
                )
                .child(
                    Input::new(&form.input)
                        .small()
                        .disabled(creating)
                        .aria_label("Worktree name"),
                )
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap_1()
                        .child(bind_button_action(
                            Button::new("canvas-worktree-create-cancel")
                                .ghost()
                                .xsmall()
                                .label("Cancel")
                                .disabled(creating),
                            cx,
                            |view, window, cx| {
                                cx.stop_propagation();
                                view.dock_state.worktree_menu.create = None;
                                view.focus.focus(window, cx);
                                cx.notify();
                            },
                        ))
                        .child(bind_button_action(
                            Button::new("canvas-worktree-create-submit")
                                .primary()
                                .xsmall()
                                .label(if creating { "Creating…" } else { "Create" })
                                .disabled(creating || empty),
                            cx,
                            |view, window, cx| {
                                cx.stop_propagation();
                                view.submit_worktree_create(window, cx);
                            },
                        )),
                )
                .into_any_element(),
        )
    }
}
