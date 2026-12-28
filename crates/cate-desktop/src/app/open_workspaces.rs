//! The workspaces a window opened and does not show. Each keeps its own
//! connection until the person closes it or quits, so
//! showing another workspace never looks like leaving. Nothing here starts a
//! runtime.

use super::{
    ConnectionHints, DesktopWorkspace, DesktopWorkspaceConnection, connection_hints::checked,
};
use crate::{
    AgentNotificationSnapshot, ConnectionProblem, DirectAccessCommand, DirectAccessResponse,
    LocalReconnectSession,
};
use cate_client::{PresenceView, ReconnectState};
use cate_model::Document;
use cate_protocol::{
    notification_rpc::NotificationSnapshot,
    presence_rpc::{Attention, PresenceEntry},
    runtime_rpc::{DirectNetworkMode, LeaveOutcome},
    terminal_rpc::TerminalCatalog,
};
use std::{
    collections::BTreeMap,
    io,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};
use tokio::{
    sync::{mpsc, oneshot, watch},
    task::JoinHandle,
    time::Instant,
};

/// How often a workspace that is not shown reads its terminals and who can
/// join it.
const TERMINAL_REFRESH: Duration = Duration::from_secs(3);

/// How long a reconnecting workspace has before it is left without asking.
const RECONNECT: Duration = Duration::from_millis(1500);

/// A kept workspace's connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenConnection {
    Connected,
    /// Not connected since then, and dialing again.
    Reconnecting {
        since: Instant,
    },
    /// Stopped, refused or of another version; it needs the person.
    Ended,
}

/// What a window knows of a workspace it opened and does not show.
#[derive(Clone)]
pub struct OpenWorkspace {
    pub workspace: DesktopWorkspace,
    pub connection: OpenConnection,
    /// The last confirmed document.
    pub document: Option<Arc<Document>>,
    /// Agent activity with its session catalog; none while disconnected.
    pub activity: Option<Arc<AgentNotificationSnapshot>>,
    /// The runtime's workspace warnings, once read.
    pub warnings: Option<Arc<NotificationSnapshot>>,
    /// Terminals with their foreground programs; none while disconnected.
    pub terminals: Option<Arc<TerminalCatalog>>,
    /// Why it needs the person, once it `Ended`.
    pub problem: Option<Arc<ConnectionProblem>>,
    pub sharing: OpenSharing,
}

/// Who else is in a workspace, and who can join it once read.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OpenSharing {
    pub others: Vec<PresenceEntry>,
    pub network: Option<DirectNetworkMode>,
}

pub type PagesFuture<'a> = std::pin::Pin<Box<dyn Future<Output = ()> + Send + 'a>>;

/// Serves the Browser pages asked of the workspaces a window does not show.
pub trait UnshownPages: Send + Sync {
    fn open(&self) -> Box<dyn UnshownWorkspacePages>;
}

/// Those of one kept workspace.
pub trait UnshownWorkspacePages: Send {
    /// Serves them after anything of the connection changed.
    fn reconcile<'a>(
        &'a mut self,
        connection: &'a mut DesktopWorkspaceConnection,
    ) -> PagesFuture<'a>;
    /// Waits for a page to have something to do. May be cancelled.
    fn wait(&mut self) -> PagesFuture<'_>;
    /// The connection ends, and with it the pages.
    fn close<'a>(&'a mut self, connection: &'a DesktopWorkspaceConnection) -> PagesFuture<'a>;
}

enum Command {
    WhenLeft(oneshot::Sender<Option<LeaveOutcome>>),
    Show(oneshot::Sender<bool>),
    /// Ends the connection, deliberately when `leave`.
    End {
        leave: bool,
    },
}

struct Kept {
    id: u64,
    key: DesktopWorkspace,
    commands: mpsc::Sender<Command>,
    driver: JoinHandle<io::Result<Option<DesktopWorkspaceConnection>>>,
}

#[derive(Default)]
struct Connections {
    kept: Vec<Kept>,
    next: u64,
    /// What the window opened, showed or closed itself.
    taken: Vec<DesktopWorkspace>,
}

/// The kept connections of one window. Clones reach the same ones.
#[derive(Clone)]
pub struct OpenWorkspaces {
    connections: Arc<Mutex<Connections>>,
    states: watch::Sender<BTreeMap<u64, OpenWorkspace>>,
    hints: ConnectionHints,
    pages: Option<Arc<dyn UnshownPages>>,
}

