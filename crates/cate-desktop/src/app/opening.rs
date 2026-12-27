use super::{
    DesktopWorkspace, DesktopWorkspaceConnection, DesktopWorkspaces, PreparedWorkspace,
    navigation::SidebarEntry, workspace_history::SavedWorkspaceForgotten,
};
use crate::{
    BusyUpdatePrompt, DocumentTransportError, LocalWorkspaceHost, PreparedMachine,
    SelectedWorkspaceProgress, direct_pairing::DirectPairingPin,
};
use cate_client::{
    ConnectionAttempt, DocumentConnectionState, ReconnectError, ReconnectState, TrustState,
};
use cate_foundation::WorkspaceStopped;
use cate_protocol::pairing::DirectInvitation;
use cate_protocol::trust_rpc::TrustSnapshot;
use std::{
    future::{Future, pending},
    io,
    path::Path,
    time::Duration,
};
use tokio::{
    sync::watch,
    time::{Instant, sleep},
};

const PAIRING_RECHECK: Duration = Duration::from_millis(200);

#[derive(Clone)]
struct OpenScope {
    opening: watch::Receiver<()>,
    device: watch::Receiver<Vec<SidebarEntry>>,
    membership: Option<watch::Receiver<()>>,
    pairing: Option<DirectPairingPin>,
}

impl OpenScope {
    fn is_active(&self) -> bool {
        self.opening.has_changed().is_ok()
            && self.device.has_changed().is_ok()
            && self
                .membership
                .as_ref()
                .is_none_or(|member| member.has_changed().is_ok())
            && self.pairing.as_ref().is_none_or(|pin| pin.check().is_ok())
    }

    async fn withdrawn(&mut self) {
        tokio::select! {
            _ = self.opening.changed() => {}
            // Sidebar notifications are not expiry. Wait for the publisher to close.
            _ = self.device.wait_for(|_| false) => {}
            () = async {
                if let Some(member) = &mut self.membership {
                    let _ = member.changed().await;
                } else {
                    pending::<()>().await;
                }
            } => {}
            () = async {
                if let Some(pin) = &self.pairing {
                    while pin.check().is_ok() {
                        sleep(PAIRING_RECHECK).await;
                    }
                } else {
                    pending::<()>().await;
                }
            } => {}
        }
    }
}

/// A pending Open action owned by the window that initiated it.
pub struct DesktopWindowOpening(OpenScope);

impl DesktopWindowOpening {
    pub(super) fn new(
        opening: watch::Receiver<()>,
        device: watch::Receiver<Vec<SidebarEntry>>,
        membership: Option<watch::Receiver<()>>,
    ) -> Self {
        Self(OpenScope {
            opening,
            device,
            membership,
            pairing: None,
        })
    }

    pub async fn open_local(
        self,
        workspaces: &DesktopWorkspaces,
        path: &Path,
    ) -> Result<DesktopOpeningWorkspace, DocumentTransportError> {
        self.connect(async {
            let workspace = Box::pin(workspaces.open(path)).await?;
            Ok(DesktopWorkspaceConnection::Local(Box::new(workspace)))
        })
        .await
    }

    pub async fn open_machine(
        self,
        workspaces: &DesktopWorkspaces,
        machine: &PreparedMachine,
        folder: &str,
        data_root: String,
        deadline: Instant,
    ) -> Result<DesktopOpeningWorkspace, DocumentTransportError> {
        self.connect(async {
            let workspace =
                Box::pin(workspaces.open_machine(machine, folder, data_root, deadline)).await?;
            Ok(DesktopWorkspaceConnection::Machine(Box::new(workspace)))
        })
        .await
    }

