//! The workspaces a window opened and does not show. Each keeps its own
//! connection until the person closes it or quits (architecture 7.4), so
//! showing another workspace never looks like leaving. Nothing here starts a
//! runtime.

use super::{AgentHookTrustReads, DesktopWorkspace, DesktopWorkspaceConnection};
use crate::{AgentNotificationSnapshot, LocalReconnectSession};
use cate_client::{PresenceView, ReconnectState};
use cate_model::Document;
use cate_protocol::{
    agent_rpc::HookPolicySnapshot, external_api::TerminalResource, presence_rpc::Attention,
    runtime_rpc::LeaveOutcome, terminal_rpc::TerminalCatalog,
};
use std::{collections::BTreeMap, io, sync::Arc, time::Duration};
use tokio::{
    sync::{mpsc, oneshot, watch},
    task::JoinHandle,
    time::Instant,
};

/// How often a workspace that is not shown reads its terminals.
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
    /// Terminals with their foreground programs; none while disconnected.
    pub terminals: Option<Arc<TerminalCatalog>>,
    /// The saved agent hook modes; none until read on this connection.
    pub hooks: Option<Arc<HookPolicySnapshot>>,
    /// Silent Codex agents that wait for Cate's hooks to be approved.
    pub hooks_need_approval: Vec<TerminalResource>,
}

enum Command {
    WhenLeft(oneshot::Sender<Option<LeaveOutcome>>),
    /// Ends the connection, deliberately when `leave`.
    End {
        leave: bool,
    },
}

struct Kept {
    key: DesktopWorkspace,
    commands: mpsc::Sender<Command>,
    driver: JoinHandle<io::Result<()>>,
}

/// The kept connections of one window.
pub struct OpenWorkspaces {
    kept: Vec<Kept>,
    states: watch::Sender<BTreeMap<u64, OpenWorkspace>>,
    next: u64,
}

impl Default for OpenWorkspaces {
    fn default() -> Self {
        Self {
            kept: Vec::new(),
            states: watch::channel(BTreeMap::new()).0,
            next: 0,
        }
    }
}

impl OpenWorkspaces {
    /// Every kept workspace, in the order it stopped being shown.
    pub fn subscribe(&self) -> watch::Receiver<BTreeMap<u64, OpenWorkspace>> {
        self.states.subscribe()
    }

    pub fn contains(&self, workspace: &DesktopWorkspace) -> bool {
        self.kept.iter().any(|kept| kept.key == *workspace)
    }