impl Default for OpenWorkspaces {
    fn default() -> Self {
        Self::new(ConnectionHints::default())
    }
}

impl OpenWorkspaces {
    /// `hints` say when every kept connection checks itself.
    pub fn new(hints: ConnectionHints) -> Self {
        Self {
            connections: Arc::default(),
            states: watch::channel(BTreeMap::new()).0,
            hints,
            pages: None,
        }
    }

    /// Kept workspaces still load the Browser pages an operation asks for.
    pub fn with_pages(mut self, pages: Arc<dyn UnshownPages>) -> Self {
        self.pages = Some(pages);
        self
    }

    fn connections(&self) -> MutexGuard<'_, Connections> {
        self.connections
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Every kept workspace, in the order it stopped being shown.
    pub fn subscribe(&self) -> watch::Receiver<BTreeMap<u64, OpenWorkspace>> {
        self.states.subscribe()
    }

    pub fn contains(&self, workspace: &DesktopWorkspace) -> bool {
        self.connections()
            .kept
            .iter()
            .any(|kept| kept.key == *workspace)
    }

    /// Keeps the connection of a workspace the window stops showing. It
    /// reconnects first, which releases every view the window had open.
    pub async fn keep(&mut self, mut connection: DesktopWorkspaceConnection) -> io::Result<()> {
        let workspace = connection.location();
        self.release(&workspace).await?;
        let Some(client) = connection.client_mut() else {
            return Ok(());
        };
        client.persist().await.map_err(io::Error::other)?;
        show_nothing(client)?;
        client.retry().map_err(io::Error::other)?;
        self.insert(&mut self.connections(), connection);
        Ok(())
    }

    /// Whether the window has not opened, shown or closed `workspace` itself.
    pub fn may_attach(&self, workspace: &DesktopWorkspace) -> bool {
        let connections = self.connections();
        !connections.taken.contains(workspace)
            && !connections.kept.iter().any(|kept| kept.key == *workspace)
    }

    /// Keeps a connection made in the background. One the window opened or
    /// closed in the meantime ends without leaving.
    pub fn attach(&self, mut connection: DesktopWorkspaceConnection) -> io::Result<bool> {
        let workspace = connection.location();
        let Some(client) = connection.client_mut() else {
            return Ok(false);
        };
        show_nothing(client)?;
        let mut connections = self.connections();
        if connections.taken.contains(&workspace)
            || connections.kept.iter().any(|kept| kept.key == workspace)
        {
            client.stop();
            return Ok(false);
        }
        self.insert(&mut connections, connection);
        Ok(true)
    }

    fn insert(&self, connections: &mut Connections, mut connection: DesktopWorkspaceConnection) {
        let workspace = connection.location();
        let id = connections.next;
        connections.next += 1;
        let (commands, receiver) = mpsc::channel(4);
        let states = self.states.clone();
        let hints = self.hints.subscribe();
        let pages = self.pages.as_ref().map(|pages| pages.open());
        states.send_modify(|states| {
            states.insert(
                id,
                OpenWorkspace {
                    workspace: workspace.clone(),
                    connection: OpenConnection::Reconnecting {
                        since: Instant::now(),
                    },
                    document: None,
                    activity: None,
                    warnings: None,
                    terminals: None,
                    problem: None,
                    sharing: OpenSharing::default(),
                },
            );
        });
        connections.kept.push(Kept {
            id,
            key: workspace,
            commands,
            driver: tokio::spawn(async move {
                let result = drive(&mut connection, receiver, hints, pages, &states, id).await;
                states.send_modify(|states| {
                    states.remove(&id);
                });
                result.map(|show| show.then_some(connection))
            }),
        });
    }

    /// Ends a kept connection without leaving, before the window shows the
    /// workspace again.
    pub async fn release(&mut self, workspace: &DesktopWorkspace) -> io::Result<()> {
        self.end(workspace, false).await
    }

    /// Moves a live kept connection back to the window without dialing a
    /// runtime or leaving the workspace.
    pub async fn take_live(
        &mut self,
        workspace: &DesktopWorkspace,
    ) -> io::Result<Option<DesktopWorkspaceConnection>> {
        let Some((id, commands)) = self
            .connections()
            .kept
            .iter()
            .find(|kept| kept.key == *workspace)
            .map(|kept| (kept.id, kept.commands.clone()))
        else {
            return Ok(None);
        };
        let (reply, ready) = oneshot::channel();
        if commands.send(Command::Show(reply)).await.is_err() || !matches!(ready.await, Ok(true)) {
            return Ok(None);
        }
        let Some(kept) = self.remove(|kept| kept.id == id) else {
            return Ok(None);
        };
        kept.driver.await.map_err(io::Error::other)?
    }

