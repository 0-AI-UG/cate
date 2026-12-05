//! The card over a workspace that cannot be used right now (legacy
//! `ConnectionBlocker`, `StatusCard`, `RuntimeMismatchCard`): a connection
//! that stopped retrying, a workspace engine that could not start, a runtime
//! update waiting for consent, or access the runtime refused. It covers the
//! main area only; the sidebar and other workspaces stay usable. The opening
//! surface (`workspace_opening`) shows the same cards before a workspace shows.

use super::{
    WorkspacesView, bind_button_action, connection_problem,
    design::{
        self, ActiveCateTheme, Glyph,
        metrics::{TEXT_MD, TEXT_XS},
        ui_px,
    },
    sidebar_menu,
    worker::{
        BLOCKED_STATUS, Request, RuntimeUpdateControl, STOPPED_STATUS, SavedWorkspaceAction, Screen,
    },
};
use cate_desktop::DesktopWorkspace;
use gpui_kit::{
    AnyElement, ClipboardItem, Context, FontWeight, IntoElement, ParentElement, Role, SharedString,
    Styled, div, prelude::*,
};

/// What the card says and offers.
pub(super) struct Status {
    pub title: SharedString,
    pub message: Option<String>,
    /// Shown under the message (an incompatible runtime's versions).
    pub lines: Vec<String>,
    pub details: Option<String>,
    pub icon: Glyph,
    pub actions: Vec<AnyElement>,
}

impl WorkspacesView {
    /// The blocking card of the shown workspace, if it is blocked.
    pub(super) fn connection_blocker(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let Screen::Workspace {
            folder,
            status,
            engine_recovery,
            connection_problem,
            runtime_update,
            ..
        } = &self.snapshot.screen
        else {
            return None;
        };
        let status = if let Some(problem) = connection_problem.as_deref() {
            let view = connection_problem::describe(problem);
            let folder = folder.clone();
            Status {
                title: view.title.into(),
                message: Some(view.message),
                lines: view.versions.into_iter().flatten().collect(),
                details: view.detail,
                icon: Glyph::CircleAlert,
                actions: vec![
                    self.status_action("workspace-retry-connection", "Try again", 0, cx, {
                        let folder = folder.clone();
                        move |view, cx| view.request(Request::RetryConnection(folder.clone()), cx)
                    }),
                    self.close_workspace_action(&folder, 1, cx),
                ],
            }
        } else if let Some(prompt) = engine_recovery.clone() {
            // Legacy has no engine rollback; this is its "Could not start"
            // state, whose Try again restores the engine that started.
            let restoring = folder.clone();
            Status {
                title: "Could not start".into(),
                message: Some("The runtime did not start.".into()),
                lines: Vec::new(),
                details: None,
                icon: Glyph::CircleAlert,
                actions: vec![
                    self.status_action(
                        "workspace-restore-engine",
                        "Try again",
                        0,
                        cx,
                        move |view, cx| {
                            view.request(
                                Request::RecoverEngine {
                                    folder: restoring.clone(),
                                    prompt: prompt.clone(),
                                },
                                cx,
                            )
                        },
                    ),
                    self.close_workspace_action(folder, 1, cx),
                ],
            }
        } else if let Some(control) = runtime_update.as_deref() {
            self.runtime_update_status(folder, control, cx)
        } else if matches!(*status, BLOCKED_STATUS | STOPPED_STATUS) {
            Status {
                title: (*status).into(),
                message: None,
                lines: Vec::new(),
                details: None,
                icon: Glyph::CircleAlert,
                actions: Vec::new(),
            }
        } else {
            return None;
        };
        Some(
            div()
                .id("connection-blocker")
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .bg(design::backdrop())
                .child(self.status_card(status, cx))
                .into_any_element(),
        )
    }

    /// The card for a runtime update waiting for consent, over a shown
    /// workspace or while one opens.
    pub(super) fn runtime_update_status(
        &self,
        folder: &DesktopWorkspace,
        control: &RuntimeUpdateControl,
        cx: &Context<Self>,
    ) -> Status {
        let release = &control.target.product;
        let target = control
            .target
            .build
            .as_ref()
            .and_then(|build| build.id.as_ref())
            .map_or_else(|| release.clone(), |id| format!("{release} ({id})"));
        let (folder, request) = (folder.clone(), control.request);
        Status {
            title: "Workspace update ready".into(),
            message: Some(format!(
                "{} updates to {target}. Stops terminals and agents for everyone.",
                self.snapshot.history.name(&folder)
            )),
            lines: Vec::new(),
            details: None,
            icon: Glyph::RefreshCw,
            actions: vec![
                bind_button_action(
                    design::primary_button("update-workspace-runtime", "Update and Stop Work…"),
                    cx,
                    move |view, _, cx| {
                        view.request(
                            Request::AnswerRuntimeUpdate {
                                folder: folder.clone(),
                                request,
                                approved: true,
                            },
                            cx,
                        )
                    },
                )
                .into_any_element(),
            ],
        }
    }