    /// Open the canonical path the chooser displayed. A path changing under
    /// the chooser must be selected again, even if it still names a folder.
    pub async fn open_selected_machine_folder(
        self,
        workspaces: &DesktopWorkspaces,
        folder: &str,
        remote: PreparedWorkspace<'_>,
        deadline: Instant,
    ) -> Result<DesktopOpeningWorkspace, DocumentTransportError> {
        self.connect(async {
            let workspace = Box::pin(workspaces.open_machine_folder(
                remote.machine,
                folder,
                remote.data_root,
                deadline,
                true,
            ))
            .await?;
            Ok(DesktopWorkspaceConnection::Machine(Box::new(workspace)))
        })
        .await
    }

    pub async fn open_saved(
        self,
        workspaces: &DesktopWorkspaces,
        entry: &DesktopWorkspace,
        remote: Option<PreparedWorkspace<'_>>,
        deadline: Instant,
    ) -> Result<DesktopOpeningWorkspace, DocumentTransportError> {
        if !workspaces.history().owns_sidebar(&self.0.device) {
            return Err(expired().into());
        }
        self.connect(workspaces.open_saved(entry, remote, deadline))
            .await
    }

    pub async fn join_direct(
        self,
        workspaces: &DesktopWorkspaces,
        invitation: DirectInvitation,
        deadline: Instant,
    ) -> Result<DesktopOpeningWorkspace, DocumentTransportError> {
        if !workspaces.history().owns_sidebar(&self.0.device) {
            return Err(expired().into());
        }
        self.connect(Box::pin(workspaces.join_direct(invitation, deadline)))
            .await
    }

    async fn connect(
        mut self,
        work: impl Future<Output = Result<DesktopWorkspaceConnection, DocumentTransportError>>,
    ) -> Result<DesktopOpeningWorkspace, DocumentTransportError> {
        let mut connection = tokio::select! {
            biased;
            () = self.0.withdrawn() => return Err(expired().into()),
            result = work => result?,
        };
        // A window renders workspace content only after the machine has made
        // the same trust decision as a workspace opened on this device.
        if let DesktopWorkspaceConnection::Machine(machine) = &mut connection
            && let Some(client) = machine.client_mut()
        {
            client.enable_trust()?;
        }
        if let DesktopWorkspaceConnection::Direct(direct) = &mut connection {
            self.0.pairing = direct.pairing_pin.take();
            if !self.0.is_active() {
                return Err(expired().into());
            }
        }
        Ok(DesktopOpeningWorkspace {
            scope: self.0,
            lifetime: Some(watch::channel(()).0),
            connection: Some(connection),
            synchronized: false,
        })
    }
}

/// Reopening the saved workspace selected by a desktop window.
pub struct DesktopSavedWorkspaceOpen {
    opening: DesktopWindowOpening,
    workspace: DesktopWorkspace,
}

impl DesktopSavedWorkspaceOpen {
    pub(super) fn new(opening: DesktopWindowOpening, workspace: DesktopWorkspace) -> Self {
        Self { opening, workspace }
    }

    pub fn workspace(&self) -> &DesktopWorkspace {
        &self.workspace
    }

    pub async fn withdrawn(&mut self) {
        self.opening.0.withdrawn().await;
    }

    pub async fn open(
        self,
        workspaces: &DesktopWorkspaces,
        remote: Option<PreparedWorkspace<'_>>,
        deadline: Instant,
    ) -> Result<DesktopOpeningWorkspace, DocumentTransportError> {
        self.opening
            .open_saved(workspaces, &self.workspace, remote, deadline)
            .await
    }
}

/// An explicit Start action for the stopped workspace displayed in a window.
pub struct DesktopWindowStart {
    opening: DesktopWindowOpening,
    workspace: DesktopWorkspace,
    stopped: WorkspaceStopped,
}

impl DesktopWindowStart {
    pub(super) fn new(
        opening: DesktopWindowOpening,
        workspace: DesktopWorkspace,
        stopped: WorkspaceStopped,
    ) -> Self {
        Self {
            opening,
            workspace,
            stopped,
        }
    }

    pub fn workspace(&self) -> &DesktopWorkspace {
        &self.workspace
    }

