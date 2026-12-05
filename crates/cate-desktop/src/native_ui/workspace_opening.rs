//! What the window shows on a workspace's way to showing (legacy
//! `WorkspaceGate`, `OpeningLoader`, `TrustQuestion`): the Cate logo, and
//! under it one card when there is something to decide or to know: the trust
//! question, a runtime update, why the open failed, or that the runtime
//! stopped. Plain waiting is the logo alone.

use super::{
    WorkspacesView, bind_button_action,
    connection_blocker::Status,
    connection_problem,
    design::{
        self, ActiveCateTheme, Glyph,
        metrics::{TEXT_MD, TEXT_XS},
        ui_px,
    },
    worker::{Request, SavedWorkspaceAction, Screen},
    workspace_label,
};
use cate_desktop::{ConnectionProblem, DesktopWorkspace};
use gpui_kit::{
    AnyElement, Context, FontWeight, IntoElement, ParentElement, Role, Styled,
    component::ActiveTheme, div, prelude::*,
};
use std::time::{Duration, Instant};

const TRUST_TITLE: &str = "Do you trust this workspace?";

/// A wait shorter than this shows no card (legacy `GRACE_MS`).
const GRACE: Duration = Duration::from_millis(400);

fn opening_card_due(started: Option<Instant>, now: Instant) -> bool {
    started.is_some_and(|start| now.saturating_duration_since(start) >= GRACE)
}

impl WorkspacesView {
    /// Starts the grace of a workspace that begins opening; any other screen
    /// ends it.
    pub(super) fn follow_opening(&mut self, next: &Screen, cx: &mut Context<Self>) {
        if !matches!(next, Screen::Opening) {
            self.opening_grace = None;
            self.opening_started = None;
            return;
        }
        if matches!(self.snapshot.screen, Screen::Opening) {
            return;
        }
        self.opening_started = Some(Instant::now());
        self.opening_grace = Some(cx.spawn(async move |view, cx| {
            cx.background_executor().timer(GRACE).await;
            let _ = view.update(cx, |_, cx| cx.notify());
        }));
    }

    /// The opening surface of the shown screen; None outside opening.
    pub(super) fn opening_surface(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let theme = cx.cate().app.clone();
        let (logo, card) = match &self.snapshot.screen {
            // Legacy: plain waiting is the logo; a connection still not
            // made after the grace says so.
            Screen::Opening if opening_card_due(self.opening_started, Instant::now()) => (
                None,
                Some(self.status_card(
                    Status {
                        title: "Opening workspace".into(),
                        message: Some("Connecting to the workspace.".into()),
                        lines: Vec::new(),
                        details: None,
                        icon: Glyph::RefreshCw,
                        actions: Vec::new(),
                    },
                    cx,
                )),
            ),
            Screen::Starting | Screen::Opening => {
                (Some(design::logo(32.0, theme.text_muted)), None)
            }
            Screen::Trust { request, folder } => (
                Some(design::logo(24.0, theme.text_muted.opacity(0.5))),
                Some(self.trust_card(*request, folder, cx)),
            ),
            Screen::OpeningRuntimeUpdate { folder, control } => (
                None,
                Some(self.status_card(self.runtime_update_status(folder, control, cx), cx)),
            ),
            Screen::OpeningFailed { folder, problem } => (
                None,
                Some(self.status_card(self.open_failed(folder, problem, cx), cx)),
            ),
            Screen::RuntimeStopped { folder, stopped } => {
                let status = if matches!(folder, DesktopWorkspace::Direct { .. }) {
                    // A paired runtime is started on its own machine.
                    let reopen = folder.clone();
                    Status {
                        title: "Workspace stopped".into(),
                        message: Some("It runs again when opened on its machine.".into()),
                        lines: Vec::new(),
                        details: None,
                        icon: Glyph::CircleAlert,
                        actions: vec![
                            self.status_action(
                                "retry-workspace-open",
                                "Try again",
                                0,
                                cx,
                                move |view, cx| {
                                    view.request(
                                        Request::SavedWorkspace(
                                            reopen.clone(),
                                            SavedWorkspaceAction::Open,
                                        ),
                                        cx,
                                    )
                                },
                            ),
                            self.close_workspace_action(folder, 1, cx),
                        ],
                    }
                } else {
                    let (start, stopped) = (folder.clone(), stopped.clone());
                    Status {
                        title: "Workspace stopped".into(),
                        message: Some("Its terminals and agents have ended.".into()),
                        lines: Vec::new(),
                        details: None,
                        icon: Glyph::CircleAlert,
                        actions: vec![self.status_action(
                            "start-workspace-runtime",
                            "Open Workspace",
                            0,
                            cx,
                            move |view, cx| {
                                view.request(
                                    Request::StartRuntime(start.clone(), stopped.clone()),
                                    cx,
                                )
                            },
                        )],
                    }
                };
                (None, Some(self.status_card(status, cx)))
            }
            Screen::Welcome | Screen::Workspace { .. } | Screen::Unavailable => return None,
        };
        let notice = self.input_error.as_ref().or(self.snapshot.notice.as_ref());
        Some(
            div()
                .id("workspace-opening")
                .role(Role::Group)
                .aria_label("Opening")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_5()
                .px_4()
                .py_6()
                .children(logo)
                .children(card)
                .children(notice.map(|notice| {
                    div()
                        .w(ui_px(400.0))
                        .text_size(ui_px(TEXT_XS))
                        .text_color(theme.text_muted)
                        .child(notice.clone())
                }))
                .into_any_element(),
        )
    }

