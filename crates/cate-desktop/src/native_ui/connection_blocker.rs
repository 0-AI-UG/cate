//! A workspace whose runtime is not connected, for whatever reason, cannot be
//! used (Electron `ConnectionBlocker`): its panels take no pointer and no
//! keyboard until it is back. A dropped connection shows one quiet line for as
//! long as the workspace counts as in use, then the card with what helps. It
//! covers the main area only; the sidebar and other workspaces stay usable.
//! The opening surface (`workspace_opening`) shows the same cards before a
//! workspace shows.

use super::{
    WorkspacesView,
    connect_computer::ConnectRequest,
    connection_problem,
    design::{self, metrics::DIALOG_TOP},
    status_card::{Progress, Status, StatusAction},
    worker::{
        BLOCKED_STATUS, Request, RuntimeUpdateControl, RuntimeUpdateStep, STOPPED_STATUS, Screen,
    },
    workspace_sections::RECONNECT_GRACE,
};
use cate_client::{ConnectionFailure, work_summary};
use cate_desktop::{ConnectionOutage, ConnectionProblem, DesktopWorkspace};
use gpui_kit::{
    AnyElement, Context, FocusHandle, IntoElement, ParentElement, Styled, Task, Window, div,
    prelude::*, relative,
};
use std::{
    path::Path,
    time::{Duration, Instant, SystemTime},
};

/// A dip shorter than this shows nothing (Electron `GRACE_MS`).
pub(super) const GRACE: Duration = Duration::from_millis(400);

/// Said on a card that asks for an update.
const OTHERS_USABLE: &str = "Other workspaces stay usable";

fn update_line(from: &str, to: &str) -> String {
    format!("{from} \u{2192} {to}")
}

/// How often "Last connected 5 minutes ago" is looked at again.
const AGE: Duration = Duration::from_secs(30);

/// Keeps the covered workspace from the person.
pub(super) struct Cover {
    /// Holds the keyboard until the card shows.
    focus: FocusHandle,
    /// What had the keyboard, and gets it back.
    returns: Option<FocusHandle>,
    outage: Option<OutageShown>,
}

struct OutageShown {
    last_connected: SystemTime,
    since: Instant,
    _redraw: Task<()>,
}

/// How an outage shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OutageStage {
    Hidden,
    Line,
    Card,
}

fn outage_stage(shown_for: Duration, disconnected_for: Duration) -> OutageStage {
    if shown_for < GRACE {
        OutageStage::Hidden
    } else if disconnected_for < RECONNECT_GRACE {
        OutageStage::Line
    } else {
        OutageStage::Card
    }
}

pub(super) fn since(then: SystemTime) -> Duration {
    SystemTime::now().duration_since(then).unwrap_or_default()
}

impl Cover {
    pub fn new(cx: &mut Context<WorkspacesView>) -> Self {
        Self {
            focus: cx.focus_handle(),
            returns: None,
            outage: None,
        }
    }
}

/// Another folder on the machine of `workspace`.
fn beside(workspace: &DesktopWorkspace, folder: &Path) -> DesktopWorkspace {
    match workspace {
        DesktopWorkspace::Remote { target, .. } => DesktopWorkspace::Remote {
            target: target.clone(),
            folder: folder.to_string_lossy().into_owned(),
        },
        DesktopWorkspace::Local(_) | DesktopWorkspace::Direct { .. } => {
            DesktopWorkspace::Local(folder.to_owned())
        }
    }
}

impl WorkspacesView {
    /// Follows the outage of the shown workspace: it redraws when its line is
    /// due, when the line becomes the card, and as its age changes.
    pub(super) fn follow_outage(&mut self, next: &Screen, cx: &mut Context<Self>) {
        let outage = match next {
            Screen::Workspace { outage, .. } => outage.as_deref(),
            _ => None,
        };
        let Some(outage) = outage else {
            self.cover.outage = None;
            return;
        };
        let last_connected = outage.last_connected;
        if (self.cover.outage.as_ref()).is_some_and(|shown| shown.last_connected == last_connected)
        {
            return;
        }
        self.cover.outage = Some(OutageShown {
            last_connected,
            since: Instant::now(),
            _redraw: cx.spawn(async move |view, cx| {
                let mut wait = GRACE;
                loop {
                    cx.background_executor().timer(wait).await;
                    if view.update(cx, |_, cx| cx.notify()).is_err() {
                        return;
                    }
                    let left = RECONNECT_GRACE.saturating_sub(since(last_connected));
                    wait = if left.is_zero() {
                        AGE
                    } else {
                        left + Duration::from_millis(50)
                    };
                }
            }),
        });
    }

