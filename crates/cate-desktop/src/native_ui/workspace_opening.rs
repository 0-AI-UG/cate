//! What the window shows on a workspace's way to showing (legacy
//! `WorkspaceGate`, `OpeningLoader`, `TrustQuestion`): the Cate logo, and
//! under it one card when there is something to decide or to know: the trust
//! question, a runtime update, why the open failed, or that the runtime
//! stopped. Plain waiting is the logo alone.

use super::{
    WorkspacesView,
    connection_blocker::Status,
    connection_problem,
    design::{
        self, ActiveCateTheme, Glyph, kbd,
        list_nav::{ListKey, ListNav},
        metrics::{RADIUS_DIALOG, TEXT_MD, TEXT_TITLE, TEXT_XS},
        ui_px,
    },
    worker::{Request, SavedWorkspaceAction, Screen},
    workspace_label,
};
use cate_desktop::{ConnectionProblem, DesktopWorkspace};
use gpui_kit::{
    AnyElement, Context, FocusHandle, FontWeight, IntoElement, KeyDownEvent, Keystroke,
    ParentElement, Role, Styled, Window, component::ActiveTheme, div, prelude::*, px, relative,
};
use std::time::{Duration, Instant};

const TRUST_TITLE: &str = "Do you trust this workspace?";
/// The safe answer comes first and is active, so a stray Enter cannot trust.
const TRUST_ANSWERS: [&str; 2] = ["Don't open", "Trust and open"];
const DECLINE: usize = 0;
const TRUST: usize = 1;

/// The trust question on screen.
pub(super) struct TrustQuestion {
    request: u64,
    nav: ListNav,
    focus: FocusHandle,
}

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
            // An install on the machine takes long enough to show at once.
            Screen::Opening if self.snapshot.machine_install.is_some() => (
                None,
                Some(
                    div()
                        .flex()
                        .flex_col()
                        .child(self.status_card(
                            Status {
                                title: "Preparing workspace".into(),
                                message: Some(
                                    "Setting up what this workspace needs to open.".into(),
                                ),
                                lines: Vec::new(),
                                details: None,
                                icon: Glyph::RefreshCw,
                                actions: Vec::new(),
                            },
                            cx,
                        ))
                        .children(
                            self.snapshot
                                .machine_install
                                .as_ref()
                                .map(|install| install.view(&theme)),
                        )
                        .into_any_element(),
                ),
            ),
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
            Screen::Trust { request, folder } => {
                (None, Some(self.trust_card(*request, folder, cx)))
            }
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
        // The install's own lines say what its notice does.
        let notice = self
            .snapshot
            .notice
            .as_ref()
            .filter(|_| self.snapshot.machine_install.is_none());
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

    /// Asks a new trust question: it takes the keyboard once, when it shows.
    pub(super) fn focus_trust_question(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Screen::Trust { request, .. } = self.snapshot.screen else {
            self.trust_question = None;
            return;
        };
        if (self.trust_question.as_ref()).is_some_and(|question| question.request == request) {
            return;
        }
        let focus = cx.focus_handle().tab_stop(true);
        self.trust_question = Some(TrustQuestion {
            request,
            nav: ListNav::at(DECLINE),
            focus: focus.clone(),
        });
        // After this frame, which is the first to draw the card.
        window.defer(cx, move |window, cx| window.focus(&focus, cx));
    }

    fn trust_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let Some(question) = &mut self.trust_question else {
            return;
        };
        match trust_key(&mut question.nav, &event.keystroke, event.is_held) {
            Some(ListKey::Pick(index)) => {
                cx.stop_propagation();
                let request = question.request;
                self.answer_trust(request, index, cx);
            }
            Some(_) => {
                cx.stop_propagation();
                cx.notify();
            }
            None => {}
        }
    }

    fn answer_trust(&mut self, request: u64, index: usize, cx: &mut Context<Self>) {
        let trusted = index == TRUST;
        self.request(Request::AnswerTrust { request, trusted }, cx);
    }

    /// The trust question (Electron `WorkspaceTrustCard`): "Don't open" leaves
    /// the workspace closed; only "Trust and open" trusts it.
    fn trust_card(
        &self,
        request: u64,
        folder: &DesktopWorkspace,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.cate().app.clone();
        let label = workspace_label(folder);
        let question =
            (self.trust_question.as_ref()).filter(|question| question.request == request);
        let active = question.and_then(|question| question.nav.active);
        let rows = TRUST_ANSWERS.iter().enumerate().map(|(index, answer)| {
            div()
                .id(*answer)
                .role(Role::Button)
                .aria_label(*answer)
                .w_full()
                .rounded(ui_px(design::metrics::RADIUS))
                .px_2()
                .py_1()
                .text_size(ui_px(TEXT_MD))
                .text_color(theme.text_primary)
                .cursor_pointer()
                .when(active == Some(index), |row| {
                    row.bg(theme.hover).aria_active_descendant()
                })
                // Read with the first answer, so the question is heard.
                .when(index == DECLINE, |row| {
                    row.aria_description(format!("{TRUST_TITLE} {label}"))
                })
                .on_mouse_move(cx.listener(move |view, _, _, cx| {
                    if let Some(question) = &mut view.trust_question
                        && question.nav.active != Some(index)
                    {
                        question.nav.active = Some(index);
                        cx.notify();
                    }
                }))
                .on_click(cx.listener(move |view, _, _, cx| {
                    cx.stop_propagation();
                    view.answer_trust(request, index, cx);
                }))
                .child(*answer)
        });
        let hint = |key: &str, label: &'static str| {
            div()
                .flex()
                .items_center()
                .gap(ui_px(6.0))
                .child(kbd(key.to_owned(), cx))
                .child(label)
        };
        div()
            .id("workspace-trust")
            .role(Role::Group)
            .aria_label(TRUST_TITLE)
            .when_some(question, |card, question| card.track_focus(&question.focus))
            .on_key_down(cx.listener(|view, event, _, cx| view.trust_key(event, cx)))
            .w(ui_px(380.0))
            .max_w(relative(0.92))
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(ui_px(RADIUS_DIALOG))
            .border_1()
            .border_color(design::dialog_border())
            .bg(theme.surface[1])
            .shadow_lg()
            .child(
                div()
                    .px_4()
                    .pt_3()
                    .pb_1()
                    .child(
                        div()
                            .text_size(ui_px(TEXT_TITLE))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.text_primary)
                            .child(TRUST_TITLE),
                    )
                    .child(
                        div()
                            .id("trust-folder-path")
                            .role(Role::Label)
                            .aria_label(label.clone())
                            .font_family(cx.theme().mono_font_family.clone())
                            .text_size(ui_px(TEXT_XS))
                            .text_color(theme.text_muted)
                            .child(label.clone()),
                    ),
            )
            .child(
                div()
                    .px_4()
                    .pb_2()
                    .text_size(ui_px(TEXT_XS))
                    .text_color(theme.text_muted)
                    .child("Trust lets this workspace run code on its host."),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(1.0))
                    .px(ui_px(6.0))
                    .pb(ui_px(6.0))
                    .children(rows),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .border_t_1()
                    .border_color(design::dialog_border())
                    .px_4()
                    .py(ui_px(6.0))
                    .text_size(ui_px(11.5))
                    .text_color(theme.text_muted)
                    .child(hint("\u{2191}\u{2193}", "Navigate"))
                    .child(hint("Enter", "Select"))
                    .child(hint("Esc", TRUST_ANSWERS[DECLINE])),
            )
            .into_any_element()
    }
}