    /// The open that ended in a connection problem (legacy
    /// `ConnectionStatusCard` with `connectionActions`).
    fn open_failed(
        &self,
        folder: &DesktopWorkspace,
        problem: &ConnectionProblem,
        cx: &Context<Self>,
    ) -> Status {
        let view = connection_problem::describe(problem);
        let retry = {
            let folder = folder.clone();
            move |index| {
                let folder = folder.clone();
                self.status_action(
                    "retry-workspace-open",
                    "Try again",
                    index,
                    cx,
                    move |view, cx| view.request(Request::RetryOpen(folder.clone()), cx),
                )
            }
        };
        let actions = match problem {
            // The folder lies inside the running workspace: open that one.
            ConnectionProblem::Overlap { requested, active } if requested.starts_with(active) => {
                let running = active.clone();
                let name = running.file_name().map_or_else(
                    || running.display().to_string(),
                    |name| name.to_string_lossy().into_owned(),
                );
                vec![
                    self.status_action(
                        "open-running-workspace",
                        format!("Open {name}"),
                        0,
                        cx,
                        move |view, cx| view.request(Request::Open(running.clone()), cx),
                    ),
                    self.close_workspace_action(folder, 1, cx),
                ]
            }
            ConnectionProblem::Overlap { .. } => vec![self.close_workspace_action(folder, 0, cx)],
            ConnectionProblem::FolderMissing { .. } => {
                vec![self.close_workspace_action(folder, 0, cx), retry(1)]
            }
            _ => vec![retry(0), self.close_workspace_action(folder, 1, cx)],
        };
        Status {
            title: view.title.into(),
            message: Some(view.message),
            lines: view.versions.into_iter().flatten().collect(),
            details: view.detail,
            icon: Glyph::CircleAlert,
            actions,
        }
    }

    /// The trust question (legacy `WorkspaceTrustCard`): "Don't open" leaves
    /// the workspace closed; only "Trust and open" trusts it.
    fn trust_card(
        &self,
        request: u64,
        folder: &DesktopWorkspace,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.cate().app.clone();
        let label = workspace_label(folder);
        let answer = |id: &'static str, text: &'static str, trusted: bool| {
            let button = if trusted {
                design::primary_button(id, text)
            } else {
                design::button(id, text)
            };
            bind_button_action(button, cx, move |view, _, cx| {
                view.request(Request::AnswerTrust { request, trusted }, cx)
            })
        };
        div()
            .id("workspace-trust")
            .role(Role::Group)
            .aria_label(TRUST_TITLE)
            .w(ui_px(420.0))
            .rounded(ui_px(10.0))
            .border_1()
            .border_color(theme.border_subtle)
            .bg(theme.surface[1])
            .shadow_lg()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_4()
                    .pt_3()
                    .text_size(ui_px(TEXT_MD))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.text_primary)
                    .child(design::icon(Glyph::CircleAlert).text_color(cx.theme().warning))
                    .child(TRUST_TITLE),
            )
            .child(
                div()
                    .px_4()
                    .py_3()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .text_size(ui_px(TEXT_MD))
                            .text_color(theme.text_secondary)
                            .child(
                                "Trusting lets Cate run terminals, agents and git in this folder and apply the skills it ships in .cate/. A workspace's git config and files can run code on your machine through them.",
                            ),
                    )
                    .child(
                        div()
                            .id("trust-folder-path")
                            .role(Role::Label)
                            .aria_label(label.clone())
                            .px_2p5()
                            .py_2()
                            .rounded(ui_px(6.0))
                            .border_1()
                            .border_color(theme.border_subtle)
                            .bg(theme.surface[5])
                            .text_size(ui_px(TEXT_XS))
                            .text_color(theme.text_muted)
                            .child(label),
                    )
                    .child(
                        div()
                            .text_size(ui_px(TEXT_XS))
                            .text_color(theme.text_muted)
                            .child("Only open workspaces you would run code from. This is remembered per workspace."),
                    )
                    .child(
                        div()
                            .pt_2()
                            .flex()
                            .justify_end()
                            .gap_2()
                            .child(answer("decline-workspace-trust", "Don't open", false))
                            .child(answer("trust-workspace", "Trust and open", true)),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_opening_view_delays_its_status_card_for_400_milliseconds() {
        let start = Instant::now();
        assert!(!opening_card_due(Some(start), start));
        assert!(!opening_card_due(
            Some(start),
            start + Duration::from_millis(399)
        ));
        assert!(opening_card_due(
            Some(start),
            start + Duration::from_millis(400)
        ));
        assert!(!opening_card_due(None, start + Duration::from_millis(400)));
    }
}