    /// Whether the shown workspace cannot be used now.
    pub(super) fn covered(&self) -> bool {
        matches!(
            &self.snapshot.screen,
            Screen::Workspace { outage, connection_problem, engine_recovery, runtime_update, status, .. }
                if outage.is_some()
                    || connection_problem.is_some()
                    || engine_recovery.is_some()
                    || runtime_update.is_some()
                    || self.snapshot.updating.is_some()
                    || matches!(*status, BLOCKED_STATUS | STOPPED_STATUS)
        )
    }

    /// What the cover of the shown workspace says; none while it is usable or
    /// a break is too short to mention.
    pub(super) fn cover_status(&self) -> Option<Status> {
        let Screen::Workspace {
            folder,
            status,
            engine_recovery,
            connection_problem,
            runtime_update,
            outage,
            ..
        } = &self.snapshot.screen
        else {
            return None;
        };
        let mut shown = if let Some(prompt) = engine_recovery.clone() {
            // Legacy has no engine rollback; this is its "Could not start"
            // state, whose Try again restores the engine that started. It
            // comes first: until then every dial fails.
            let restoring = folder.clone();
            Status {
                title: "Could not start".into(),
                message: Some("Cate did not start.".into()),
                actions: std::iter::once(StatusAction::new(
                        "workspace-restore-engine",
                        "Try again",
                        move |view, _, cx| {
                            view.request(
                                Request::RecoverEngine {
                                    folder: restoring.clone(),
                                    prompt: prompt.clone(),
                                },
                                cx,
                            )
                        },
                    ))
                    .chain(self.close_unlisted_action(folder))
                    .collect(),
                ..Status::default()
            }
        } else if let Some(problem) = connection_problem.as_deref() {
            let folder = folder.clone();
            let retry = StatusAction::new("workspace-retry-connection", "Try again", {
                let folder = folder.clone();
                move |view, _, cx| view.request(Request::RetryConnection(folder.clone()), cx)
            });
            self.problem_status(&folder, problem, retry)
        } else if let Some(updating) = self.updating_status() {
            updating
        } else if let Some(control) = runtime_update.as_deref() {
            self.runtime_update_status(folder, control)
        } else if let Some(outage) = outage.as_deref() {
            self.outage_status(folder, outage)?
        } else if matches!(*status, BLOCKED_STATUS | STOPPED_STATUS) {
            Status {
                title: (*status).into(),
                ..Status::default()
            }
        } else {
            return None;
        };
        shown.deliberate = true;
        Some(shown)
    }

    fn outage_status(
        &self,
        folder: &DesktopWorkspace,
        outage: &ConnectionOutage,
    ) -> Option<Status> {
        let shown = self.cover.outage.as_ref()?;
        let age = since(outage.last_connected);
        let stage = outage_stage(shown.since.elapsed(), age);
        if stage == OutageStage::Hidden {
            return None;
        }
        let compact = stage == OutageStage::Line;
        let view = connection_problem::offline(age, &outage.problem, folder);
        Some(Status {
            title: if compact {
                "Reconnecting".into()
            } else {
                view.title.into()
            },
            message: Some(view.message),
            details: view.detail,
            busy: compact,
            compact,
            actions: self.retry_only(folder),
            ..Status::default()
        })
    }

