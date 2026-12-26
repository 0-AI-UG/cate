//! What the window shows on a workspace's way to showing (legacy
//! `WorkspaceGate`, `OpeningLoader`, `TrustQuestion`): the Cate logo, and
//! under it one card when there is something to decide or to know: the trust
//! question, a runtime update, why the open failed, or that the runtime
//! stopped. Plain waiting is the logo alone.

use super::{
    WorkspacesView,
    canvas::Covered,
    connection_blocker::GRACE,
    design::{
        self, ActiveCateTheme, kbd,
        list_nav::{ListKey, ListNav},
        metrics::{DIALOG_TOP, RADIUS_DIALOG, TEXT_MD, TEXT_TITLE, TEXT_XS},
        ui_px,
    },
    status_card::{Status, StatusAction},
    worker::{Request, SavedWorkspaceAction, Screen},
    workspace_label,
};
use cate_desktop::{ConnectionProblem, DesktopWorkspace};
use gpui_kit::{
    AnyElement, Context, FocusHandle, FontWeight, IntoElement, KeyDownEvent, Keystroke,
    ParentElement, Role, Styled, Task, Window, component::ActiveTheme, div, prelude::*, px,
    relative,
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

/// A card once shown stays up at least this long (Electron `MIN_CARD_MS`).
const MIN_CARD: Duration = Duration::from_millis(300);

/// The wait for a workspace that opens. It shows as the logo alone at first.
pub(super) struct OpeningWait {
    folder: DesktopWorkspace,
    /// When it says more than the logo; at once for what needs an answer.
    says_at: Instant,
    _redraw: Option<Task<()>>,
}

/// What plain waiting shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Waiting {
    Logo,
    /// The runtime does not answer yet: a card says so.
    Card,
    /// It answers and the workspace loads: the logo and its name.
    Named,
}

fn waiting(says_at: Option<Instant>, connected: bool, now: Instant) -> Waiting {
    match says_at {
        Some(says_at) if now >= says_at && connected => Waiting::Named,
        Some(says_at) if now >= says_at => Waiting::Card,
        _ => Waiting::Logo,
    }
}

/// How long what shows stays although the workspace is there.
fn held_for(says_at: Instant, now: Instant) -> Option<Duration> {
    (now >= says_at)
        .then(|| (says_at + MIN_CARD).saturating_duration_since(now))
        .filter(|left| !left.is_zero())
}

impl WorkspacesView {
    /// Follows the wait of a workspace from its first opening screen on.
    pub(super) fn follow_opening(&mut self, next: &Screen, cx: &mut Context<Self>) {
        let at_once = match next {
            Screen::Opening { .. } => false,
            Screen::Trust { .. }
            | Screen::OpeningRuntimeUpdate { .. }
            | Screen::OpeningFailed { .. }
            | Screen::RuntimeStopped { .. } => true,
            Screen::Starting | Screen::Welcome | Screen::Workspace { .. } | Screen::Unavailable => {
                self.opening_wait = None;
                return;
            }
        };
        let Some(folder) = next.folder() else { return };
        let now = Instant::now();
        if let Some(wait) = (self.opening_wait.as_mut()).filter(|wait| wait.folder == *folder) {
            if at_once {
                wait.says_at = wait.says_at.min(now);
            }
            return;
        }
        self.opening_wait = Some(OpeningWait {
            folder: folder.clone(),
            says_at: if at_once { now } else { now + GRACE },
            _redraw: (!at_once).then(|| {
                cx.spawn(async move |view, cx| {
                    cx.background_executor().timer(GRACE).await;
                    let _ = view.update(cx, |_, cx| cx.notify());
                })
            }),
        });
    }

    /// How long the opening screen stays before `next`, a workspace that is
    /// ready: a card or a name does not only flash.
    pub(super) fn hold_opening(
        &mut self,
        next: &Screen,
        cx: &mut Context<Self>,
    ) -> Option<Duration> {
        let left = match next {
            Screen::Workspace { .. } => {
                held_for(self.opening_wait.as_ref()?.says_at, Instant::now())?
            }
            _ => return None,
        };
        self.snapshot.opening_connected = true;
        cx.notify();
        Some(left)
    }

    fn waiting(&self) -> Waiting {
        waiting(
            self.opening_wait.as_ref().map(|wait| wait.says_at),
            self.snapshot.opening_connected,
            Instant::now(),
        )
    }

    /// The card over the opening surface, but for the trust question; none
    /// for plain waiting, which is the logo alone.
    pub(super) fn opening_status(&self) -> Option<Status> {
        Some(match &self.snapshot.screen {
            Screen::Opening { .. } if self.snapshot.updating.is_some() => self.updating_status()?,
            // An install on the machine takes long enough to show at once.
            Screen::Opening { .. } if let Some(install) = &self.snapshot.machine_install => {
                Status {
                    title: "Preparing workspace".into(),
                    message: Some("Setting up what this workspace needs to open.".into()),
                    progress: Some(install.shown()),
                    busy: true,
                    ..Status::default()
                }
            }
            Screen::Opening { .. } if self.waiting() == Waiting::Card => Status {
                title: "Opening workspace".into(),
                message: Some("Connecting to the workspace.".into()),
                busy: true,
                ..Status::default()
            },
            Screen::OpeningRuntimeUpdate { folder, control } => {
                self.runtime_update_status(folder, control)
            }
            Screen::OpeningFailed { folder, problem } => self.open_failed(folder, problem),
            // A paired runtime is started on its own machine.
            Screen::RuntimeStopped { folder, .. }
                if matches!(folder, DesktopWorkspace::Direct { .. }) =>
            {
                let reopen = folder.clone();
                Status {
                    title: "Workspace stopped".into(),
                    message: Some("It runs again when opened on its computer.".into()),
                    actions: vec![
                        StatusAction::new(
                            "retry-workspace-open",
                            "Try again",
                            move |view, _, cx| {
                                view.request(
                                    Request::SavedWorkspace(
                                        reopen.clone(),
                                        SavedWorkspaceAction::Open,
                                    ),
                                    cx,
                                )
                            },
                        ),
                        self.close_workspace_action(folder),
                    ],
                    ..Status::default()
                }
            }
            Screen::RuntimeStopped { folder, stopped } => {
                let (start, stopped) = (folder.clone(), stopped.clone());
                Status {
                    title: "Workspace stopped".into(),
                    message: Some("Its terminals and agents have ended.".into()),
                    actions: vec![StatusAction::new(
                        "start-workspace-runtime",
                        "Open Workspace",
                        move |view, _, cx| {
                            view.request(Request::StartRuntime(start.clone(), stopped.clone()), cx)
                        },
                    )],
                    ..Status::default()
                }
            }
            _ => return None,
        })
    }

