//! What closing workspaces or quitting would end. Every
//! runtime decides for itself whether it stops once this window leaves it;
//! the window asks before work ends.

use super::{
    Screen, WorkspacesView,
    worker::{Request, WorkspaceHistory},
};
use cate_desktop::DesktopWorkspace;
use cate_protocol::runtime_rpc::RunningWork;
use gpui_kit::{AsyncWindowContext, Context, PromptLevel, WeakEntity, Window};
use tokio::sync::oneshot;

/// A workspace that stops once this window leaves it, with work that ends.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct StoppingWorkspace {
    pub workspace: DesktopWorkspace,
    pub work: Vec<RunningWork>,
}

impl StoppingWorkspace {
    /// A paired device cannot start the workspace again.
    fn starts_again(&self) -> bool {
        !matches!(self.workspace, DesktopWorkspace::Direct { .. })
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Leaving {
    Close,
    Quit,
}

/// "Claude, npm and 2 more".
pub(super) fn work_summary(work: &[RunningWork]) -> String {
    const SHOWN: usize = 3;
    let labels: Vec<_> = work.iter().map(|work| work.label.as_str()).collect();
    match labels.as_slice() {
        [] => String::new(),
        [only] => (*only).to_owned(),
        labels if labels.len() > SHOWN => format!(
            "{} and {} more",
            labels[..SHOWN].join(", "),
            labels.len() - SHOWN
        ),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

/// The message and detail to ask with before `name` stops for everyone
/// (Electron `stopWarning`).
pub(super) fn stop_warning(
    name: &str,
    work: &[RunningWork],
    starts_again: bool,
) -> (String, String) {
    let running = if work.is_empty() {
        String::new()
    } else {
        format!("Still running: {}. ", work_summary(work))
    };
    let ends = match work.len() {
        0 => "Its terminals and agents end",
        1 => "It ends",
        _ => "They end",
    };
    let again = if starts_again {
        ""
    } else {
        " Only its own computer can start it again."
    };
    (
        format!("Close {name}?"),
        format!("{running}{ends} for everyone in the workspace.{again}"),
    )
}

/// The message and detail to ask with before leaving `stopping`, or `None`
/// when leaving stops no running work.
pub(super) fn warning(
    stopping: &[StoppingWorkspace],
    history: &WorkspaceHistory,
    leaving: Leaving,
) -> Option<(String, String)> {
    let action = match leaving {
        Leaving::Close => "Closing",
        Leaving::Quit => "Quitting",
    };
    let (message, mut lines) = match stopping {
        [] => return None,
        [one] => (
            format!("{action} stops {}", history.name(&one.workspace)),
            vec![format!("Still running: {}.", work_summary(&one.work))],
        ),
        many => (
            format!("{action} stops {} workspaces", many.len()),
            std::iter::once("Still running:".to_owned())
                .chain(many.iter().map(|stopping| {
                    format!(
                        "{}: {}",
                        history.name(&stopping.workspace),
                        work_summary(&stopping.work)
                    )
                }))
                .collect(),
        ),
    };
    lines.push(String::new());
    let remote: Vec<_> = stopping
        .iter()
        .filter(|stopping| !stopping.starts_again())
        .map(|stopping| history.name(&stopping.workspace))
        .collect();
    if !remote.is_empty() {
        lines.push(format!(
            "{} can only be started again on {} own computer.",
            remote.join(", "),
            if remote.len() == 1 { "its" } else { "their" }
        ));
    }
    lines.push("Keep workspaces running via Availability → After closing.".to_owned());
    Some((message, lines.join("\n")))
}

/// The workspace to show once the shown one closes with the others of
/// `closing`: the nearest one left after it in the list, else before it.
pub(super) fn next_after_close(
    listed: &[DesktopWorkspace],
    shown: &DesktopWorkspace,
    closing: &[DesktopWorkspace],
) -> Option<DesktopWorkspace> {
    if !closing.contains(shown) {
        return None;
    }
    let index = listed.iter().position(|workspace| workspace == shown)?;
    let stays = |workspace: &&DesktopWorkspace| !closing.contains(workspace);
    listed[index + 1..]
        .iter()
        .find(stays)
        .or_else(|| listed[..index].iter().rev().find(stays))
        .cloned()
}

/// Asks before closing stops running work; true to go ahead.
pub(super) async fn confirm(
    view: &WeakEntity<WorkspacesView>,
    stopping: &[StoppingWorkspace],
    cx: &mut AsyncWindowContext,
) -> bool {
    let asked = view.update_in(cx, |view, window, cx| {
        let (message, detail) = warning(stopping, &view.snapshot.history, Leaving::Close)?;
        Some(window.prompt(
            PromptLevel::Critical,
            &message,
            Some(&detail),
            &["Stop and Close", "Cancel"],
            cx,
        ))
    });
    match asked {
        Ok(Some(answer)) => answer.await == Ok(0),
        Ok(None) => true,
        Err(_) => false,
    }
}

impl WorkspacesView {
    /// The workspace whose screen shows, connected or not.
    pub(super) fn shown_workspace(&self) -> Option<&DesktopWorkspace> {
        self.snapshot.screen.folder()
    }

    /// The workspace whose canvas shows, so its contents can be used.
    pub(super) fn workspace_on_canvas(&self) -> Option<&DesktopWorkspace> {
        match &self.snapshot.screen {
            Screen::Workspace { folder, .. } => Some(folder),
            _ => None,
        }
    }

    /// Closes workspaces: this window leaves them, after asking when work
    /// would end, and they go from the sidebar. When the shown one closes,
    /// its nearest neighbour left in the list shows next.
    pub(super) fn close_workspaces(
        &mut self,
        closing: Vec<DesktopWorkspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (answer, stopping) = oneshot::channel();
        self.request(
            Request::AskLeaving {
                workspaces: Some(closing.clone()),
                answer,
            },
            cx,
        );
        cx.spawn_in(window, async move |view, cx| {
            let stopping = stopping.await.unwrap_or_default();
            if confirm(&view, &stopping, cx).await {
                let _ = view.update(cx, |view, cx| {
                    let next = view.shown_workspace().and_then(|shown| {
                        next_after_close(&view.snapshot.history.listed, shown, &closing)
                    });
                    view.request(Request::CloseWorkspaces { closing, next }, cx);
                });
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_protocol::runtime_rpc::WorkKind;

    fn stopping(workspace: DesktopWorkspace, labels: &[&str]) -> StoppingWorkspace {
        StoppingWorkspace {
            workspace,
            work: labels
                .iter()
                .map(|label| RunningWork {
                    kind: WorkKind::Commands,
                    label: (*label).to_owned(),
                    panel: None,
                })
                .collect(),
        }
    }

    #[test]
    fn closing_the_shown_workspace_shows_its_nearest_neighbour_left() {
        let [a, b, c] = ["/a", "/b", "/c"].map(|path| DesktopWorkspace::Local(path.into()));
        let listed = [a.clone(), b.clone(), c.clone()];
        let next = |shown: &DesktopWorkspace, closing: &[&DesktopWorkspace]| {
            let closing: Vec<_> = closing.iter().map(|closing| (*closing).clone()).collect();
            next_after_close(&listed, shown, &closing)
        };
        assert_eq!(next(&a, &[&a]), Some(b.clone()));
        assert_eq!(next(&b, &[&b]), Some(c.clone()));
        assert_eq!(next(&c, &[&c]), Some(b.clone()));
        assert_eq!(next(&b, &[&b, &c]), Some(a.clone()));
        assert_eq!(next(&a, &[&a, &b, &c]), None);
        assert_eq!(next(&a, &[&b]), None, "the shown workspace stays");
        assert_eq!(
            next_after_close(&listed[1..], &a, std::slice::from_ref(&a)),
            None
        );
    }

    #[test]
    fn stopping_names_the_work_that_ends_for_everyone() {
        let work = |labels: &[&str]| -> Vec<_> {
            labels
                .iter()
                .map(|label| RunningWork {
                    kind: WorkKind::Commands,
                    label: (*label).into(),
                    panel: None,
                })
                .collect()
        };
        assert_eq!(
            stop_warning("api", &work(&["npm"]), true),
            (
                "Close api?".into(),
                "Still running: npm. It ends for everyone in the workspace.".into()
            )
        );
        assert_eq!(
            stop_warning("api", &work(&["Claude", "npm"]), false).1,
            "Still running: Claude and npm. They end for everyone in the workspace. Only its own computer can start it again."
        );
        assert_eq!(
            stop_warning("api", &[], true).1,
            "Its terminals and agents end for everyone in the workspace."
        );
    }

    #[test]
    fn the_warning_names_the_work_that_ends_and_where_it_starts_again() {
        let history = WorkspaceHistory::default();
        let local = |path: &str| DesktopWorkspace::Local(path.into());
        assert_eq!(warning(&[], &history, Leaving::Close), None);
        assert_eq!(
            warning(
                &[stopping(local("/work/cate"), &["Claude", "npm"])],
                &history,
                Leaving::Close
            ),
            Some((
                "Closing stops cate".into(),
                "Still running: Claude and npm.\n\nKeep workspaces running via Availability → After closing.".into()
            ))
        );
        let shared = DesktopWorkspace::Direct { scope: [1; 32] };
        let name = history.name(&shared);
        let (message, detail) = warning(
            &[
                stopping(local("/work/api"), &["a", "b", "c", "d", "e"]),
                stopping(shared, &["vim"]),
            ],
            &history,
            Leaving::Quit,
        )
        .unwrap();
        assert_eq!(message, "Quitting stops 2 workspaces");
        assert_eq!(
            detail,
            format!(
                "Still running:\napi: a, b, c and 2 more\n{name}: vim\n\n{name} can only be started again on its own computer.\nKeep workspaces running via Availability → After closing."
            )
        );
    }
}