    /// What leaving these kept workspaces, or all of them, would end. A
    /// runtime that cannot be asked has no entry.
    pub async fn leave_outcomes(
        &self,
        workspaces: Option<&[DesktopWorkspace]>,
    ) -> Vec<(DesktopWorkspace, LeaveOutcome)> {
        let wanted: Vec<_> = self
            .connections()
            .kept
            .iter()
            .filter(|kept| workspaces.is_none_or(|wanted| wanted.contains(&kept.key)))
            .map(|kept| (kept.key.clone(), kept.commands.clone()))
            .collect();
        let mut asked = Vec::new();
        for (workspace, commands) in wanted {
            let (reply, outcome) = oneshot::channel();
            if commands.send(Command::WhenLeft(reply)).await.is_ok() {
                asked.push((workspace, outcome));
            }
        }
        let mut outcomes = Vec::new();
        for (workspace, outcome) in asked {
            if let Ok(Some(outcome)) = outcome.await {
                outcomes.push((workspace, outcome));
            }
        }
        outcomes
    }

    /// Leaves a workspace on purpose: the person closed it.
    pub async fn leave(&mut self, workspace: &DesktopWorkspace) -> io::Result<()> {
        self.end(workspace, true).await
    }

    /// Leaves every kept workspace on purpose: the person quits.
    pub async fn leave_all(&mut self) -> io::Result<()> {
        self.end_all(true).await
    }

    /// Ends every kept connection without leaving: the app starts again.
    pub async fn release_all(&mut self) -> io::Result<()> {
        self.end_all(false).await
    }

    async fn end_all(&mut self, leave: bool) -> io::Result<()> {
        let kept = std::mem::take(&mut self.connections().kept);
        for kept in &kept {
            let _ = kept.commands.send(Command::End { leave }).await;
        }
        let mut result = Ok(());
        for kept in kept {
            result = result.and(kept.driver.await.map_err(io::Error::other)?.map(|_| ()));
        }
        result
    }

    async fn end(&mut self, workspace: &DesktopWorkspace, leave: bool) -> io::Result<()> {
        let Some(kept) = self.remove(|kept| kept.key == *workspace) else {
            self.take(workspace);
            return Ok(());
        };
        let _ = kept.commands.send(Command::End { leave }).await;
        kept.driver.await.map_err(io::Error::other)?.map(|_| ())
    }

    /// From now on only the window itself connects to `workspace`.
    fn take(&self, workspace: &DesktopWorkspace) {
        let mut connections = self.connections();
        if !connections.taken.contains(workspace) {
            connections.taken.push(workspace.clone());
        }
    }

    fn remove(&self, matches: impl Fn(&Kept) -> bool) -> Option<Kept> {
        let mut connections = self.connections();
        let index = connections.kept.iter().position(matches)?;
        let kept = connections.kept.remove(index);
        if !connections.taken.contains(&kept.key) {
            connections.taken.push(kept.key.clone());
        }
        Some(kept)
    }
}

/// The runtime lists this device without a view in the workspace.
fn show_nothing(client: &mut LocalReconnectSession) -> io::Result<()> {
    client.enable_presence().map_err(io::Error::other)?;
    client
        .publish_presence(
            PresenceView {
                viewed: Default::default(),
                focused: None,
                attention: Attention::Away,
            },
            false,
        )
        .map_err(io::Error::other)
}