    /// What is wrong and what helps, for a shown workspace and for one that did
    /// not open. `retry` tries that one again.
    pub(super) fn problem_status(
        &self,
        folder: &DesktopWorkspace,
        problem: &ConnectionProblem,
        retry: StatusAction,
    ) -> Status {
        let view = connection_problem::describe(problem, folder);
        let close = self.close_unlisted_action(folder);
        let mut status = Status {
            title: view.title.into(),
            message: Some(view.message),
            details: view.detail,
            ..Status::default()
        };
        status.actions = match problem {
            ConnectionProblem::Incompatible { desktop, runtime }
                if connection_problem::newer(desktop, runtime) =>
            {
                status.message = Some(self.snapshot.history.name(folder));
                status.lines = vec![update_line(&desktop.product, &runtime.product)];
                status.note = Some(OTHERS_USABLE);
                vec![StatusAction::new(
                    "check-for-updates",
                    "Check for updates\u{2026}",
                    |view, window, cx| view.check_for_updates(window, cx),
                )]
            }
            // It also opens by itself once the running one has stopped.
            ConnectionProblem::Overlap { requested, active } => {
                let name = connection_problem::folder_name(active);
                let running = beside(folder, active);
                let (stopping, waiting) = (running.clone(), folder.clone());
                let stop = StatusAction::new(
                    "stop-running-workspace",
                    format!("Close {name} and open this"),
                    move |view, window, cx| {
                        view.stop_running(stopping.clone(), Some(waiting.clone()), window, cx)
                    },
                );
                // The folder lies inside the running workspace: open that one.
                let open = requested.starts_with(active).then(|| {
                    StatusAction::new(
                        "open-running-workspace",
                        format!("Open {name}"),
                        move |view, _, cx| view.request(Request::OpenRunning(running.clone()), cx),
                    )
                });
                [Some(stop), open, Some(self.remove_action(folder))]
                    .into_iter()
                    .flatten()
                    .collect()
            }
            ConnectionProblem::FolderMissing { .. } => vec![self.remove_action(folder), retry],
            ConnectionProblem::Failed {
                reason: ConnectionFailure::Denied,
                ..
            } if matches!(folder, DesktopWorkspace::Direct { .. }) => {
                let pair = StatusAction::new(
                    "pair-workspace-again",
                    "Pair again\u{2026}",
                    |view, _, cx| view.pair_again(cx),
                );
                [Some(pair), close].into_iter().flatten().collect()
            }
            _ => [Some(retry), close].into_iter().flatten().collect(),
        };
        status
    }

    /// The field for a new code.
    fn pair_again(&mut self, cx: &mut Context<Self>) {
        let folder = self.snapshot.screen.folder();
        if let Some(key) = folder.map(DesktopWorkspace::computer_key) {
            self.pair_again_with(&key, cx);
        }
    }

    pub(super) fn pair_again_with(&mut self, key: &str, cx: &mut Context<Self>) {
        let computer = self.snapshot.history.sidebar.iter();
        let computer = computer
            .map(|one| &one.computer)
            .find(|computer| computer.key == key)
            .map(|computer| computer.name.clone());
        let request = ConnectRequest {
            computer: computer.or_else(|| Some("that computer".into())),
            code: None,
        };
        self.open_connect(request, cx);
    }

    fn retry_only(&self, folder: &DesktopWorkspace) -> Vec<StatusAction> {
        let retry = folder.clone();
        let retry = StatusAction::new(
                "workspace-retry-connection",
                "Try again",
                move |view, _, cx| view.request(Request::RetryConnection(retry.clone()), cx),
            );
        [Some(retry), self.close_unlisted_action(folder)]
            .into_iter()
            .flatten()
            .collect()
    }

    /// Keeps the keyboard out of the covered workspace, and gives it back.
    pub(super) fn hold_covered_keyboard(
        &mut self,
        status: Option<&Status>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let on_card = self.status_card.focus.is_focused(window);
        // The opening screen may leave it with its window, gone by now.
        let held =
            on_card || self.cover.focus.is_focused(window) || self.screen_focus.is_focused(window);
        if !self.covered() {
            if let Some(returns) = self.cover.returns.take()
                && (held || window.focused(cx).is_none())
            {
                window.defer(cx, move |window, cx| window.focus(&returns, cx));
            } else if held && matches!(self.snapshot.screen, Screen::Workspace { .. }) {
                // The canvas takes it when nobody has it.
                window.blur(cx);
            }
            return;
        }
        let inside = (self.canvas.as_ref())
            .is_some_and(|(_, canvas)| canvas.read(cx).keyboard().contains_focused(window, cx));
        let target = if status.is_some() {
            &self.status_card.focus
        } else {
            &self.cover.focus
        };
        if inside {
            self.cover.returns = window.focused(cx);
        }
        if inside || held && !target.is_focused(window) {
            // After this frame, which is the first to draw the card.
            let target = target.clone();
            window.defer(cx, move |window, cx| window.focus(&target, cx));
        }
    }