    pub async fn withdrawn(&mut self) {
        self.opening.0.withdrawn().await;
    }

    /// Release the prior stopped connection's recovery lease before starting.
    pub async fn start(
        self,
        workspaces: &DesktopWorkspaces,
        remote: Option<PreparedWorkspace<'_>>,
        deadline: Instant,
    ) -> Result<DesktopOpeningWorkspace, DocumentTransportError> {
        if !workspaces.history().owns_sidebar(&self.opening.0.device) {
            return Err(expired().into());
        }
        self.opening
            .connect(Box::pin(workspaces.open_saved_for(
                &self.workspace,
                remote,
                deadline,
                Some(&self.stopped.epoch),
            )))
            .await
    }
}

pub struct DesktopOpeningWorkspace {
    scope: OpenScope,
    lifetime: Option<watch::Sender<()>>,
    connection: Option<DesktopWorkspaceConnection>,
    synchronized: bool,
}

impl DesktopOpeningWorkspace {
    /// What is being opened, as history and lists know it.
    pub fn location(&self) -> Option<DesktopWorkspace> {
        self.connection
            .as_ref()
            .map(DesktopWorkspaceConnection::location)
    }

    /// Include presence in synchronization before handing the connection to
    /// the shell. An update can temporarily own the connection during open.
    pub fn enable_presence(&mut self) -> Result<(), DocumentTransportError> {
        if let Some(client) = self
            .connection
            .as_mut()
            .and_then(DesktopWorkspaceConnection::client_mut)
        {
            client.enable_presence()?;
        }
        Ok(())
    }

    /// An incompatible runtime may require a restart before the workspace opens.
    pub fn busy_update_prompt(&self) -> Option<&BusyUpdatePrompt> {
        if !self.scope.is_active() {
            return None;
        }
        self.connection.as_ref()?.pending_busy_update()
    }

    pub fn answer_busy_update(
        &mut self,
        host: &LocalWorkspaceHost,
        displayed: &BusyUpdatePrompt,
        approved: bool,
    ) -> io::Result<()> {
        if self.busy_update_prompt() != Some(displayed) {
            return Err(expired());
        }
        self.connection
            .as_mut()
            .ok_or_else(expired)?
            .decide_pending_busy_update(host, displayed, approved)
    }

    /// A terminal connection failure that leaves this open waiting forever
    /// unless the shell offers a retry.
    pub fn connection_problem(&self) -> Option<crate::ConnectionProblem> {
        self.connection.as_ref()?.connection_problem()
    }

    /// Whether the runtime answers; the workspace may still load.
    pub fn connected(&self) -> bool {
        (self.connection.as_ref())
            .and_then(|connection| connection.client())
            .is_some_and(|client| {
                matches!(
                    client.state(),
                    ReconnectState::Synchronizing { .. } | ReconnectState::Live { .. }
                )
            })
    }

    /// A failed attempt the policy would retry in the background. An open
    /// reports it rather than waiting through backoff; blocked and exhausted
    /// connections are `connection_problem`.
    pub fn retrying_problem(&self) -> Option<crate::ConnectionProblem> {
        let client = self.connection.as_ref()?.client()?;
        if !matches!(client.state(), ReconnectState::Waiting { .. }) {
            return None;
        }
        let failure = client.failure()?;
        Some(
            crate::ConnectionProblem::from_open_error(failure).unwrap_or_else(|| {
                crate::ConnectionProblem::Unreachable {
                    detail: failure.to_string(),
                    explanation: None,
                }
            }),
        )
    }

    pub fn stopped_workspace(&self) -> Option<(DesktopWorkspace, WorkspaceStopped)> {
        let connection = self.connection.as_ref()?;
        let stopped = connection.client()?.stopped_runtime()?.clone();
        Some((connection.location(), stopped))
    }