async fn drive(
    connection: &mut DesktopWorkspaceConnection,
    mut commands: mpsc::Receiver<Command>,
    mut hints: watch::Receiver<u64>,
    mut pages: Option<Box<dyn UnshownWorkspacePages>>,
    states: &watch::Sender<BTreeMap<u64, OpenWorkspace>>,
    id: u64,
) -> io::Result<bool> {
    let lost = || io::Error::other("an open workspace lost its connection");
    let mut refresh = tokio::time::interval(TERMINAL_REFRESH);
    refresh.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut failed = false;
    loop {
        if let Some(pages) = &mut pages {
            pages.reconcile(connection).await;
        }
        let client = connection.client_mut().ok_or_else(lost)?;
        publish(client, states, id);
        let command = tokio::select! {
            biased;
            // The window is gone without a close or quit.
            command = commands.recv() => command.unwrap_or(Command::End { leave: false }),
            () = checked(&mut hints), if !failed => {
                failed = client.wake().is_err();
                continue;
            }
            _ = refresh.tick() => {
                let _ = client.refresh_terminals();
                client.request_direct_access(DirectAccessCommand::InspectNetwork);
                continue;
            }
            result = client.step(), if !failed => {
                failed = result.is_err();
                continue;
            }
            () = async {
                match &mut pages {
                    Some(pages) => pages.wait().await,
                    None => std::future::pending().await,
                }
            } => continue,
        };
        match command {
            Command::WhenLeft(reply) => {
                until_live(client).await;
                let _ = reply.send(client.leave_outcome().await);
            }
            Command::Show(reply) => {
                if !failed {
                    until_live(client).await;
                }
                let live = !failed && matches!(client.state(), ReconnectState::Live { .. });
                if reply.send(live).is_ok() && live {
                    return Ok(true);
                }
            }
            Command::End { leave } => {
                if let Some(mut pages) = pages.take() {
                    pages.close(connection).await;
                }
                let client = connection.client_mut().ok_or_else(lost)?;
                if leave {
                    until_live(client).await;
                    client.leave().await;
                } else {
                    client.stop();
                }
                return client
                    .persist()
                    .await
                    .map(|()| false)
                    .map_err(io::Error::other);
            }
        }
    }
}

/// A workspace closed right after another was shown is still reconnecting;
/// its runtime can only be asked and left once it is back.
async fn until_live(client: &mut LocalReconnectSession) {
    let _ = tokio::time::timeout(RECONNECT, async {
        while !matches!(
            client.state(),
            ReconnectState::Live { .. } | ReconnectState::Blocked { .. } | ReconnectState::Stopped
        ) && client.step().await.is_ok()
        {}
    })
    .await;
}

fn publish(
    client: &mut LocalReconnectSession,
    states: &watch::Sender<BTreeMap<u64, OpenWorkspace>>,
    id: u64,
) {
    client.watch_agent_notifications(true);
    let activity = client.take_agent_notification_snapshot().map(Arc::new);
    client.watch_workspace_warnings(true);
    let warnings = client.take_workspace_warnings().map(Arc::new);
    let connected = matches!(client.state(), ReconnectState::Live { .. });
    let ended = matches!(
        client.state(),
        ReconnectState::Blocked { .. } | ReconnectState::Stopped
    );
    let network = match client.take_direct_access_reply() {
        Some(Ok(DirectAccessResponse::Network(network))) => Some(network.mode),
        _ => None,
    };
    let document = client
        .session()
        .core()
        .projection()
        .map(|projection| &projection.confirmed().document);
    let problem = ended.then(|| client.connection_problem()).flatten();
    let others = client
        .session()
        .presence()
        .and_then(|presence| presence.projection().snapshot())
        .filter(|_| connected)
        .map(|presence| {
            let others = presence.entries.iter();
            others
                .filter(|entry| entry.connection != presence.connection)
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let terminals = client.session().terminals().catalog();
    states.send_if_modified(|states| {
        let Some(state) = states.get_mut(&id) else {
            return false;
        };
        let connection = match (connected, ended, state.connection) {
            (true, ..) => OpenConnection::Connected,
            (_, true, _) => OpenConnection::Ended,
            (_, _, reconnecting @ OpenConnection::Reconnecting { .. }) => reconnecting,
            _ => OpenConnection::Reconnecting {
                since: Instant::now(),
            },
        };
        let mut changed = state.connection != connection || warnings.is_some();
        state.connection = connection;
        if state.problem.as_deref() != problem.as_ref() {
            state.problem = problem.map(Arc::new);
            changed = true;
        }
        let sharing = OpenSharing {
            others,
            network: network.or(state.sharing.network),
        };
        if state.sharing != sharing {
            state.sharing = sharing;
            changed = true;
        }
        if warnings.is_some() {
            state.warnings = warnings;
        }
        if let Some(document) = document
            && state.document.as_deref() != Some(document)
        {
            state.document = Some(Arc::new(document.clone()));
            changed = true;
        }
        if connected {
            if activity.is_some() {
                state.activity = activity;
                changed = true;
            }
            if state.terminals.as_deref() != terminals {
                state.terminals = terminals.cloned().map(Arc::new);
                changed = true;
            }
        } else {
            changed |= state.activity.take().is_some();
            changed |= state.terminals.take().is_some();
        }
        changed
    });
}