/// The keys of the trust card. No digits and no wrapping round: only a
/// deliberate pick trusts.
fn trust_key(nav: &mut ListNav, keystroke: &Keystroke, held: bool) -> Option<ListKey> {
    let edge = match keystroke.key.as_str() {
        "escape" if !keystroke.modifiers.modified() => return Some(ListKey::Pick(DECLINE)),
        "up" => DECLINE,
        "down" => TRUST,
        "home" | "end" => return nav.key(keystroke, &[true; 2]),
        // A held key that opened the workspace must not answer.
        "enter" if !held => return nav.key(keystroke, &[true; 2]),
        _ => return None,
    };
    if nav.active == Some(edge) {
        return None;
    }
    nav.key(keystroke, &[true; 2])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_trust_card_starts_on_the_safe_answer_and_only_a_deliberate_pick_trusts() {
        let mut nav = ListNav::at(DECLINE);
        let mut press = |key: &'static str, held| {
            let picked = trust_key(&mut nav, &Keystroke::parse(key).unwrap(), held);
            (picked, nav.active.unwrap())
        };
        assert_eq!(
            press("enter", false),
            (Some(ListKey::Pick(DECLINE)), DECLINE)
        );
        // Up stays on the safe answer, and no digit picks.
        assert_eq!(press("up", false), (None, DECLINE));
        assert_eq!(press("2", false), (None, DECLINE));
        assert_eq!(press("down", false), (Some(ListKey::Moved), TRUST));
        assert_eq!(press("down", false), (None, TRUST));
        assert_eq!(press("enter", true), (None, TRUST));
        assert_eq!(
            press("escape", false),
            (Some(ListKey::Pick(DECLINE)), TRUST)
        );
        assert_eq!(press("enter", false), (Some(ListKey::Pick(TRUST)), TRUST));
        assert_eq!(press("up", false), (Some(ListKey::Moved), DECLINE));
    }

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
