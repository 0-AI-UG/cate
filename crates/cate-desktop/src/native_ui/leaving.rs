//! What closing workspaces or quitting would end. Every
//! runtime decides for itself whether it stops once this window leaves it;
//! the window asks before work ends.

use super::{Screen, WorkspacesView, worker::Request, workspace_list::WorkspaceHistory};
use cate_client::{
    ComputerKind, LeaveVerb, forget_warning, remove_warning, stopping_warning, work_summary,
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

/// The message and detail to ask with before leaving `stopping`, or `None`
/// when leaving stops no running work.
pub(super) fn warning(
    stopping: &[StoppingWorkspace],
    history: &WorkspaceHistory,
    leaving: LeaveVerb,
) -> Option<(String, String)> {
    let named: Vec<_> = stopping
        .iter()
        .map(|stopping| cate_client::StoppingWorkspace {
            name: history.name(&stopping.workspace),
            work: stopping.work.clone(),
        })
        .collect();
    stopping_warning(&named, leaving)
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
        let (message, detail) = warning(stopping, &view.snapshot.history, LeaveVerb::Close)?;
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
                    let remove = false;
                    view.request(
                        Request::CloseWorkspaces {
                            closing,
                            next,
                            remove,
                        },
                        cx,
                    );
                });
            }
        })
        .detach();
    }
}

impl WorkspacesView {
    /// Drops a computer from this device, asking first: leaving its
    /// workspaces may end what runs there.
    pub(super) fn forget_computer(
        &mut self,
        key: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let history = &self.snapshot.history;
        let Some(computer) = (history.sidebar.iter())
            .map(|one| &one.computer)
            .find(|computer| computer.key == key)
        else {
            return;
        };
        let name = computer.name.clone();
        let paired = computer.kind == cate_client::ComputerKind::Paired;
        let on_it: Vec<_> = (history.listed.iter())
            .filter(|workspace| workspace.computer_key() == key)
            .cloned()
            .collect();
        let (answer, stopping) = oneshot::channel();
        self.request(
            Request::AskLeaving {
                workspaces: Some(on_it.clone()),
                answer,
            },
            cx,
        );
        cx.spawn_in(window, async move |view, cx| {
            let stopping = stopping.await.unwrap_or_default();
            let asked = view.update_in(cx, |view, window, cx| {
                let history = &view.snapshot.history;
                let stopping: Vec<_> = stopping
                    .iter()
                    .map(|one| cate_client::StoppingWorkspace {
                        name: history.name(&one.workspace),
                        work: one.work.clone(),
                    })
                    .collect();
                let (message, detail) = forget_warning(&name, paired, &stopping);
                window.prompt(
                    PromptLevel::Warning,
                    &message,
                    Some(&detail),
                    &["Forget", "Cancel"],
                    cx,
                )
            });
            let Ok(answer) = asked else {
                return;
            };
            if answer.await != Ok(0) {
                return;
            }
            let _ = view.update(cx, |view, cx| {
                let listed = &view.snapshot.history.listed;
                let next = view
                    .shown_workspace()
                    .and_then(|shown| next_after_close(listed, shown, &on_it));
                view.request(
                    Request::CloseWorkspaces {
                        closing: on_it,
                        next,
                        remove: false,
                    },
                    cx,
                );
                view.request(Request::ForgetComputer(key), cx);
            });
        })
        .detach();
    }

    /// Updates Cate on a computer, after saying what that ends.
    pub(super) fn update_computer(
        &mut self,
        key: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let history = &self.snapshot.history;
        let Some(one) = history.sidebar.iter().find(|one| one.computer.key == key) else {
            return;
        };
        // Over SSH and WSL the card of a workspace there asks and updates.
        if one.computer.kind != ComputerKind::This {
            let first = (history.listed.iter()).find(|workspace| workspace.computer_key() == key);
            if let Some(workspace) = first.cloned() {
                self.request(Request::OpenSaved(workspace), cx);
            }
            return;
        }
        let name = one.computer.name.clone();
        let running: Vec<_> = (one.workspaces.iter())
            .filter(|(_, row)| !row.work.is_empty())
            .map(|(_, row)| format!("{}: {}", row.name, work_summary(&row.work)))
            .collect();
        let mut detail =
            "This stops the terminals and agents of every workspace on it, for everyone."
                .to_owned();
        if !running.is_empty() {
            detail = format!("{detail}\n\nStill running:\n{}", running.join("\n"));
        }
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Update Cate on {name}?"),
            Some(&detail),
            &["Update and Restart", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |view, cx| {
            if answer.await != Ok(0) {
                return;
            }
            let _ = view.update(cx, |view, cx| {
                view.request(Request::UpdateComputer(key), cx);
            });
        })
        .detach();
    }

    /// Takes workspaces off the sidebar and their computers' lists, which ends
    /// what runs there, after asking. Their files stay.
    pub(super) fn remove_workspaces(
        &mut self,
        removing: Vec<DesktopWorkspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let history = &self.snapshot.history;
        // One its computer lists can only be removed while that is connected.
        let removing: Vec<_> = removing
            .into_iter()
            .filter(|workspace| history.changeable(workspace))
            .collect();
        let Some(first) = removing.first() else {
            return;
        };
        let computer = history
            .computer(first)
            .unwrap_or_else(|| "this computer".into());
        let stopping: Vec<_> = removing
            .iter()
            .map(|workspace| cate_client::StoppingWorkspace {
                name: history.name(workspace),
                work: history
                    .on_computer(workspace)
                    .map_or_else(Vec::new, |listed| listed.row.work.clone()),
            })
            .collect();
        let (message, detail) = remove_warning(&computer, &stopping);
        let answer = window.prompt(
            PromptLevel::Warning,
            &message,
            Some(&detail),
            &["Remove", "Cancel"],
            cx,
        );
        cx.spawn(async move |view, cx| {
            if answer.await != Ok(0) {
                return;
            }
            let _ = view.update(cx, |view, cx| {
                let listed = &view.snapshot.history.listed;
                let next = view
                    .shown_workspace()
                    .and_then(|shown| next_after_close(listed, shown, &removing));
                view.request(
                    Request::CloseWorkspaces {
                        closing: removing,
                        next,
                        remove: true,
                    },
                    cx,
                );
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