    /// Keeps the card's keyboard: over a covered workspace it takes the
    /// workspace's, while one opens it takes it when nothing else has it.
    pub(super) fn follow_status_card(
        &mut self,
        status: Option<&Status>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let another = self.status_card.follow(status);
        self.hold_covered_keyboard(status, window, cx);
        if let Some((_, canvas)) = &self.canvas {
            let covered = self.covered().then(|| Covered {
                said: status.map(|status| (status.title.clone(), status.message.clone())),
            });
            canvas.update(cx, |canvas, cx| canvas.set_covered(covered, cx));
        }
        // The window's own focus while no canvas shows: what has the keyboard
        // and is not in there is gone.
        let screen = &self.screen_focus;
        if (another || screen.is_focused(window))
            && !self.covered()
            && status.is_some_and(|status| !status.actions.is_empty())
        {
            let focus = self.status_card.focus.clone();
            let (screen, sidebar) = (screen.clone(), self.sidebar_focus.clone());
            // After this frame, which is the first to draw the card.
            window.defer(cx, move |window, cx| {
                // The row that opened it hands it on; a field keeps it.
                if screen.is_focused(window)
                    || another && sidebar.is_focused(window)
                    || !screen.contains_focused(window, cx)
                {
                    window.focus(&focus, cx);
                }
            });
        }
    }

    /// Plain waiting: the logo, and with it the name once that takes longer.
    fn opening_logo(&self, cx: &Context<Self>) -> AnyElement {
        let theme = &cx.cate().app;
        let name = match &self.snapshot.screen {
            Screen::Opening { folder } if self.waiting() == Waiting::Named => {
                Some(format!("Opening {}", self.snapshot.history.name(folder)))
            }
            _ => None,
        };
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap_8()
            .child(design::logo(32.0, theme.text_muted))
            .children(name.map(|line| {
                div()
                    .id("workspace-opening-name")
                    .role(Role::Label)
                    .aria_label(line.clone())
                    .text_size(ui_px(TEXT_MD))
                    .text_color(theme.text_secondary)
                    .child(line)
            }))
            .into_any_element()
    }

    /// The opening surface of the shown screen; None outside opening.
    pub(super) fn opening_surface(
        &self,
        status: Option<&Status>,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let theme = cx.cate().app.clone();
        let (logo, card) = match &self.snapshot.screen {
            Screen::Welcome | Screen::Workspace { .. } | Screen::Unavailable => return None,
            Screen::Trust { request, folder } => {
                (None, Some(self.trust_card(*request, folder, cx)))
            }
            _ => match status {
                Some(status) => (None, Some(self.status_card(status, cx))),
                None => (Some(self.opening_logo(cx)), None),
            },
        };
        let notice = self.snapshot.notice.as_ref();
        // A card sits where every dialog sits; the logo and the quiet line of
        // a reconnect in the middle.
        let placed = matches!(self.snapshot.screen, Screen::Trust { .. })
            || status.is_some_and(|status| !status.compact);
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
                .map(|surface| {
                    if placed {
                        surface.child(div().flex_none().h(relative(DIALOG_TOP)))
                    } else {
                        surface.justify_center().py_6()
                    }
                })
                .gap_5()
                .px_4()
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

    /// The open that ended in a connection problem.
    fn open_failed(&self, folder: &DesktopWorkspace, problem: &ConnectionProblem) -> Status {
        let reopen = folder.clone();
        let retry = StatusAction::new("retry-workspace-open", "Try again", move |view, _, cx| {
            view.request(Request::RetryOpen(reopen.clone()), cx)
        });
        self.problem_status(folder, problem, retry)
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
                    .child("Trust lets this workspace run code on its computer."),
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
    fn a_short_wait_is_the_logo_then_a_card_until_the_runtime_answers() {
        let says_at = Instant::now();
        let before = says_at - Duration::from_millis(1);
        for connected in [false, true] {
            assert_eq!(waiting(Some(says_at), connected, before), Waiting::Logo);
        }
        assert_eq!(waiting(Some(says_at), false, says_at), Waiting::Card);
        assert_eq!(waiting(Some(says_at), true, says_at), Waiting::Named);
    }

    #[test]
    fn what_shows_stays_long_enough_to_read() {
        let says_at = Instant::now();
        let after = |millis| held_for(says_at, says_at + Duration::from_millis(millis));
        assert_eq!(held_for(says_at, says_at - Duration::from_millis(1)), None);
        assert_eq!(after(100), Some(Duration::from_millis(200)));
        assert_eq!(after(300), None);
    }
}