    /// Lies over the shown workspace while it cannot be used.
    pub(super) fn connection_blocker(
        &self,
        status: Option<&Status>,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        self.covered().then(|| {
            let quiet = status.is_none_or(|status| status.compact);
            div()
                .id("connection-blocker")
                .absolute()
                .inset_0()
                .occlude()
                .track_focus(&self.cover.focus)
                .flex()
                .flex_col()
                .items_center()
                .when(!quiet, |cover| cover.bg(design::backdrop()))
                // Where every dialog sits.
                .child(div().flex_none().h(relative(DIALOG_TOP)))
                .children(status.map(|status| self.status_card(status, cx)))
                .into_any_element()
        })
    }

    /// The card for a runtime update waiting for consent, over a shown
    /// workspace or while one opens.
    pub(super) fn runtime_update_status(
        &self,
        folder: &DesktopWorkspace,
        control: &RuntimeUpdateControl,
    ) -> Status {
        let (folder, request) = (folder.clone(), control.request);
        let all = control.every_workspace;
        let history = &self.snapshot.history;
        let (title, message, lines) = if all {
            let key = folder.computer_key();
            let computer = (history.sidebar.iter()).find(|one| one.computer.key == key);
            let name = computer.map_or("The computer", |one| one.computer.name.as_str());
            let running = computer
                .into_iter()
                .flat_map(|one| &one.workspaces)
                .filter(|(_, row)| !row.work.is_empty())
                .map(|(_, row)| format!("{}: {}", row.name, work_summary(&row.work)));
            let lines = [
                control.versions(),
                "This stops the terminals and running agents of every workspace on it, \
                 for everyone."
                    .into(),
            ];
            (
                format!("Update Cate on {name}").into(),
                None,
                lines.into_iter().chain(running).collect(),
            )
        } else {
            let lines = vec![
                control.versions(),
                "This stops the workspace\u{2019}s terminals and running agents for everyone."
                    .into(),
            ];
            ("Update Cate".into(), Some(history.name(&folder)), lines)
        };
        Status {
            title,
            message,
            lines,
            failure: control.failure.clone(),
            note: (!all).then_some(OTHERS_USABLE),
            // It ends everybody's work.
            deliberate: true,
            actions: vec![StatusAction::new(
                "update-workspace-runtime",
                "Update and restart",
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
            )],
            ..Status::default()
        }
    }

    /// While an update runs, until the runtime answers again.
    pub(super) fn updating_status(&self) -> Option<Status> {
        let title = match self.snapshot.updating? {
            RuntimeUpdateStep::Updating => "Updating Cate",
            RuntimeUpdateStep::Reopening => "Restarting Cate there",
        };
        Some(Status {
            title: title.into(),
            busy: true,
            progress: Some(Progress::default()),
            ..Status::default()
        })
    }

    /// Only for a folder that never made it onto the list: its card is left
    /// this way. A listed workspace stays, whatever troubles its computer.
    pub(super) fn close_unlisted_action(&self, folder: &DesktopWorkspace) -> Option<StatusAction> {
        (!self.snapshot.history.listed.contains(folder)).then(|| {
            StatusAction::new("close-workspace", "Close Workspace", |view, _, cx| {
                view.request(Request::Back, cx)
            })
        })
    }

    /// For a workspace whose own folder is the trouble.
    fn remove_action(&self, folder: &DesktopWorkspace) -> StatusAction {
        let removed = folder.clone();
        self.close_unlisted_action(folder).unwrap_or_else(|| {
            StatusAction::new(
                "remove-workspace",
                "Remove Workspace\u{2026}",
                move |view, window, cx| view.remove_workspaces(vec![removed.clone()], window, cx),
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dropped_connection_shows_after_400_milliseconds_and_becomes_a_card_after_a_minute() {
        let ms = Duration::from_millis;
        for (shown, disconnected, stage) in [
            (ms(399), ms(399), OutageStage::Hidden),
            (ms(400), ms(400), OutageStage::Line),
            (ms(59_000), ms(59_999), OutageStage::Line),
            (ms(59_000), ms(60_000), OutageStage::Card),
            // The device slept meanwhile.
            (ms(400), ms(7_200_000), OutageStage::Card),
        ] {
            assert_eq!(outage_stage(shown, disconnected), stage, "{disconnected:?}");
        }
    }
}