    pub fn trust_prompt(&self) -> Option<DesktopTrustPrompt> {
        if !self.scope.is_active() {
            return None;
        }
        let (attempt, snapshot) = self.pending_trust()?;
        Some(DesktopTrustPrompt {
            scope: self.scope.clone(),
            lifetime: self.lifetime.as_ref()?.subscribe(),
            attempt,
            snapshot: snapshot.clone(),
            workspace: self.connection.as_ref()?.location(),
        })
    }

    pub fn answer_trust(&mut self, displayed: DesktopTrustPrompt, trusted: bool) -> io::Result<()> {
        if !displayed.scope.is_active()
            || displayed.lifetime.has_changed().is_err()
            || !self.scope.opening.same_channel(&displayed.scope.opening)
            || self.pending_trust() != Some((displayed.attempt, &displayed.snapshot))
        {
            return Err(expired());
        }
        // A concurrent Forget takes the exclusive pairing lock. A displayed
        // decision is authorized only for the exact still-saved record.
        let _pairing = self
            .scope
            .pairing
            .as_ref()
            .map(DirectPairingPin::lock_current)
            .transpose()
            .map_err(|_| expired())?;
        self.connection
            .as_mut()
            .and_then(DesktopWorkspaceConnection::client_mut)
            .ok_or_else(expired)?
            .decide_trust(trusted)
            .map_err(io::Error::other)
    }

    /// A withdrawn open drops its driver and returns None. The runtime retains
    /// its normal lifetime, including other clients.
    pub async fn step(
        &mut self,
        host: &LocalWorkspaceHost,
    ) -> Result<Option<SelectedWorkspaceProgress>, ReconnectError> {
        let Some(connection) = &mut self.connection else {
            return Ok(None);
        };
        let event = tokio::select! {
            biased;
            () = self.scope.withdrawn() => {
                self.connection = None;
                self.lifetime = None;
                self.scope.pairing = None;
                return Ok(None);
            }
            event = Box::pin(connection.step(host)) => event?,
        };
        if let SelectedWorkspaceProgress::HistoryRecorded(result) = &event {
            if result.as_ref().is_err_and(|error| {
                matches!(connection, DesktopWorkspaceConnection::Direct(_))
                    || error
                        .get_ref()
                        .is_some_and(|cause| cause.is::<SavedWorkspaceForgotten>())
            }) {
                self.connection = None;
                self.lifetime = None;
                self.scope.pairing = None;
            } else {
                self.synchronized = true;
            }
        }
        Ok(Some(event))
    }

    /// Transfer the synchronized driver to the shell. History storage errors
    /// are reported separately by the step event.
    pub fn take_connection(&mut self) -> Option<DesktopWorkspaceConnection> {
        if !self.synchronized || !self.scope.is_active() {
            return None;
        }
        self.lifetime = None;
        self.scope.pairing = None;
        self.connection.take()
    }

    fn pending_trust(&self) -> Option<(ConnectionAttempt, &TrustSnapshot)> {
        let client = self.connection.as_ref()?.client()?;
        let ReconnectState::Synchronizing { attempt } = client.state() else {
            return None;
        };
        if client.session().core().state() != DocumentConnectionState::Live {
            return None;
        }
        let trust = client.session().trust()?;
        if trust.state() != TrustState::AwaitingDecision {
            return None;
        }
        Some((attempt, trust.snapshot()?))
    }
}

pub struct DesktopTrustPrompt {
    scope: OpenScope,
    lifetime: watch::Receiver<()>,
    attempt: ConnectionAttempt,
    snapshot: TrustSnapshot,
    workspace: DesktopWorkspace,
}

impl DesktopTrustPrompt {
    pub fn workspace(&self) -> &DesktopWorkspace {
        &self.workspace
    }

    pub async fn withdrawn(&mut self) {
        tokio::select! {
            () = self.scope.withdrawn() => {}
            _ = self.lifetime.changed() => {}
        }
    }
}

fn expired() -> io::Error {
    io::Error::new(
        io::ErrorKind::Interrupted,
        "workspace open or trust prompt expired",
    )
}
