//! The workspaces this window has open and does not show, and how it leaves
//! workspaces.

use super::super::workspace_sections::placement_changes_at;
use super::{super::leaving::StoppingWorkspace, *};
use cate_desktop::{
    BrowserPageHosts, ConnectionHints, OpenConnection, OpenWorkspace, OpenWorkspaces,
};
use tokio::sync::oneshot;

pub(super) struct KeptWorkspaces {
    open: OpenWorkspaces,
    /// The SSH prompts a kept machine workspace reconnects with.
    scopes: Vec<(DesktopWorkspace, Arc<ssh_prompt::Scope>)>,
}

pub(super) struct KeptSelection {
    pub connection: DesktopWorkspaceConnection,
    pub scope: Option<Arc<ssh_prompt::Scope>>,
    pub shown: oneshot::Sender<bool>,
    pub activity: Option<Arc<cate_desktop::AgentNotificationSnapshot>>,
}

/// Keeps the window snapshot's `kept` workspaces current, also when one
/// goes to "Not open" by time alone.
pub(super) async fn observe(
    mut open: watch::Receiver<BTreeMap<u64, OpenWorkspace>>,
    updates: watch::Sender<Snapshot>,
) -> std::convert::Infallible {
    loop {
        let kept = Arc::new(open.borrow_and_update().clone());
        let now = tokio::time::Instant::now();
        let moves = kept
            .values()
            .filter_map(|workspace| placement_changes_at(workspace.connection, now))
            .min();
        updates.send_modify(|snapshot| snapshot.kept = kept);
        let moved = async {
            match moves {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            changed = open.changed() => if changed.is_err() {
                std::future::pending::<()>().await;
            },
            () = moved => {}
        }
    }
}

/// How long the launch waits for the first screen before it reconnects the
/// workspaces that kept running.
const FIRST_SCREEN: std::time::Duration = std::time::Duration::from_secs(3);

/// Keeps the listed workspaces that ran on while the app was closed, one after
/// the other and only in the launch's first window.
pub(super) async fn reconnect_running(
    open: OpenWorkspaces,
    workspaces: &DesktopWorkspaces,
    mut snapshots: watch::Receiver<Snapshot>,
) -> std::convert::Infallible {
    if workspaces.takes_running() {
        let _ = tokio::time::timeout(
            FIRST_SCREEN,
            snapshots.wait_for(|snapshot| {
                !matches!(snapshot.screen, Screen::Starting | Screen::Opening { .. })
            }),
        )
        .await;
        for root in workspaces.listed_and_running().await.unwrap_or_default() {
            if !open.may_attach(&DesktopWorkspace::Local(root.clone())) {
                continue;
            }
            // The list still offers one that does not answer.
            if let Ok(Some(connection)) = workspaces.attach_running(&root).await {
                let _ = open.attach(connection);
            }
        }
    }
    std::future::pending().await
}

impl KeptWorkspaces {
    /// The same workspaces, for connections made in the background.
    pub fn connections(&self) -> OpenWorkspaces {
        self.open.clone()
    }

    pub fn new(hints: ConnectionHints, pages: BrowserPageHosts) -> Self {
        let mut open = OpenWorkspaces::new(hints);
        if pages.available() {
            open = open.with_pages(Arc::new(browser_page::KeptPages(pages)));
        }
        Self {
            open,
            scopes: Vec::new(),
        }
    }

    pub fn subscribe(&self) -> watch::Receiver<BTreeMap<u64, OpenWorkspace>> {
        self.open.subscribe()
    }

    pub fn can_show(&self, workspace: &DesktopWorkspace) -> bool {
        self.subscribe()
            .borrow()
            .values()
            .any(|open| &open.workspace == workspace && open.connection != OpenConnection::Ended)
    }

    pub async fn take_live(
        &mut self,
        workspace: &DesktopWorkspace,
        shown: oneshot::Sender<bool>,
    ) -> Option<Box<KeptSelection>> {
        if shown.is_closed() {
            return None;
        }
        let activity = self
            .subscribe()
            .borrow()
            .values()
            .find(|open| &open.workspace == workspace)
            .and_then(|open| open.activity.clone());
        let connection = match self.open.take_live(workspace).await {
            Ok(Some(connection)) => connection,
            _ => {
                let _ = shown.send(false);
                return None;
            }
        };
        let scope = self
            .scopes
            .iter()
            .position(|(key, _)| key == workspace)
            .map(|index| self.scopes.remove(index).1);
        let activity = activity.filter(|activity| {
            connection
                .client()
                .and_then(LocalReconnectSession::agent_notification_connection)
                .is_some_and(|(_, epoch)| activity.activity.cursor.epoch == epoch)
        });
        Some(Box::new(KeptSelection {
            connection,
            scope,
            shown,
            activity,
        }))
    }

    /// Keeps a workspace connected while the window shows another.
    pub async fn keep(
        &mut self,
        connection: DesktopWorkspaceConnection,
        scope: Option<Arc<ssh_prompt::Scope>>,
    ) -> io::Result<()> {
        let workspace = connection.location();
        let kept = Box::pin(self.open.keep(connection)).await;
        if let Some(scope) = scope {
            self.scopes.push((workspace, scope));
        }
        self.close_unused_scopes().await;
        kept
    }

    /// Ends the kept connection of a workspace the window shows again.
    pub async fn release(&mut self, workspace: &DesktopWorkspace) -> io::Result<()> {
        let released = self.open.release(workspace).await;
        self.close_unused_scopes().await;
        released
    }

    pub async fn leave(&mut self, workspace: &DesktopWorkspace) -> io::Result<()> {
        let left = self.open.leave(workspace).await;
        self.close_unused_scopes().await;
        left
    }

    /// The window goes away: a quit leaves every workspace on purpose, a
    /// restart for an update does not.
    pub async fn finish(&mut self, restarting: bool) -> io::Result<()> {
        let finished = if restarting {
            self.open.release_all().await
        } else {
            self.open.leave_all().await
        };
        self.close_unused_scopes().await;
        finished
    }

    async fn close_unused_scopes(&mut self) {
        let (used, unused) = std::mem::take(&mut self.scopes)
            .into_iter()
            .partition(|(workspace, _)| self.open.contains(workspace));
        self.scopes = used;
        for (_, scope) in unused {
            ssh_prompt::release(scope).await;
        }
    }

    /// Answers which of the `wanted` workspaces stop with running work once
    /// this window leaves them, the shown one included.
    pub async fn answer_leaving(
        &self,
        shown: Option<(&DesktopWorkspace, &mut LocalReconnectSession)>,
        wanted: Option<Vec<DesktopWorkspace>>,
        answer: oneshot::Sender<Vec<StoppingWorkspace>>,
    ) {
        let shown = async {
            let (workspace, client) = shown.filter(|(workspace, _)| {
                wanted
                    .as_ref()
                    .is_none_or(|wanted| wanted.contains(workspace))
            })?;
            Some((workspace.clone(), client.leave_outcome().await?))
        };
        let (shown, kept) = tokio::join!(shown, self.open.leave_outcomes(wanted.as_deref()));
        let stopping = shown
            .into_iter()
            .chain(kept)
            .filter(|(_, outcome)| outcome.stops && !outcome.work.is_empty())
            .map(|(workspace, outcome)| StoppingWorkspace {
                workspace,
                work: outcome.work,
            })
            .collect();
        let _ = answer.send(stopping);
    }
}

impl Owner {
    /// Leaves the kept ones of `closing` and drops all of them from the
    /// sidebar. The returned notice says why one is still listed.
    pub(super) async fn close_workspaces(
        &self,
        workspaces: &DesktopWorkspaces,
        open: &mut KeptWorkspaces,
        closing: &[DesktopWorkspace],
        remove: bool,
    ) -> Option<String> {
        let mut result = Ok(());
        for workspace in closing {
            let left = open.leave(workspace).await;
            let closed = workspaces.history().close(workspace).await.map(|_| ());
            result = result.and(closed).and(left);
        }
        let failure = result
            .and(self.refresh_history(workspaces).await)
            .err()
            .map(|error| error.to_string());
        if remove {
            return self
                .remove_workspaces(workspaces, closing)
                .await
                .or(failure);
        }
        failure
    }

    /// Handles a request that arrives while `opening` opens. True when it
    /// ends that opening.
    pub(super) async fn serve_while_opening(
        &self,
        workspaces: &DesktopWorkspaces,
        open: &mut KeptWorkspaces,
        next_open: &mut Option<NextOpen>,
        machine: Option<&Arc<RemoteMachine>>,
        opening: &DesktopWorkspace,
        request: Option<Request>,
    ) -> bool {
        let mut notice = None;
        let request = match request {
            Some(request) => {
                let served = Box::pin(self.serve_device(workspaces, request, &mut notice)).await;
                if notice.is_some() {
                    self.updates
                        .send_modify(|snapshot| snapshot.notice = notice);
                }
                let Some(request) = served else {
                    return false;
                };
                Some(request)
            }
            None => None,
        };
        match request {
            Some(Request::OpenSaved(workspace)) => {
                if workspace == *opening {
                    return false;
                }
                *next_open = Some(NextOpen::Saved(workspace));
                true
            }
            // They need no workspace, so the one opening gives way.
            Some(
                request @ (Request::Open(_)
                | Request::OpenMachineFolder(_)
                | Request::OpenComputerFolder(_)),
            ) => {
                *next_open = Some(NextOpen::Asked(Box::new(request)));
                true
            }
            Some(Request::AskLeaving {
                workspaces: wanted,
                answer,
            }) => {
                open.answer_leaving(None, wanted, answer).await;
                false
            }
            Some(Request::CloseWorkspaces {
                closing,
                next,
                remove,
            }) => {
                let closes = closing.contains(opening);
                if let Some(notice) = self
                    .close_workspaces(workspaces, open, &closing, remove)
                    .await
                {
                    eprintln!("cate-desktop: closing workspaces: {notice}");
                }
                if closes {
                    *next_open = next.map(NextOpen::Saved);
                }
                closes
            }
            Some(Request::Running { workspace, intent }) => {
                self.serve_running(workspaces, machine, workspace, intent);
                false
            }
            // Asked from the card of a refused folder that is tried again.
            Some(Request::OpenRunning(workspace)) => {
                *next_open = Some(NextOpen::Folder(workspace));
                true
            }
            Some(Request::ShowKeptWorkspace { workspace, shown }) => {
                if let Some(selected) = open.take_live(&workspace, shown).await {
                    *next_open = Some(NextOpen::Kept(workspace, selected));
                    true
                } else {
                    false
                }
            }
            request => Self::withdraws_open(&self.updates, request.as_ref()),
        }
    }
}