    pub fn workspaces(&self) -> impl Iterator<Item = &DesktopWorkspace> {
        self.kept.iter().map(|kept| &kept.key)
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
            .map_err(io::Error::other)?;
        client.retry().map_err(io::Error::other)?;
        let id = self.next;
        self.next += 1;
        let (commands, receiver) = mpsc::channel(4);
        let states = self.states.clone();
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
                    terminals: None,
                    hooks: None,
                    hooks_need_approval: Vec::new(),
                },
            );
        });
        self.kept.push(Kept {
            key: workspace,
            commands,
            driver: tokio::spawn(async move {
                let result = drive(&mut connection, receiver, &states, id).await;
                states.send_modify(|states| {
                    states.remove(&id);
                });
                result
            }),
        });
        Ok(())
    }

    /// Ends a kept connection without leaving, before the window shows the
    /// workspace again.
    pub async fn release(&mut self, workspace: &DesktopWorkspace) -> io::Result<()> {
        self.end(workspace, false).await
    }

    /// What leaving these kept workspaces, or all of them, would end. A
    /// runtime that cannot be asked has no entry.
    pub async fn leave_outcomes(
        &self,
        workspaces: Option<&[DesktopWorkspace]>,
    ) -> Vec<(DesktopWorkspace, LeaveOutcome)> {
        let mut asked = Vec::new();
        for kept in &self.kept {
            if workspaces.is_none_or(|wanted| wanted.contains(&kept.key)) {
                let (reply, outcome) = oneshot::channel();
                if kept.commands.send(Command::WhenLeft(reply)).await.is_ok() {
                    asked.push((&kept.key, outcome));
                }
            }
        }
        let mut outcomes = Vec::new();
        for (workspace, outcome) in asked {
            if let Ok(Some(outcome)) = outcome.await {
                outcomes.push((workspace.clone(), outcome));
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
        for kept in &self.kept {
            let _ = kept.commands.send(Command::End { leave }).await;
        }
        let mut result = Ok(());
        for kept in self.kept.drain(..) {
            result = result.and(kept.driver.await.map_err(io::Error::other)?);
        }
        result
    }

    async fn end(&mut self, workspace: &DesktopWorkspace, leave: bool) -> io::Result<()> {
        let Some(index) = self.kept.iter().position(|kept| kept.key == *workspace) else {
            return Ok(());
        };
        let kept = self.kept.remove(index);
        let _ = kept.commands.send(Command::End { leave }).await;
        kept.driver.await.map_err(io::Error::other)?
    }
}

async fn drive(
    connection: &mut DesktopWorkspaceConnection,
    mut commands: mpsc::Receiver<Command>,
    states: &watch::Sender<BTreeMap<u64, OpenWorkspace>>,
    id: u64,
) -> io::Result<()> {
    let client = connection
        .client_mut()
        .ok_or_else(|| io::Error::other("an open workspace lost its connection"))?;
    let mut refresh = tokio::time::interval(TERMINAL_REFRESH);
    refresh.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut hook_trust = AgentHookTrustReads::default();
    let mut failed = false;
    loop {
        publish(client, states, id);
        read_hooks(client, &mut hook_trust, states, id);
        let command = tokio::select! {
            biased;
            // The window is gone without a close or quit.
            command = commands.recv() => command.unwrap_or(Command::End { leave: false }),
            _ = refresh.tick() => {
                let _ = client.refresh_terminals();
                if states.borrow().get(&id).is_some_and(|state| state.hooks.is_none()) {
                    client.request_agent_hooks(None);
                }
                continue;
            }
            result = client.step(), if !failed => {
                failed = result.is_err();
                continue;
            }
        };
        match command {
            Command::WhenLeft(reply) => {
                until_live(client).await;
                let _ = reply.send(client.leave_outcome().await);
            }
            Command::End { leave } => {
                if leave {
                    until_live(client).await;
                    client.leave().await;
                } else {
                    client.stop();
                }
                return client.persist().await.map_err(io::Error::other);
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
            ReconnectState::Live { .. }
                | ReconnectState::Blocked { .. }
                | ReconnectState::Exhausted
                | ReconnectState::Stopped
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
    let connected = matches!(client.state(), ReconnectState::Live { .. });
    let ended = matches!(
        client.state(),
        ReconnectState::Blocked { .. } | ReconnectState::Exhausted | ReconnectState::Stopped
    );
    let document = client
        .session()
        .core()
        .projection()
        .map(|projection| &projection.confirmed().document);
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
        let mut changed = state.connection != connection;
        state.connection = connection;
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
            changed |= state.hooks.take().is_some();
            changed |= !std::mem::take(&mut state.hooks_need_approval).is_empty();
        }
        changed
    });
}

/// Keeps a connected workspace's hook modes and the agents that wait for
/// approval current.
fn read_hooks(
    client: &mut LocalReconnectSession,
    trust: &mut AgentHookTrustReads,
    states: &watch::Sender<BTreeMap<u64, OpenWorkspace>>,
    id: u64,
) {
    let Some(state) = states.borrow().get(&id).cloned() else {
        return;
    };
    if state.connection != OpenConnection::Connected {
        trust.forget();
        return;
    }
    let read = client.take_agent_hooks().and_then(Result::ok).map(Arc::new);
    let hooks = read.clone().or(state.hooks);
    trust.reconcile(
        client,
        state.activity.as_deref(),
        hooks.as_deref(),
        Instant::now(),
    );
    if read.is_some() || state.hooks_need_approval != trust.need_approval() {
        states.send_modify(|states| {
            if let Some(state) = states.get_mut(&id) {
                state.hooks = hooks;
                state.hooks_need_approval = trust.need_approval().to_vec();
            }
        });
    }
}