    /// One of the card's actions: the first is the main one (legacy
    /// `StatusCard` actions).
    pub(super) fn status_action(
        &self,
        id: &'static str,
        label: impl Into<SharedString>,
        index: usize,
        cx: &Context<Self>,
        run: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        let button = if index == 0 {
            design::primary_button(id, label)
        } else {
            design::button(id, label)
        };
        bind_button_action(button, cx, move |view, _, cx| run(view, cx)).into_any_element()
    }

    /// Close Workspace (legacy `closeWorkspace`): a listed workspace leaves
    /// the list, and a shown one gives way to its nearest neighbour; one
    /// never listed just stops opening.
    pub(super) fn close_workspace_action(
        &self,
        folder: &DesktopWorkspace,
        index: usize,
        cx: &Context<Self>,
    ) -> AnyElement {
        let folder = folder.clone();
        self.status_action(
            "close-workspace",
            "Close Workspace",
            index,
            cx,
            move |view, cx| {
                let listed = &view.snapshot.history.listed;
                if !listed.contains(&folder) {
                    view.request(Request::Back, cx);
                    return;
                }
                if matches!(view.snapshot.screen, Screen::Workspace { .. }) {
                    match sidebar_menu::next_after_close(listed, &folder) {
                        Some(next) => view.switch_workspace(next, cx),
                        None => view.request(Request::Back, cx),
                    }
                }
                view.request(
                    Request::SavedWorkspace(folder.clone(), SavedWorkspaceAction::Close),
                    cx,
                );
            },
        )
    }

    pub(super) fn status_card(&self, status: Status, cx: &Context<Self>) -> AnyElement {
        let theme = cx.cate().app.clone();
        let details_open = self.blocker_details_open;
        div()
            .id("connection-status-card")
            .role(Role::Group)
            .aria_label(status.title.clone())
            .w(ui_px(400.0))
            .flex()
            .flex_col()
            .gap(ui_px(10.0))
            .p_4()
            .rounded(ui_px(10.0))
            .border_1()
            .border_color(theme.border_subtle)
            .bg(theme.surface[1])
            .shadow_lg()
            .child(
                div()
                    .size(ui_px(36.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(ui_px(8.0))
                    .border_1()
                    .border_color(theme.border_subtle)
                    .text_color(theme.text_secondary)
                    .child(design::icon(status.icon).size(ui_px(18.0))),
            )
            .child(
                div()
                    .text_size(ui_px(18.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.text_primary)
                    .child(status.title),
            )
            .children(status.message.map(|message| {
                div()
                    .id("connection-status-message")
                    .role(Role::Label)
                    .aria_label(message.clone())
                    .text_size(ui_px(TEXT_MD))
                    .text_color(theme.text_secondary)
                    .child(message)
            }))
            .children(status.lines.into_iter().enumerate().map(|(index, line)| {
                div()
                    .id(("connection-status-line", index))
                    .role(Role::Label)
                    .aria_label(line.clone())
                    .text_size(ui_px(TEXT_XS))
                    .text_color(theme.text_muted)
                    .child(line)
            }))
            .when(!status.actions.is_empty(), |card| {
                card.child(div().pt_2().flex().gap_2().children(status.actions))
            })
            .children(status.details.map(|details| {
                let copied = details.clone();
                div()
                    .pt_3()
                    .border_t_1()
                    .border_color(theme.border_subtle)
                    .flex()
                    .flex_col()
                    .gap_2()
                    .text_size(ui_px(TEXT_XS))
                    .text_color(theme.text_muted)
                    .child(
                        bind_button_action(
                            gpui_kit::component::button::Button::new(
                                "connection-technical-details",
                            )
                            .label("Technical details")
                            .icon(design::icon(if details_open {
                                Glyph::ChevronDown
                            } else {
                                Glyph::ChevronRight
                            })),
                            cx,
                            |view, _, cx| {
                                view.blocker_details_open = !view.blocker_details_open;
                                cx.notify();
                            },
                        )
                        .into_any_element(),
                    )
                    .when(details_open, |section| {
                        section.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .p_3()
                                .rounded(ui_px(6.0))
                                .border_1()
                                .border_color(theme.border_subtle)
                                .child(
                                    div()
                                        .flex()
                                        .justify_between()
                                        .child("Connection diagnostic")
                                        .child(
                                            bind_button_action(
                                                gpui_kit::component::button::Button::new(
                                                    "copy-connection-diagnostic",
                                                )
                                                .label("Copy"),
                                                cx,
                                                move |_, _, cx| {
                                                    cx.write_to_clipboard(
                                                        ClipboardItem::new_string(copied.clone()),
                                                    )
                                                },
                                            )
                                            .into_any_element(),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_color(theme.text_secondary)
                                        .whitespace_normal()
                                        .child(details),
                                ),
                        )
                    })
            }))
            .into_any_element()
    }
}
