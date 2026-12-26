use crate::this_machine::MachineRoute;
use crate::{
    DocumentTransportError, DocumentTransportProgress, LocalDocumentSession, WorkspaceTunnel,
    WorkspaceTunnelOpening,
    workspace_connection::{Control, NetworkWorkspaceEndpoint, WorkspaceEndpoint, dial_document},
};
use cate_client::{
    ConnectionAttempt, ConnectionFailure, DocumentConnectionIssue, DocumentConnectionState,
    LayoutHistoryDirection, LocalEditId, PresenceConnectionIssue, PresenceView, ProjectionError,
    ReconnectAction, ReconnectController, ReconnectError, ReconnectState, TrustState,
    runtime_update_confirmed,
};
use cate_foundation::{WorkspaceStopped, fill_random, paths::WorkspacePaths};
use cate_model::{Batch, EpochId};
use cate_protocol::workspaces_rpc;
use cate_protocol::{
    ClientDeclaration, DocumentCommandError, DocumentFeedFailure, RpcErrorCode, RpcMethod,
    VersionInfo,
};
use cate_transport::LocalAddress;
use cate_transport::{LocalClientStream, NegotiatedConnection};
use std::{
    future::{Future, pending},
    io,
    num::NonZeroU16,
    path::PathBuf,
    pin::Pin,
    sync::Arc,
    time::{Duration, SystemTime},
};
use tokio::time::{Instant, sleep_until, timeout_at};

/// How long a runtime has to say what leaving ends before the person is not
/// warned, and to take the leave before it is just disconnected.
const LEAVE_OUTCOME: Duration = Duration::from_secs(2);
const LEAVE: Duration = Duration::from_millis(1500);

type Dial = Pin<Box<dyn Future<Output = Result<Box<Control>, DocumentTransportError>> + Send>>;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalReconnectProgress {
    AttemptStarted,
    TransportConnected,
    Document(DocumentTransportProgress),
    RuntimeStopped,
    ConnectionFailed,
    Stable,
}

/// A connection the reconnect policy no longer retries by itself. The shell
/// shows it with an explicit retry instead of an indefinite connecting state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionProblem {
    /// The runtime speaks another native compatibility number.
    Incompatible {
        desktop: VersionInfo,
        runtime: VersionInfo,
    },
    /// The runtime exited, refused the connection or stopped answering, and
    /// automatic retries have ended. `explanation` is an actionable network
    /// message a dial produced (for example that Cate Connect is offline).
    Unreachable {
        detail: String,
        explanation: Option<String>,
    },
    /// A failure that automatic retries cannot resolve.
    Failed {
        reason: ConnectionFailure,
        detail: String,
    },
    /// A recovery conflict: the runtime's snapshot from a new epoch cannot
    /// prove history it already made durable for this window. The window
    /// keeps its checkpoint and queued edits; Retry resumes once the runtime
    /// can prove that history.
    HistoryMissing {
        retained_through: u64,
        offered_through: u64,
        /// The runtime quarantined an unreadable document.
        quarantined: bool,
    },
    /// A recovery conflict: the runtime retired this window's client counter
    /// while `uncertain` edits were unconfirmed, so their outcome cannot be
    /// proven. The window keeps them.
    IdentityRetired { uncertain: usize },
    /// The workspace folder no longer exists (moved or deleted), so its
    /// runtime cannot start.
    FolderMissing { detail: String },
    /// The workspace folder is inside, or contains, a workspace whose
    /// runtime is already running (`active`).
    Overlap {
        requested: std::path::PathBuf,
        active: std::path::PathBuf,
    },
}

/// The cause inside a `NotFound` error when the selected folder itself is gone.
/// Other `NotFound` errors come from sockets, the rendezvous service, saved
/// records or programs and say nothing about the folder.
#[derive(Debug)]
pub(crate) struct FolderMissing;

impl From<FolderMissing> for io::Error {
    fn from(missing: FolderMissing) -> Self {
        Self::new(io::ErrorKind::NotFound, missing)
    }
}

impl std::fmt::Display for FolderMissing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("folder does not exist")
    }
}

impl std::error::Error for FolderMissing {}

impl ConnectionProblem {
    /// Map a terminal reconnect state. Waiting, dialing, synchronizing, live
    /// and stopped states are not problems.
    pub fn from_state(
        state: ReconnectState,
        failure: Option<&DocumentTransportError>,
    ) -> Option<Self> {
        let detail = || failure.map_or_else(String::new, ToString::to_string);
        if let (
            ReconnectState::Blocked { .. },
            Some(DocumentTransportError::Controller(DocumentConnectionIssue::Projection(error))),
        ) = (state, failure)
        {
            match *error {
                ProjectionError::DurableHistoryMissing {
                    retained_through,
                    offered_through,
                    quarantined,
                } => {
                    return Some(Self::HistoryMissing {
                        retained_through,
                        offered_through,
                        quarantined,
                    });
                }
                ProjectionError::IdentityRetired { uncertain } => {
                    return Some(Self::IdentityRetired { uncertain });
                }
                _ => {}
            }
        }
        match (state, failure) {
            (
                ReconnectState::Blocked {
                    reason: ConnectionFailure::Incompatible,
                },
                Some(DocumentTransportError::Incompatible(runtime)),
            ) => Some(Self::Incompatible {
                desktop: VersionInfo::default(),
                runtime: runtime.clone(),
            }),
            (ReconnectState::Blocked { reason }, _) => Some(Self::Failed {
                reason,
                detail: detail(),
            }),
            _ => None,
        }
    }

    /// Map a failed workspace open when it is a connection failure: an
    /// incompatible, unreachable, unresponsive or refusing runtime, a missing
    /// folder or an overlap. Other open errors (configuration, storage) say
    /// only what they are.
    pub fn from_open_error(error: &DocumentTransportError) -> Option<Self> {
        if let DocumentTransportError::Incompatible(runtime) = error {
            return Some(Self::Incompatible {
                desktop: VersionInfo::default(),
                runtime: runtime.clone(),
            });
        }
        if let DocumentTransportError::WorkspaceOverlap(overlap) = error {
            return Some(Self::Overlap {
                requested: overlap.requested.clone(),
                active: overlap.active.clone(),
            });
        }
        if let DocumentTransportError::MachineWorkspaceOverlap(overlap) = error {
            return Some(Self::Overlap {
                requested: overlap.requested.clone().into(),
                active: overlap.active.clone().into(),
            });
        }
        if let DocumentTransportError::Io(failure) = error
            && failure
                .get_ref()
                .is_some_and(|cause| cause.is::<FolderMissing>())
        {
            return Some(Self::FolderMissing {
                detail: error.to_string(),
            });
        }
        match classify(error) {
            ConnectionFailure::Unavailable => Some(Self::Unreachable {
                detail: error.to_string(),
                explanation: network_explanation(error),
            }),
            reason @ (ConnectionFailure::Timeout | ConnectionFailure::Denied) => {
                Some(Self::Failed {
                    reason,
                    detail: error.to_string(),
                })
            }
            _ => None,
        }
    }
}

/// The message of a dial that failed because the network path is down. Path
/// dialers word it for people, so it can be shown as the main status.
fn network_explanation(error: &DocumentTransportError) -> Option<String> {
    match error {
        DocumentTransportError::Io(error) if error.kind() == io::ErrorKind::NetworkUnreachable => {
            error.get_ref().map(ToString::to_string)
        }
        _ => None,
    }
}

impl std::fmt::Display for ConnectionProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Incompatible { desktop, runtime } => write!(
                f,
                "workspace runtime compatibility {} differs from this app's {}",
                runtime.compatibility, desktop.compatibility
            ),
            Self::Unreachable { detail, .. } => {
                write!(f, "workspace runtime unreachable: {detail}")
            }
            Self::Failed { reason, detail } => {
                write!(f, "workspace connection failed ({reason:?}): {detail}")
            }
            Self::HistoryMissing {
                retained_through,
                offered_through,
                ..
            } => write!(
                f,
                "workspace history through {retained_through} is missing; the runtime offers through {offered_through}"
            ),
            Self::IdentityRetired { uncertain } => write!(
                f,
                "workspace client identity retired with {uncertain} unconfirmed edits"
            ),
            Self::FolderMissing { detail } => write!(f, "workspace folder not found: {detail}"),
            Self::Overlap { requested, active } => write!(
                f,
                "workspace {} overlaps the running workspace {}",
                requested.display(),
                active.display()
            ),
        }
    }
}

impl std::error::Error for ConnectionProblem {}

/// The list revision of the machine and its entry of the open workspace `id`.
pub(crate) async fn machine_entry(
    route: &MachineRoute,
    declaration: ClientDeclaration,
    id: &str,
) -> io::Result<(u64, workspaces_rpc::WorkspaceEntry)> {
    let list = route.call::<workspaces_rpc::List>(declaration, &()).await?;
    let entry = list
        .workspaces
        .into_iter()
        .find(|entry| entry.open && entry.id == id)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "the workspace is closed"))?;
    Ok((list.revision, entry))
}

/// Native driver for the shared bounded reconnect policy. It connects only to
/// the injected existing endpoint and leaves engine launches to workspace
/// startup, which may hand it the next dial. The document/storage owner stays
/// accessible while dialing/backing off.
/// Stop/disconnect then await `persist` before releasing a recoverable owner.
pub struct LocalReconnectSession {
    // Keep the document state out of the reconnect and workspace startup futures.
    session: Box<LocalDocumentSession>,
    identity: Arc<()>,
    endpoint: WorkspaceEndpoint,
    local_paths: Option<WorkspacePaths>,
    declaration: ClientDeclaration,
    policy: ReconnectController,
    origin: Instant,
    dialing: Option<(ConnectionAttempt, Dial)>,
    failure: Option<DocumentTransportError>,
    stopped_runtime: Option<WorkspaceStopped>,
    incompatible_attempt: Option<ConnectionAttempt>,
    /// When the connection last worked, by the wall clock: an outage counts
    /// the time this device slept.
    last_connected: Option<SystemTime>,
    /// The attempt whose connection worked.
    connected: Option<ConnectionAttempt>,
    /// Replaces the plain dial of the next attempt.
    next_dial: Option<Dial>,
}

/// A connection that worked, broke, and is being made again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionOutage {
    pub last_connected: SystemTime,
    /// Why the latest attempt failed.
    pub problem: ConnectionProblem,
}

impl LocalReconnectSession {
    /// Replace the supplied transport while retaining its projection and writer.
    /// Construction schedules a dial but starts no native work before `step`.
    pub fn new(
        mut session: LocalDocumentSession,
        endpoint: impl Into<LocalAddress>,
        declaration: ClientDeclaration,
    ) -> Self {
        session.disconnect();
        Self::configured(
            session,
            WorkspaceEndpoint::Local(endpoint.into()),
            declaration,
        )
    }

    /// Schedule a pinned network dial using the same workspace projection and
    /// reconnect policy as local or machine sessions. Network work begins on step.
    pub fn network(
        mut session: LocalDocumentSession,
        endpoint: NetworkWorkspaceEndpoint,
        declaration: ClientDeclaration,
    ) -> Self {
        session.disconnect();
        Self::configured(session, WorkspaceEndpoint::Network(endpoint), declaration)
    }
    fn configured(
        session: LocalDocumentSession,
        endpoint: WorkspaceEndpoint,
        declaration: ClientDeclaration,
    ) -> Self {
        let mut policy = ReconnectController::new();
        policy
            .start(std::time::Duration::ZERO)
            .expect("initial reconnect clock");
        Self {
            session: Box::new(session),
            identity: Arc::new(()),
            endpoint,
            local_paths: None,
            declaration,
            policy,
            origin: Instant::now(),
            dialing: None,
            failure: None,
            stopped_runtime: None,
            incompatible_attempt: None,
            last_connected: None,
            connected: None,
            next_dial: None,
        }
    }
    /// Composition-only adoption after a real negotiated client connection.
    /// The document still needs a validated snapshot before this driver is live.
    pub(crate) fn adopt(
        mut session: LocalDocumentSession,
        endpoint: WorkspaceEndpoint,
        declaration: ClientDeclaration,
        control: Box<Control>,
        local_paths: Option<WorkspacePaths>,
    ) -> Result<Self, DocumentTransportError> {
        let incompatible = if control.compatibility == cate_protocol::Compatibility::RecoveryOnly {
            Some(control.version.clone())
        } else {
            session.attach_control(&endpoint, declaration.clone(), control)?;
            None
        };
        let mut driver = Self::configured(session, endpoint, declaration);
        driver.local_paths = local_paths;
        let ReconnectAction::Dial(attempt) = driver
            .policy
            .tick(std::time::Duration::ZERO)
            .expect("initial reconnect clock")
        else {
            unreachable!("fresh reconnect attempt");
        };
        if let Some(peer) = incompatible {
            driver
                .failed(attempt, DocumentTransportError::Incompatible(peer))
                .expect("initial incompatibility transition");
        } else {
            driver.policy.synchronizing(attempt);
        }
        Ok(driver)
    }

    pub(crate) async fn dial_repair(
        &mut self,
        endpoint: &LocalAddress,
        peer: &VersionInfo,
    ) -> io::Result<NegotiatedConnection<LocalClientStream>> {
        self.check_repair(&WorkspaceEndpoint::Local(endpoint.clone()), peer)?;
        let connection = dial_document(endpoint, self.declaration.clone(), None)
            .await
            .map_err(io::Error::other)?;
        if connection.peer_version() != peer
            || connection.compatibility() != cate_protocol::Compatibility::RecoveryOnly
        {
            return Err(io::Error::other(
                "runtime changed before repair; reconnect to inspect its version",
            ));
        }
        Ok(connection)
    }
    pub(crate) fn check_repair(
        &self,
        endpoint: &WorkspaceEndpoint,
        peer: &VersionInfo,
    ) -> io::Result<()> {
        if &self.endpoint != endpoint
            || self.incompatible_attempt().is_none()
            || !matches!(self.failure(), Some(DocumentTransportError::Incompatible(actual)) if actual == peer)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "repair requires this workspace's incompatible connection",
            ));
        }
        Ok(())
    }
    pub fn session(&self) -> &LocalDocumentSession {
        &self.session
    }

    /// Open a dedicated loopback channel on the current workspace connection.
    pub async fn open_loopback_tunnel(
        &mut self,
        port: NonZeroU16,
    ) -> Result<WorkspaceTunnel, DocumentTransportError> {
        self.session.open_loopback_tunnel(port).await
    }

    /// Obtain the current control's tunnel opening before dialing a resource.
    pub async fn prepare_loopback_tunnel(
        &mut self,
        port: NonZeroU16,
    ) -> Result<WorkspaceTunnelOpening, DocumentTransportError> {
        self.session.prepare_loopback_tunnel(port).await
    }

    /// Admit a browser dial on this workspace's current control connection.
    /// The connector opens and forwards the resource after the ticket is issued.
    pub async fn authorize_browser_loopback(&mut self, dial: crate::LoopbackDial) {
        let opening = self
            .prepare_loopback_tunnel(dial.port())
            .await
            .map_err(io::Error::other);
        dial.complete(opening);
    }

    #[cfg(all(target_os = "macos", feature = "native-ui"))]
    pub(crate) fn runs_on_this_machine(&self) -> bool {
        matches!(self.endpoint, WorkspaceEndpoint::Local(_))
    }

    pub(crate) fn identity(&self) -> &Arc<()> {
        &self.identity
    }
    pub(crate) fn update_session(
        &mut self,
        endpoint: &WorkspaceEndpoint,
    ) -> io::Result<&mut LocalDocumentSession> {
        if &self.endpoint != endpoint || !matches!(self.state(), ReconnectState::Live { .. }) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "runtime update requires this workspace's live connection",
            ));
        }
        Ok(&mut self.session)
    }
    pub(crate) fn declaration(&self) -> &ClientDeclaration {
        &self.declaration
    }
    pub fn state(&self) -> ReconnectState {
        self.policy.state()
    }
    pub fn failure(&self) -> Option<&DocumentTransportError> {
        self.failure.as_ref()
    }
    /// The outage this driver is retrying through, until the workspace is
    /// synchronized again. A failure it does not retry is a
    /// [`connection_problem`](Self::connection_problem).
    pub fn outage(&self) -> Option<ConnectionOutage> {
        if !matches!(
            self.state(),
            ReconnectState::Waiting { .. }
                | ReconnectState::Connecting { .. }
                | ReconnectState::Synchronizing { .. }
        ) {
            return None;
        }
        let failure = self.failure()?;
        Some(ConnectionOutage {
            last_connected: self.last_connected?,
            problem: ConnectionProblem::from_open_error(failure).unwrap_or_else(|| {
                ConnectionProblem::Unreachable {
                    detail: failure.to_string(),
                    explanation: None,
                }
            }),
        })
    }
    /// The workspace worked here, its endpoint is gone since at least `after`,
    /// and the next attempt is still a plain dial.
    pub(crate) fn misses_runtime(&self, after: std::time::Duration) -> bool {
        self.next_dial.is_none()
            && matches!(self.state(), ReconnectState::Waiting { .. })
            && matches!(self.failure(), Some(DocumentTransportError::Io(error))
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ))
            && self
                .last_connected
                .is_some_and(|at| at.elapsed().is_ok_and(|elapsed| elapsed >= after))
    }
    pub(crate) fn dial_next_with(&mut self, dial: Dial) {
        self.next_dial = Some(dial);
    }
    /// The terminal failure this driver no longer retries by itself.
    pub fn connection_problem(&self) -> Option<ConnectionProblem> {
        ConnectionProblem::from_state(self.state(), self.failure())
    }
    pub(crate) fn incompatible_attempt(&self) -> Option<ConnectionAttempt> {
        self.incompatible_attempt
    }
    pub fn enable_trust(&mut self) -> Result<bool, DocumentTransportError> {
        let enabled = self.session.enable_trust()?;
        if enabled && let Some(attempt) = self.policy.current_attempt() {
            self.policy.synchronizing(attempt);
        }
        Ok(enabled)
    }
    pub fn decide_trust(&mut self, trusted: bool) -> Result<(), cate_client::TrustConnectionIssue> {
        self.session.decide_trust(trusted)?;
        if let Some(attempt) = self.policy.current_attempt() {
            self.policy.synchronizing(attempt);
        }
        Ok(())
    }
    pub fn take_trust_result(&mut self) -> Option<cate_client::TrustDecisionResult> {
        self.session.take_trust_result()
    }
    pub fn refresh_trust(&mut self) {
        self.session.refresh_trust();
        if let Some(attempt) = self.policy.current_attempt() {
            self.policy.synchronizing(attempt);
        }
    }
    pub fn refresh_terminals(&mut self) -> Result<(), cate_client::TerminalConnectionIssue> {
        self.session.refresh_terminals()
    }
    pub fn refresh_terminal_sessions(
        &mut self,
    ) -> Result<(), cate_client::TerminalConnectionIssue> {
        self.session.refresh_terminal_sessions()
    }
    /// The trusted document attachment and matching runtime epoch backing
    /// permission observations. A reconnect starts a fresh attachment.
    pub fn agent_notification_connection(
        &self,
    ) -> Option<(cate_client::DocumentConnectionId, cate_model::EpochId)> {
        self.repository_connection()
    }

    pub fn repository_connection(
        &self,
    ) -> Option<(cate_client::DocumentConnectionId, cate_model::EpochId)> {
        if !matches!(self.state(), ReconnectState::Live { .. }) {
            return None;
        }
        self.session.trusted_document_connection()
    }
    /// For repository changes, which go on while this session steps.
    pub fn repository_requests(&self) -> crate::document_session::RepositoryRequests {
        self.session.repository_requests()
    }
    pub fn watch_agent_notifications(&mut self, enabled: bool) {
        let live = matches!(self.state(), ReconnectState::Live { .. });
        self.session.watch_agent_notifications(enabled && live);
    }
    pub fn take_agent_notification_snapshot(&mut self) -> Option<crate::AgentNotificationSnapshot> {
        self.agent_notification_connection()?;
        self.session.take_agent_notification_snapshot()
    }
    pub fn workspace_warning_connection(
        &self,
    ) -> Option<(cate_client::DocumentConnectionId, cate_model::EpochId)> {
        if !matches!(self.state(), ReconnectState::Live { .. }) {
            return None;
        }
        self.session.workspace_warning_connection()
    }
    pub fn watch_workspace_warnings(&mut self, enabled: bool) {
        let live = matches!(self.state(), ReconnectState::Live { .. });
        self.session.watch_workspace_warnings(enabled && live);
    }
    pub fn take_workspace_warnings(
        &mut self,
    ) -> Option<cate_protocol::notification_rpc::NotificationSnapshot> {
        self.workspace_warning_connection()?;
        self.session.take_workspace_warnings()
    }
    pub fn request_agent_providers(&mut self) -> bool {
        matches!(self.state(), ReconnectState::Live { .. })
            && self.session.request_agent_providers()
    }
    pub fn take_agent_providers(
        &mut self,
    ) -> Option<Result<Vec<cate_model::AgentProvider>, cate_protocol::RpcErrorCode>> {
        if !matches!(self.state(), ReconnectState::Live { .. }) {
            return None;
        }
        self.session.take_agent_providers()
    }
    pub fn request_agent_setups(&mut self) -> bool {
        matches!(self.state(), ReconnectState::Live { .. }) && self.session.request_agent_setups()
    }
    pub fn take_agent_setups(
        &mut self,
    ) -> Option<Result<Vec<cate_protocol::terminal_rpc::AgentSetup>, cate_protocol::RpcErrorCode>>
    {
        if !matches!(self.state(), ReconnectState::Live { .. }) {
            return None;
        }
        self.session.take_agent_setups()
    }
    pub fn request_agent_limits(&mut self) -> bool {
        matches!(self.state(), ReconnectState::Live { .. }) && self.session.request_agent_limits()
    }
    pub fn take_agent_limits(
        &mut self,
    ) -> Option<Result<Vec<cate_protocol::terminal_rpc::AgentLimits>, cate_protocol::RpcErrorCode>>
    {
        if !matches!(self.state(), ReconnectState::Live { .. }) {
            return None;
        }
        self.session.take_agent_limits()
    }
    /// Asks for the GitHub account's open pull requests; `refresh` asks
    /// GitHub again instead of reusing a recent list.
    pub fn request_pull_requests(&mut self, refresh: bool) -> bool {
        matches!(self.state(), ReconnectState::Live { .. })
            && self.session.request_pull_requests(refresh)
    }
    pub fn take_pull_requests(
        &mut self,
    ) -> Option<Result<cate_protocol::github_rpc::PullRequestsResult, cate_protocol::RpcErrorCode>>
    {
        if !matches!(self.state(), ReconnectState::Live { .. }) {
            return None;
        }
        self.session.take_pull_requests()
    }
    pub fn request_repository_remotes(&mut self) -> bool {
        matches!(self.state(), ReconnectState::Live { .. })
            && self.session.request_repository_remotes()
    }
    pub fn take_repository_remotes(
        &mut self,
    ) -> Option<
        Result<Vec<cate_protocol::repository_rpc::RepositoryRemote>, cate_protocol::RpcErrorCode>,
    > {
        if !matches!(self.state(), ReconnectState::Live { .. }) {
            return None;
        }
        self.session.take_repository_remotes()
    }
    /// Asks how every checkout stands, and which pull request it has.
    pub fn request_worktree_reports(
        &mut self,
        request: &cate_protocol::repository_rpc::WorktreePullRequestsRequest,
    ) -> bool {
        matches!(self.state(), ReconnectState::Live { .. })
            && self.session.request_worktree_reports(request)
    }
    pub fn take_worktree_summaries(
        &mut self,
    ) -> Option<Result<cate_protocol::repository_rpc::WorktreeReports, cate_protocol::RpcErrorCode>>
    {
        self.session.take_worktree_summaries()
    }
    pub fn take_worktree_pull_requests(
        &mut self,
    ) -> Option<cate_protocol::repository_rpc::WorktreePullRequestReport> {
        self.session.take_worktree_pull_requests()
    }
    /// Asks for the GitHub CLI account of the workspace's computer.
    pub fn request_github_connection(&mut self) -> bool {
        matches!(self.state(), ReconnectState::Live { .. })
            && self.session.request_github_connection()
    }
    pub fn github_connection_requested(&self) -> bool {
        self.session.github_connection_requested()
    }
    pub fn take_github_connection(
        &mut self,
    ) -> Option<Result<cate_protocol::github_rpc::GitHubConnection, cate_protocol::RpcErrorCode>>
    {
        if !matches!(self.state(), ReconnectState::Live { .. }) {
            return None;
        }
        self.session.take_github_connection()
    }
    /// Starts, reads or cancels this connection's GitHub sign-in.
    pub fn request_github_login(
        &mut self,
        operation: cate_protocol::github_rpc::GitHubLoginOperation,
    ) -> bool {
        matches!(self.state(), ReconnectState::Live { .. })
            && self.session.request_github_login(operation)
    }
    pub fn take_github_login(
        &mut self,
    ) -> Option<Result<cate_protocol::github_rpc::GitHubLoginState, cate_protocol::RpcErrorCode>>
    {
        if !matches!(self.state(), ReconnectState::Live { .. }) {
            return None;
        }
        self.session.take_github_login()
    }
    pub fn request_agent_approval(&mut self) -> bool {
        matches!(self.state(), ReconnectState::Live { .. }) && self.session.request_agent_approval()
    }
    pub fn take_agent_approval(
        &mut self,
    ) -> Option<Result<cate_protocol::terminal_rpc::AgentApproval, cate_protocol::RpcErrorCode>>
    {
        if !matches!(self.state(), ReconnectState::Live { .. }) {
            return None;
        }
        self.session.take_agent_approval()
    }
    pub fn request_agent_launch(
        &mut self,
        request: cate_protocol::terminal_rpc::AgentLaunchRequest,
    ) -> bool {
        matches!(self.state(), ReconnectState::Live { .. })
            && self.session.request_agent_launch(request)
    }
    pub fn request_agent_hooks(
        &mut self,
        change: Option<cate_protocol::agent_rpc::HookModeChange>,
    ) -> bool {
        matches!(self.state(), ReconnectState::Live { .. })
            && self.session.request_agent_hooks(change)
    }
    pub fn take_agent_hooks(
        &mut self,
    ) -> Option<Result<cate_protocol::agent_rpc::HookPolicySnapshot, cate_protocol::RpcErrorCode>>
    {
        if !matches!(self.state(), ReconnectState::Live { .. }) {
            return None;
        }
        self.session.take_agent_hooks()
    }
    pub fn take_agent_launch(
        &mut self,
    ) -> Option<(
        cate_protocol::terminal_rpc::AgentLaunchRequest,
        Result<cate_protocol::terminal_rpc::LaunchReply, cate_protocol::RpcErrorCode>,
    )> {
        if !matches!(self.state(), ReconnectState::Live { .. }) {
            return None;
        }
        self.session.take_agent_launch()
    }
    pub fn request_historical_usage(
        &mut self,
        request: cate_protocol::agent_rpc::HistoricalUsageRequest,
    ) -> bool {
        matches!(self.state(), ReconnectState::Live { .. })
            && self.session.request_historical_usage(request)
    }
    pub fn cancel_historical_usage(&mut self) {
        self.session.cancel_historical_usage();
    }
    pub fn take_historical_usage_reply(
        &mut self,
    ) -> Option<Result<cate_protocol::agent_rpc::HistoricalUsageReply, cate_protocol::RpcErrorCode>>
    {
        if !matches!(self.state(), ReconnectState::Live { .. }) {
            return None;
        }
        self.session.take_historical_usage_reply()
    }
    pub fn launch_terminal(
        &mut self,
        request: cate_protocol::terminal_rpc::LaunchRequest,
    ) -> Result<cate_client::SessionActionId, cate_client::TerminalConnectionIssue> {
        self.session.launch_terminal(request)
    }
    pub fn launch_terminal_shell(
        &mut self,
        request: cate_protocol::terminal_rpc::ShellLaunchRequest,
    ) -> Result<cate_client::SessionActionId, cate_client::TerminalConnectionIssue> {
        self.session.launch_terminal_shell(request)
    }
    pub fn stop_terminal(
        &mut self,
        request: cate_protocol::terminal_rpc::StopRequest,
    ) -> Result<cate_client::SessionActionId, cate_client::TerminalConnectionIssue> {
        self.session.stop_terminal(request)
    }
    pub fn recover_terminal_action(
        &mut self,
        action: cate_client::SessionActionId,
    ) -> Result<(), cate_client::TerminalConnectionIssue> {
        self.session.recover_terminal_action(action)
    }
    pub fn cancel_terminal_action(&mut self, action: cate_client::SessionActionId) -> bool {
        self.session.cancel_terminal_action(action)
    }
    pub fn forget_terminal_recovery(&mut self, action: cate_client::SessionActionId) -> bool {
        self.session.forget_terminal_recovery(action)
    }
    pub fn take_terminal_action_result(&mut self) -> Option<cate_client::SessionActionResult> {
        self.session.take_terminal_action_result()
    }
    pub fn terminal_input(
        &mut self,
        terminal: u64,
        bytes: Vec<u8>,
    ) -> Result<cate_client::TerminalIntentId, cate_client::TerminalConnectionIssue> {
        self.session.terminal_input(terminal, bytes)
    }
    pub fn terminal_event(
        &mut self,
        view: cate_client::ScreenViewId,
        observed: &cate_protocol::terminal_screen::Cursor,
        event: cate_client::TerminalInputEvent<'_>,
    ) -> Result<Option<cate_client::TerminalIntentId>, cate_client::TerminalConnectionIssue> {
        self.session.terminal_event(view, observed, event)
    }
    pub fn resize_terminal(
        &mut self,
        terminal: u64,
        size: cate_protocol::terminal_screen::Size,
    ) -> Result<cate_client::TerminalIntentId, cate_client::TerminalConnectionIssue> {
        self.session.resize_terminal(terminal, size)
    }
    pub fn set_terminal_palette(
        &mut self,
        terminal: u64,
        palette: cate_protocol::terminal_rpc::LaunchPalette,
    ) -> Result<cate_client::TerminalIntentId, cate_client::TerminalConnectionIssue> {
        self.session.set_terminal_palette(terminal, palette)
    }
    pub fn cancel_terminal(&mut self, intent: cate_client::TerminalIntentId) -> bool {
        self.session.cancel_terminal(intent)
    }
    pub fn take_terminal_result(&mut self) -> Option<cate_client::TerminalResult> {
        self.session.take_terminal_result()
    }
    pub fn search_terminal(
        &mut self,
        cursor: cate_protocol::terminal_screen::Cursor,
        query: String,
        case_sensitive: bool,
        direction: cate_protocol::terminal_rpc::TerminalSearchDirection,
        origin: Option<cate_protocol::terminal_rpc::TerminalTextPoint>,
    ) -> Result<cate_client::TerminalSearchId, cate_client::TerminalSearchIssue> {
        self.session
            .search_terminal(cursor, query, case_sensitive, direction, origin)
    }
    pub fn take_terminal_search(&mut self) -> Option<cate_client::TerminalSearchResult> {
        self.session.take_terminal_search()
    }
    pub fn cancel_terminal_search(&mut self) -> bool {
        self.session.cancel_terminal_search()
    }
    pub fn copy_terminal_text(
        &mut self,
        cursor: cate_protocol::terminal_screen::Cursor,
        selection: cate_protocol::terminal_rpc::TerminalSelection,
    ) -> Result<cate_client::TerminalTextReadId, cate_client::TerminalTextIssue> {
        self.session.copy_terminal_text(cursor, selection)
    }
    pub fn copy_terminal_text_target(
        &mut self,
        target: cate_protocol::terminal_rpc::TerminalTextTarget,
    ) -> Result<cate_client::TerminalTextReadId, cate_client::TerminalTextIssue> {
        self.session.copy_terminal_text_target(target)
    }
    pub fn take_terminal_text(&mut self) -> Option<cate_client::TerminalTextResult> {
        self.session.take_terminal_text()
    }
    pub fn cancel_terminal_text(&mut self) -> bool {
        self.session.cancel_terminal_text()
    }
    pub fn open_screen(
        &mut self,
        terminal: u64,
    ) -> Result<cate_client::ScreenViewId, cate_client::ScreenConnectionIssue> {
        self.session.open_screen(terminal)
    }
    pub fn open_screen_at(
        &mut self,
        terminal: u64,
        offset: u16,
    ) -> Result<cate_client::ScreenViewId, cate_client::ScreenConnectionIssue> {
        self.session.open_screen_at(terminal, offset)
    }
    pub fn set_screen_history_offset(
        &mut self,
        view: cate_client::ScreenViewId,
        offset: u16,
    ) -> Result<bool, cate_client::ScreenConnectionIssue> {
        self.session.set_screen_history_offset(view, offset)
    }
    pub fn close_screen(&mut self, view: cate_client::ScreenViewId) -> bool {
        self.session.close_screen(view)
    }
    pub fn open_directory(
        &mut self,
        view: crate::FilesView,
        path: cate_protocol::file_rpc::FilePath,
    ) -> Result<cate_client::DirectoryListingId, cate_client::DirectoryConnectionIssue> {
        self.session.open_directory(view, path)
    }
    pub fn close_directory(&mut self, view: crate::FilesView) -> bool {
        self.session.close_directory(view)
    }
    pub fn continue_directory(
        &mut self,
        view: crate::FilesView,
        listing: cate_client::DirectoryListingId,
        page: u64,
    ) -> bool {
        self.session.continue_directory(view, listing, page)
    }

    pub fn set_directory_watch_enabled(&mut self, view: crate::FilesView, enabled: bool) {
        self.session.set_directory_watch_enabled(view, enabled);
    }
    pub fn take_directory_page(
        &mut self,
        view: crate::FilesView,
    ) -> Option<cate_client::DirectoryPage> {
        self.session.take_directory_page(view)
    }
    pub fn take_directory_failure(
        &mut self,
        view: crate::FilesView,
    ) -> Option<cate_client::DirectoryFailure> {
        self.session.take_directory_failure(view)
    }
    /// The view's listing, search, editor and watches close and its lane
    /// retires.
    pub fn release_files_view(&mut self, view: crate::FilesView) {
        self.session.release_files_view(view);
    }
    /// A Files view of its own for a new Files panel.
    pub fn new_files_view(&mut self) -> crate::FilesView {
        self.session.new_files_view()
    }
    pub fn watch_editor(
        &mut self,
        view: crate::FilesView,
        buffer: cate_model::TextBufferId,
        after: Option<cate_protocol::file_rpc::text::Head>,
    ) -> Result<(), cate_client::EditorIssue> {
        self.session.watch_editor(view, buffer, after)
    }

    pub fn stop_editor_watch(&mut self, view: crate::FilesView) -> bool {
        self.session.stop_editor_watch(view)
    }

    pub fn take_editor_update(
        &mut self,
        view: crate::FilesView,
    ) -> Option<cate_client::EditorWatchUpdate> {
        self.session.take_editor_update(view)
    }

    pub fn submit_editor(
        &mut self,
        view: crate::FilesView,
        command: cate_client::EditorCommand,
    ) -> Result<(), cate_client::EditorIssue> {
        self.session.submit_editor(view, command)
    }
    pub fn take_editor_result(
        &mut self,
        view: crate::FilesView,
    ) -> Option<cate_client::EditorResult> {
        self.session.take_editor_result(view)
    }
    pub fn editor_history(
        &self,
        view: crate::FilesView,
        buffer: cate_model::TextBufferId,
    ) -> cate_client::EditorHistoryState {
        self.session.editor_history(view, buffer)
    }
    pub fn submit_editor_history(
        &mut self,
        view: crate::FilesView,
        observed: &cate_protocol::file_rpc::text::Head,
        direction: cate_client::EditorHistoryDirection,
    ) -> Result<(), cate_client::EditorIssue> {
        self.session
            .submit_editor_history(view, observed, direction)
    }
    pub fn read_file(
        &mut self,
        path: cate_protocol::file_rpc::FilePath,
        max_bytes: u32,
    ) -> Result<cate_client::FileReadId, cate_client::FileConnectionIssue> {
        self.session.read_file(path, max_bytes)
    }
    pub fn take_file_result(&mut self) -> Option<cate_client::FileReadResult> {
        self.session.take_file_result()
    }
    pub fn cancel_file(&mut self) -> bool {
        self.session.cancel_file()
    }
    pub fn read_file_owned(
        &mut self,
        path: cate_protocol::file_rpc::FilePath,
        max_bytes: u32,
    ) -> Result<cate_client::FileReadId, cate_client::FileConnectionIssue> {
        self.session.read_file_owned(path, max_bytes)
    }
    pub fn read_file_owned_with_source(
        &mut self,
        path: cate_protocol::file_rpc::FilePath,
        max_bytes: u32,
        observed: Option<cate_protocol::file_rpc::FileSourcePage>,
    ) -> Result<cate_client::FileReadId, cate_client::FileConnectionIssue> {
        self.session
            .read_file_owned_with_source(path, max_bytes, observed)
    }
    pub fn read_worktree_file_owned(
        &mut self,
        checkout: cate_protocol::repository_rpc::WorktreeRepositorySelection,
        path: cate_protocol::file_rpc::FilePath,
        max_bytes: u32,
    ) -> Result<cate_client::FileReadId, cate_client::FileConnectionIssue> {
        self.session
            .read_worktree_file_owned(checkout, path, max_bytes)
    }
    pub fn read_handoff_file_owned(
        &mut self,
        proof: cate_protocol::file_rpc::FileHandoff,
        max_bytes: u32,
    ) -> Result<cate_client::FileReadId, cate_client::FileConnectionIssue> {
        self.session.read_handoff_file_owned(proof, max_bytes)
    }
    pub fn read_repository_sides_owned(
        &mut self,
        checkout: Option<cate_protocol::repository_rpc::WorktreeRepositorySelection>,
        diff: cate_protocol::repository_rpc::DiffRequest,
    ) -> Result<cate_client::FileReadId, cate_client::FileConnectionIssue> {
        self.session.read_repository_sides_owned(checkout, diff)
    }
    pub fn take_file_result_for(
        &mut self,
        id: cate_client::FileReadId,
    ) -> Option<cate_client::FileReadResult> {
        self.session.take_file_result_for(id)
    }
    pub(crate) fn read_file_to_snapshot(
        &mut self,
        path: cate_protocol::file_rpc::FilePath,
        observed: Option<cate_protocol::file_rpc::FileSourcePage>,
        file: tokio::fs::File,
    ) -> Result<cate_client::FileReadId, cate_client::FileConnectionIssue> {
        self.session.read_file_to_snapshot(path, observed, file)
    }
    #[cfg(all(target_os = "macos", feature = "native-ui"))]
    pub(crate) fn read_pdf_to_snapshot(
        &mut self,
        path: cate_protocol::file_rpc::FilePath,
        observed: cate_protocol::file_rpc::FileSourcePage,
        file: tokio::fs::File,
    ) -> Result<cate_client::FileReadId, cate_client::FileConnectionIssue> {
        self.session.read_pdf_to_snapshot(path, observed, file)
    }
    pub(crate) fn take_file_snapshot(
        &mut self,
        id: cate_client::FileReadId,
    ) -> Option<(u64, tokio::fs::File)> {
        self.session.take_file_snapshot(id)
    }
    pub fn cancel_file_read(&mut self, id: cate_client::FileReadId) -> bool {
        self.session.cancel_file_read(id)
    }
    /// Capture an immutable binary file through the admitted source runtime.
    pub async fn capture_workspace_file(
        &mut self,
        path: cate_protocol::file_rpc::FilePath,
    ) -> Result<Vec<u8>, DocumentTransportError> {
        self.session.capture_workspace_file(path, None).await
    }
    /// Capture a regular file selected from this connection's displayed directory page.
    pub async fn capture_listed_workspace_file(
        &mut self,
        path: cate_protocol::file_rpc::FilePath,
        observed: cate_protocol::file_rpc::FileSourcePage,
    ) -> Result<Vec<u8>, DocumentTransportError> {
        self.session
            .capture_workspace_file(path, Some(observed))
            .await
    }
    /// Upload and publish an immutable file through the admitted destination runtime.
    pub async fn import_workspace_file(
        &mut self,
        destination: cate_protocol::file_rpc::CreateEntryRequest,
        bytes: Vec<u8>,
        observed: Option<cate_protocol::file_rpc::FileSourcePage>,
    ) -> Result<cate_protocol::file_rpc::FilePath, DocumentTransportError> {
        self.session
            .import_workspace_file(destination, bytes, observed)
            .await
    }
    pub fn start_file_watch(
        &mut self,
        view: crate::FilesView,
        request: cate_protocol::file_rpc::watch::Request,
    ) -> bool {
        self.session.start_file_watch(view, request)
    }
    pub fn take_file_watch_result(
        &mut self,
        view: crate::FilesView,
    ) -> Option<Result<cate_protocol::file_rpc::watch::Snapshot, cate_protocol::RpcError>> {
        self.session.take_file_watch_result(view)
    }
    pub fn cancel_file_watch(&mut self, view: crate::FilesView) {
        self.session.cancel_file_watch(view);
    }
    pub async fn create_workspace_directory(
        &mut self,
        request: &cate_protocol::file_rpc::CreateEntryRequest,
    ) -> Result<cate_protocol::file_rpc::FilePath, DocumentTransportError> {
        self.create_workspace_entry::<cate_protocol::file_rpc::CreateDirectory>(request)
            .await
    }
    pub async fn create_workspace_file(
        &mut self,
        request: &cate_protocol::file_rpc::CreateEntryRequest,
    ) -> Result<cate_protocol::file_rpc::FilePath, DocumentTransportError> {
        self.create_workspace_entry::<cate_protocol::file_rpc::CreateFile>(request)
            .await
    }
    async fn create_workspace_entry<M>(
        &mut self,
        request: &cate_protocol::file_rpc::CreateEntryRequest,
    ) -> Result<cate_protocol::file_rpc::FilePath, DocumentTransportError>
    where
        M: RpcMethod<
                Params = cate_protocol::file_rpc::CreateEntryRequest,
                Output = cate_protocol::file_rpc::FilePath,
            >,
    {
        let expected = request.destination().ok_or_else(|| {
            DocumentTransportError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid workspace entry destination",
            ))
        })?;
        let actual = self.session.runtime_request::<M>(request).await?;
        if actual != expected {
            return Err(DocumentTransportError::Controller(
                cate_client::DocumentConnectionIssue::MalformedReply,
            ));
        }
        Ok(actual)
    }
    pub async fn rename_workspace_entry(
        &mut self,
        request: &cate_protocol::file_rpc::RenameEntryRequest,
    ) -> Result<cate_protocol::file_rpc::FilePath, DocumentTransportError> {
        let (_, expected) = request.paths().ok_or_else(|| {
            DocumentTransportError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid workspace entry rename",
            ))
        })?;
        let actual = self
            .session
            .runtime_request::<cate_protocol::file_rpc::RenameEntry>(request)
            .await?;
        if actual != expected {
            return Err(DocumentTransportError::Controller(
                cate_client::DocumentConnectionIssue::MalformedReply,
            ));
        }
        Ok(actual)
    }
    pub async fn move_workspace_entry(
        &mut self,
        request: &cate_protocol::file_rpc::MoveEntryRequest,
    ) -> Result<cate_protocol::file_rpc::FilePath, DocumentTransportError> {
        let (_, expected) = request.paths().ok_or_else(|| {
            DocumentTransportError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid workspace entry move",
            ))
        })?;
        let actual = self
            .session
            .runtime_request::<cate_protocol::file_rpc::MoveEntry>(request)
            .await?;
        if actual != expected {
            return Err(DocumentTransportError::Controller(
                cate_client::DocumentConnectionIssue::MalformedReply,
            ));
        }
        Ok(actual)
    }
    /// The address that shows a workspace file in a Browser.
    pub async fn serve_workspace_page(
        &mut self,
        path: &cate_protocol::file_rpc::FilePath,
    ) -> Result<String, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::file_rpc::ServeUrl>(path)
            .await
    }
    pub async fn remove_workspace_entry(
        &mut self,
        request: &cate_protocol::file_rpc::RemoveEntryRequest,
    ) -> Result<cate_protocol::file_rpc::FilePath, DocumentTransportError> {
        let expected = request.path().ok_or_else(|| {
            DocumentTransportError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid workspace entry removal",
            ))
        })?;
        let actual = self
            .session
            .runtime_request::<cate_protocol::file_rpc::RemoveEntry>(request)
            .await?;
        if actual != expected {
            return Err(DocumentTransportError::Controller(
                cate_client::DocumentConnectionIssue::MalformedReply,
            ));
        }
        Ok(actual)
    }
    /// Copies one entry inside the workspace; answers the free path it took.
    pub async fn copy_workspace_entry(
        &mut self,
        request: &cate_protocol::file_rpc::CopyEntryRequest,
    ) -> Result<cate_protocol::file_rpc::FilePath, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::file_rpc::CopyEntry>(request)
            .await
    }
    pub async fn search_workspace_files(
        &mut self,
        request: &cate_protocol::file_rpc::search::Search,
    ) -> Result<cate_protocol::file_rpc::search::SearchResult, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::file_rpc::Search>(request)
            .await
    }
    pub fn start_workspace_search(
        &mut self,
        view: crate::FilesView,
        request: cate_protocol::file_rpc::search::Search,
    ) -> Result<cate_client::WorkspaceSearchId, cate_client::WorkspaceSearchIssue> {
        self.session.start_workspace_search(view, request)
    }
    pub fn take_workspace_search_update(
        &mut self,
        view: crate::FilesView,
    ) -> Option<cate_client::WorkspaceSearchUpdate> {
        self.session.take_workspace_search_update(view)
    }
    pub fn cancel_workspace_search(&mut self, view: crate::FilesView) -> bool {
        self.session.cancel_workspace_search(view)
    }
    pub fn enable_presence(&mut self) -> Result<bool, DocumentTransportError> {
        let enabled = self.session.enable_presence()?;
        if enabled && let Some(attempt) = self.policy.current_attempt() {
            self.policy.synchronizing(attempt);
        }
        Ok(enabled)
    }
    pub fn enable_bookmarks(&mut self) -> bool {
        self.session.enable_bookmarks()
    }
    pub fn pause_bookmark_feed(&mut self) {
        self.session.pause_bookmark_feed();
    }
    pub fn submit_bookmark_change(&mut self, change: cate_client::BookmarkChange) -> bool {
        self.session.submit_bookmark_change(change)
    }
    pub fn take_bookmark_change_result(
        &mut self,
    ) -> Option<Result<(), cate_client::BookmarkFailure>> {
        self.session.take_bookmark_change_result()
    }
    pub fn retry_bookmark_feed(&mut self) -> bool {
        self.session.retry_bookmark_feed()
    }
    pub fn open_saved_passwords(&mut self) {
        self.session.open_saved_passwords();
    }
    pub fn close_saved_passwords(&mut self) {
        self.session.close_saved_passwords();
    }
    pub fn saved_passwords(&self) -> Option<&cate_client::SavedPasswords> {
        self.session.saved_passwords()
    }
    pub fn saved_passwords_mut(&mut self) -> Option<&mut cate_client::SavedPasswords> {
        self.session.saved_passwords_mut()
    }
    pub fn watch_browser_downloads(&mut self) -> bool {
        self.session.watch_browser_downloads()
    }
    pub fn stop_watching_browser_downloads(&mut self) {
        self.session.stop_watching_browser_downloads();
    }
    pub fn refresh_browser_downloads(&mut self) -> bool {
        self.session.refresh_browser_downloads()
    }
    pub fn open_browser_download(&mut self, id: &str) -> bool {
        self.session.open_browser_download(id)
    }
    pub fn subscribe_browser_download_progress(
        &self,
    ) -> tokio::sync::watch::Receiver<Option<crate::BrowserDownloadProgress>> {
        self.session.subscribe_browser_download_progress()
    }
    pub fn save_browser_download_to(&mut self, id: &str, destination: PathBuf) -> bool {
        self.session.save_browser_download_to(id, destination)
    }
    pub fn cancel_browser_download_transfer(&mut self) -> bool {
        self.session.cancel_browser_download_transfer()
    }
    pub fn take_browser_download_save(
        &mut self,
    ) -> Option<Result<(), crate::BrowserDownloadSaveError>> {
        self.session.take_browser_download_save()
    }
    pub fn take_browser_download(
        &mut self,
    ) -> Option<Result<cate_client::BrowserDownloadPayload, cate_client::BrowserDataFailure>> {
        self.session.take_browser_download()
    }
    pub fn remove_browser_download(&mut self, id: &str) -> bool {
        self.session.remove_browser_download(id)
    }
    pub fn take_browser_download_removal(
        &mut self,
    ) -> Option<Result<(), cate_client::BrowserDataFailure>> {
        self.session.take_browser_download_removal()
    }
    pub fn publish_browser_download(
        &mut self,
        url: String,
        filename: String,
        bytes: Vec<u8>,
    ) -> bool {
        self.session.publish_browser_download(url, filename, bytes)
    }
    pub fn publish_browser_download_file(
        &mut self,
        source: crate::BrowserDownloadFile,
    ) -> Result<(), crate::BrowserDownloadFile> {
        self.session.publish_browser_download_file(source)
    }
    pub fn take_browser_download_publication(
        &mut self,
    ) -> Option<
        Result<cate_protocol::browser_data_rpc::BrowserDownload, cate_client::BrowserDataFailure>,
    > {
        self.session.take_browser_download_publication()
    }
    pub async fn read_browser_upload_files(
        &mut self,
        paths: &[String],
    ) -> Result<Vec<(String, Vec<u8>)>, DocumentTransportError> {
        self.session.read_browser_upload_files(paths).await
    }
    pub async fn browser_password_lookup(
        &mut self,
        url: String,
    ) -> Result<Vec<cate_protocol::browser_password_rpc::SavedLogin>, DocumentTransportError> {
        use cate_protocol::browser_password_rpc::{LoginPage, Lookup};
        self.session
            .runtime_request::<Lookup>(&LoginPage { url })
            .await
    }

    pub async fn browser_password_for_fill(
        &mut self,
        login: &cate_protocol::browser_password_rpc::SavedLogin,
    ) -> Result<Option<cate_protocol::browser_password_rpc::RevealedPassword>, DocumentTransportError>
    {
        use cate_protocol::browser_password_rpc::Reveal;
        self.session.runtime_request::<Reveal>(login).await
    }

    pub fn query_browser_history(
        &mut self,
        query: cate_protocol::browser_history_rpc::HistoryQuery,
    ) -> bool {
        self.session.query_browser_history(query)
    }
    pub fn stop_browser_history_query(&mut self) {
        self.session.stop_browser_history_query();
    }
    pub fn submit_browser_history_change(&mut self, change: cate_client::HistoryChange) -> bool {
        self.session.submit_browser_history_change(change)
    }
    pub fn take_browser_history_result(
        &mut self,
    ) -> Option<Result<(), cate_client::BrowserDataFailure>> {
        self.session.take_browser_history_result()
    }
    pub fn submit_browser_page_driver_command(
        &mut self,
        command: cate_client::PageDriverCommand,
    ) -> bool {
        self.session.submit_browser_page_driver_command(command)
    }
    pub fn take_browser_page_driver_result(
        &mut self,
    ) -> Option<Result<cate_client::PageDriverResult, cate_client::BrowserDataFailure>> {
        self.session.take_browser_page_driver_result()
    }
    pub fn declare_driven_browser_pages(
        &mut self,
        pages: cate_protocol::browser_data_rpc::DrivenPages,
    ) -> bool {
        self.session.declare_driven_browser_pages(pages)
    }
    pub fn take_browser_page_operation(
        &mut self,
    ) -> Option<cate_protocol::browser_data_rpc::PageOperation> {
        self.session.take_browser_page_operation()
    }
    pub fn report_browser_page_operation(
        &mut self,
        id: u64,
        outcome: cate_protocol::browser_data_rpc::PageOperationOutcome,
    ) -> bool {
        self.session.report_browser_page_operation(id, outcome)
    }
    pub fn report_browser_page_result(
        &mut self,
        id: u64,
        result: cate_protocol::browser_data_rpc::PageOperationResult,
    ) -> bool {
        self.session.report_browser_page_result(id, result)
    }
    pub fn publish_presence(
        &mut self,
        view: PresenceView,
        active: bool,
    ) -> Result<(), DocumentTransportError> {
        self.session.publish_presence(view, active)
    }
    /// See `LocalDocumentSession::arrange_windows`.
    pub fn arrange_windows(&mut self, saved: cate_client::WindowDocks) {
        self.session.arrange_windows(saved);
    }
    /// See `LocalDocumentSession::edit_window`.
    pub fn edit_window(&mut self, operation: &cate_model::Operation) -> bool {
        self.session.edit_window(operation)
    }
    pub fn submit(&mut self, batch: Batch) -> Result<LocalEditId, DocumentConnectionIssue> {
        self.session.submit(batch)
    }
    /// Submits an edit that shows only once the runtime accepted it.
    pub fn submit_held(&mut self, batch: Batch) -> Result<LocalEditId, DocumentConnectionIssue> {
        self.session.submit_held(batch)
    }
    /// The programs and unsaved files that removing exactly `panels` would end.
    pub async fn prepare_close(
        &mut self,
        panels: Vec<cate_model::PanelId>,
    ) -> Result<Vec<cate_protocol::CloseBlocker>, DocumentTransportError> {
        self.session.prepare_close(panels).await
    }
    pub fn submit_layout_history(
        &mut self,
        direction: LayoutHistoryDirection,
    ) -> Result<LocalEditId, DocumentConnectionIssue> {
        self.session.submit_layout_history(direction)
    }
    pub fn take_expired_layout_edit(&mut self) -> Option<LocalEditId> {
        self.session.take_expired_layout_edit()
    }
    pub fn withdraw(&mut self, id: LocalEditId) -> Result<(), DocumentConnectionIssue> {
        self.session.withdraw(id)
    }
    pub fn resynchronize(&mut self) -> Result<(), DocumentConnectionIssue> {
        self.session.resynchronize()?;
        if let Some(attempt) = self.policy.current_attempt() {
            self.policy.synchronizing(attempt);
        }
        Ok(())
    }
    /// Explicit user retry/open intent dials at once, also after a failure
    /// that stopped the retries.
    pub fn retry(&mut self) -> Result<(), ReconnectError> {
        self.policy.start(self.origin.elapsed())?;
        self.next_dial = None;
        self.stopped_runtime = None;
        self.dialing = None;
        self.incompatible_attempt = None;
        self.session.disconnect();
        Ok(())
    }

    /// What closing the workspace on this device would end, or `None` when
    /// the runtime is not connected or does not answer in time.
    pub async fn leave_outcome(&mut self) -> Option<cate_protocol::runtime_rpc::LeaveOutcome> {
        if !matches!(self.state(), ReconnectState::Live { .. }) {
            return None;
        }
        let machine = self.on_machine();
        let declaration = self.declaration.clone();
        let asked = async {
            match machine {
                // The machine knows what keeps a workspace open.
                Some((route, id)) => route
                    .call::<workspaces_rpc::WhenLeft>(
                        declaration,
                        &workspaces_rpc::LeaveQuery { id: Some(id) },
                    )
                    .await
                    .ok(),
                None => self
                    .session
                    .runtime_request::<cate_protocol::runtime_rpc::WhenLeft>(&())
                    .await
                    .ok(),
            }
        };
        tokio::time::timeout(LEAVE_OUTCOME, asked).await.ok()?
    }

    /// The way to the daemon of the workspace's computer and the workspace's
    /// id there, unless the folder has a runtime of its own.
    pub(crate) fn on_machine(&self) -> Option<(MachineRoute, String)> {
        match &self.endpoint {
            WorkspaceEndpoint::Local(address) => address.workspace().map(|id| {
                (
                    MachineRoute::Local(address.socket().to_owned()),
                    id.to_owned(),
                )
            }),
            WorkspaceEndpoint::Machine(endpoint) => Some((
                MachineRoute::Bridge(Box::new(endpoint.clone())),
                endpoint.id(),
            )),
            WorkspaceEndpoint::Network(_) => None,
        }
    }

    /// What runs in the workspace and ends when it stops.
    pub(crate) async fn stop_work(&mut self) -> Vec<cate_protocol::runtime_rpc::RunningWork> {
        if let Some((route, id)) = self.on_machine() {
            return machine_entry(&route, self.declaration.clone(), &id)
                .await
                .map_or_else(|_| Vec::new(), |(_, entry)| entry.work);
        }
        self.leave_outcome()
            .await
            .map_or_else(Vec::new, |outcome| outcome.work)
    }

    /// How stopping a workspace of the machine stands.
    async fn machine_stop_status(
        &mut self,
        route: &MachineRoute,
        id: &str,
        epoch: EpochId,
    ) -> io::Result<cate_protocol::runtime_rpc::StopStatus> {
        use cate_protocol::runtime_rpc::{Readiness, StopStatus};
        let (revision, entry) = machine_entry(route, self.declaration.clone(), id).await?;
        let device = cate_foundation::device_id(&self.declaration.public_key);
        let shared = entry.devices.iter().any(|other| other.id != device);
        let busy = !entry.work.is_empty();
        Ok(StopStatus {
            epoch,
            readiness: match (shared, busy) {
                (true, _) => Readiness::Shared,
                (false, true) => Readiness::Busy,
                (false, false) => Readiness::Idle,
            },
            clients: u32::try_from(entry.devices.len()).unwrap_or(u32::MAX),
            membership_revision: revision,
            busy,
        })
    }

    /// Disconnects after telling the runtime that this device leaves on
    /// purpose, so a runtime nobody else uses stops now instead of waiting
    /// for a dropped connection to return. A runtime that does not answer in
    /// time is just disconnected.
    pub async fn leave(&mut self) {
        if matches!(self.state(), ReconnectState::Live { .. }) {
            let _ = tokio::time::timeout(
                LEAVE,
                self.session
                    .runtime_request::<cate_protocol::runtime_rpc::Leave>(&()),
            )
            .await;
        }
        self.stop();
    }

    pub async fn runtime_lifetime_policy(
        &mut self,
    ) -> Result<cate_protocol::runtime_rpc::LifetimeSnapshot, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::runtime_rpc::LifetimePolicy>(&())
            .await
    }

    /// The workspace file a path in terminal output names, resolved by the
    /// runtime against the terminal's working directory.
    pub async fn resolve_terminal_link(
        &mut self,
        request: &cate_protocol::terminal_rpc::TerminalLinkRequest,
    ) -> Result<cate_protocol::terminal_rpc::TerminalLinkReply, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::terminal_rpc::ResolveLink>(request)
            .await
    }

    pub async fn runtime_power_status(
        &mut self,
    ) -> Result<cate_protocol::runtime_rpc::PowerSnapshot, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::runtime_rpc::PowerStatus>(&())
            .await
    }

    /// Queue a one-shot read or a long poll alongside the normal workspace requests.
    pub fn observe_power(
        &mut self,
        after: Option<cate_protocol::runtime_rpc::PowerCursor>,
    ) -> bool {
        matches!(self.state(), ReconnectState::Live { .. }) && self.session.observe_power(after)
    }

    /// Retire an outstanding observation and queue an explicit manual change.
    pub fn change_power(&mut self, change: &cate_protocol::runtime_rpc::PowerChange) -> bool {
        matches!(self.state(), ReconnectState::Live { .. }) && self.session.change_power(change)
    }

    pub fn take_power_reply(
        &mut self,
    ) -> Option<Result<cate_protocol::runtime_rpc::PowerSnapshot, cate_protocol::RpcError>> {
        self.session.take_power_reply()
    }

    pub fn cancel_power_observation(&mut self) {
        self.session.cancel_power_observation();
    }

    pub fn observe_lifetime(
        &mut self,
        after: Option<cate_protocol::runtime_rpc::LifetimeCursor>,
    ) -> bool {
        matches!(self.state(), ReconnectState::Live { .. }) && self.session.observe_lifetime(after)
    }

    pub fn change_lifetime_availability(
        &mut self,
        change: &cate_protocol::runtime_rpc::LifetimeChange,
    ) -> bool {
        matches!(self.state(), ReconnectState::Live { .. })
            && self.session.change_lifetime_availability(change)
    }

    pub fn change_lifetime_activity(
        &mut self,
        change: &cate_protocol::runtime_rpc::LifetimeActivityChange,
    ) -> bool {
        matches!(self.state(), ReconnectState::Live { .. })
            && self.session.change_lifetime_activity(change)
    }

    pub fn take_lifetime_reply(
        &mut self,
    ) -> Option<Result<cate_protocol::runtime_rpc::LifetimeSnapshot, cate_protocol::RpcError>> {
        self.session.take_lifetime_reply()
    }

    pub fn cancel_lifetime_observation(&mut self) {
        self.session.cancel_lifetime_observation();
    }

    /// Queue a workspace settings read or long poll; `None` asks for a snapshot.
    pub fn observe_workspace_settings(
        &mut self,
        after: Option<cate_protocol::runtime_rpc::WorkspaceSettingsCursor>,
    ) -> bool {
        matches!(self.state(), ReconnectState::Live { .. })
            && self.session.observe_workspace_settings(after)
    }

    pub fn set_workspace_setting(
        &mut self,
        change: &cate_protocol::runtime_rpc::WorkspaceSettingChange,
    ) -> bool {
        matches!(self.state(), ReconnectState::Live { .. })
            && self.session.set_workspace_setting(change)
    }

    /// The next settings reply and whether it answered an observation.
    #[allow(clippy::type_complexity)]
    pub fn take_workspace_settings_reply(
        &mut self,
    ) -> Option<(
        Result<cate_protocol::runtime_rpc::WorkspaceSettingsFeed, cate_protocol::RpcError>,
        bool,
    )> {
        self.session.take_workspace_settings_reply()
    }

    pub fn cancel_workspace_settings_observation(&mut self) {
        self.session.cancel_workspace_settings_observation();
    }

    pub fn agent_review(&mut self) -> &mut cate_client::AgentReviewConnection {
        self.session.agent_review()
    }

    pub fn agent_conversation_connection(
        &mut self,
    ) -> &mut cate_client::AgentConversationConnection {
        self.session.agent_conversation_connection()
    }

    pub fn agent_thread_watches(&mut self) -> &mut cate_client::AgentThreadWatches {
        self.session.agent_thread_watches()
    }

    pub fn agent_prompt_connection(&mut self) -> &mut cate_client::AgentPromptConnection {
        self.session.agent_prompt_connection()
    }

    /// Wait for a changed power snapshot or the observation heartbeat.
    pub async fn poll_runtime_power_status(
        &mut self,
        after: &cate_protocol::runtime_rpc::PowerCursor,
    ) -> Result<cate_protocol::runtime_rpc::PowerSnapshot, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::runtime_rpc::PollPowerStatus>(after)
            .await
    }

    pub async fn set_runtime_keep_awake(
        &mut self,
        change: &cate_protocol::runtime_rpc::PowerChange,
    ) -> Result<cate_protocol::runtime_rpc::PowerSnapshot, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::runtime_rpc::SetKeepAwake>(change)
            .await
    }

    /// Wait for a newer durable policy or a heartbeat. Dropping the future
    /// retires its request when the session next steps or sends a runtime command.
    pub async fn poll_runtime_lifetime_policy(
        &mut self,
        after: &cate_protocol::runtime_rpc::LifetimeCursor,
    ) -> Result<cate_protocol::runtime_rpc::LifetimeSnapshot, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::runtime_rpc::PollLifetimePolicy>(after)
            .await
    }

    pub async fn set_runtime_always_available(
        &mut self,
        change: &cate_protocol::runtime_rpc::LifetimeChange,
    ) -> Result<cate_protocol::runtime_rpc::LifetimeSnapshot, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::runtime_rpc::SetAlwaysAvailable>(change)
            .await
    }

    pub async fn set_runtime_lifetime_activity(
        &mut self,
        change: &cate_protocol::runtime_rpc::LifetimeActivityChange,
    ) -> Result<cate_protocol::runtime_rpc::LifetimeSnapshot, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::runtime_rpc::SetLifetimeActivity>(change)
            .await
    }

    pub async fn agent_hook_policy(
        &mut self,
    ) -> Result<cate_protocol::agent_rpc::HookPolicySnapshot, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::agent_rpc::HookPolicy>(&())
            .await
    }

    pub async fn agent_activity(
        &mut self,
    ) -> Result<cate_protocol::agent_rpc::ActivitySnapshot, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::agent_rpc::Activity>(&())
            .await
    }

    pub async fn agent_prompts(
        &mut self,
        session: &cate_protocol::terminal_rpc::SessionId,
    ) -> Result<cate_protocol::agent_rpc::PromptQueue, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::agent_rpc::Prompts>(session)
            .await
    }

    /// Queues a prompt for an agent; whether the runtime took it. A queue that
    /// changed meanwhile is read once more.
    pub async fn send_agent_prompt(
        &mut self,
        agent: &cate_protocol::external_api::TerminalResource,
        text: String,
    ) -> bool {
        use cate_protocol::agent_rpc::{
            ChangeTerminalPrompt, PromptAction, TerminalPromptChange, TerminalPrompts,
        };
        for _ in 0..2 {
            let queue = self.session.runtime_request::<TerminalPrompts>(agent).await;
            let Ok(queue) = queue else {
                return false;
            };
            let change = TerminalPromptChange {
                terminal: agent.clone(),
                expected_revision: queue.revision,
                action: PromptAction::Enqueue { text: text.clone() },
            };
            let change = self
                .session
                .runtime_request::<ChangeTerminalPrompt>(&change);
            match change.await {
                Ok(_) => return true,
                Err(DocumentTransportError::Controller(DocumentConnectionIssue::Remote(
                    refused,
                ))) if refused.code == cate_protocol::RpcErrorCode::Conflict => {}
                Err(_) => return false,
            }
        }
        false
    }

    pub async fn interrupt_agent(
        &mut self,
        target: &cate_protocol::external_api::TerminalResource,
    ) -> Result<(), DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::agent_rpc::Interrupt>(target)
            .await
    }

    pub async fn agent_conversation(
        &mut self,
        request: &cate_protocol::agent_rpc::ConversationRequest,
    ) -> Result<cate_protocol::agent_rpc::ConversationPage, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::agent_rpc::Conversation>(request)
            .await
    }

    pub async fn repository_worktrees(
        &mut self,
    ) -> Result<cate_protocol::repository_rpc::WorktreeInventory, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::repository_rpc::Worktrees>(&())
            .await
    }

    pub async fn repository_verify_worktree_archive(
        &mut self,
        request: &cate_protocol::repository_rpc::VerifyWorktreeArchiveRequest,
    ) -> Result<cate_protocol::repository_rpc::WorktreeArchive, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::repository_rpc::VerifyWorktreeArchive>(request)
            .await
    }

    pub async fn repository_adopt_worktree(
        &mut self,
        request: &cate_protocol::repository_rpc::AdoptWorktreeRequest,
    ) -> Result<cate_protocol::repository_rpc::LinkedWorktree, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::repository_rpc::AdoptWorktree>(request)
            .await
    }

    pub async fn repository_create_worktree(
        &mut self,
        request: &cate_protocol::repository_rpc::CreateWorktreeRequest,
    ) -> Result<cate_protocol::repository_rpc::LinkedWorktree, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::repository_rpc::CreateWorktree>(request)
            .await
    }

    pub async fn repository_forget_worktree(
        &mut self,
        request: &cate_protocol::repository_rpc::ForgetWorktreeRequest,
    ) -> Result<(), DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::repository_rpc::ForgetWorktree>(request)
            .await
    }

    pub async fn repository_remove_worktree(
        &mut self,
        request: &cate_protocol::repository_rpc::RemoveWorktreeRequest,
    ) -> Result<cate_protocol::repository_rpc::WorktreeArchive, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::repository_rpc::RemoveWorktree>(request)
            .await
    }

    pub async fn repository_restore_worktree(
        &mut self,
        request: &cate_protocol::repository_rpc::RestoreWorktreeRequest,
    ) -> Result<cate_protocol::repository_rpc::LinkedWorktree, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::repository_rpc::RestoreWorktree>(request)
            .await
    }

    pub async fn repository_status(
        &mut self,
    ) -> Result<cate_protocol::repository_rpc::RepositoryStatus, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::repository_rpc::Status>(&())
            .await
    }

    pub async fn repository_worktree_status(
        &mut self,
        checkout: &cate_protocol::repository_rpc::WorktreeRepositorySelection,
    ) -> Result<cate_protocol::repository_rpc::RepositoryStatus, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::repository_rpc::WorktreeStatus>(checkout)
            .await
    }

    pub async fn resolve_external_file(
        &mut self,
        request: &cate_protocol::repository_rpc::ExternalFileRequest,
    ) -> Result<Option<cate_protocol::repository_rpc::ExternalFileTarget>, DocumentTransportError>
    {
        let target = self
            .session
            .runtime_request::<cate_protocol::repository_rpc::ResolveExternalFile>(request)
            .await?;
        if target
            .as_ref()
            .is_some_and(|target| !target.valid_for(request))
        {
            return Err(DocumentTransportError::Controller(
                DocumentConnectionIssue::MalformedReply,
            ));
        }
        Ok(target)
    }

    /// Every page of the Changes list.
    pub async fn repository_combined_status(
        &mut self,
        request: &cate_protocol::repository_rpc::CombinedStatusRequest,
    ) -> Result<cate_protocol::repository_rpc::CombinedRepositoryStatus, DocumentTransportError>
    {
        use cate_protocol::{RpcErrorCode, repository_rpc::CombinedStatus};

        let mut attempts = 3;
        'list: loop {
            let mut request = request.clone();
            let mut list = self
                .session
                .runtime_request::<CombinedStatus>(&request)
                .await?;
            while let Some(next) = list.next.take() {
                // The runtime ends a page with one of its rows.
                if list
                    .rows
                    .last()
                    .is_some_and(|row| row.index_path > next.path)
                    || request
                        .after
                        .as_ref()
                        .is_some_and(|after| after.path >= next.path)
                {
                    return Err(DocumentTransportError::Controller(
                        DocumentConnectionIssue::MalformedReply,
                    ));
                }
                request.after = Some(next);
                let page = self
                    .session
                    .runtime_request::<CombinedStatus>(&request)
                    .await;
                match page {
                    Ok(page) => {
                        list.rows.extend(page.rows);
                        list.next = page.next;
                    }
                    // The list changed meanwhile.
                    Err(DocumentTransportError::Controller(DocumentConnectionIssue::Remote(
                        error,
                    ))) if error.code == RpcErrorCode::Conflict && attempts > 1 => {
                        attempts -= 1;
                        continue 'list;
                    }
                    Err(error) => return Err(error),
                }
            }
            return Ok(list);
        }
    }

    /// The prompt for reviewing the recorded edits of `request`'s scope;
    /// otherwise why there is none.
    pub async fn agent_review_prompt(
        &mut self,
        request: &cate_protocol::agent_rpc::ReviewPromptRequest,
    ) -> Result<String, String> {
        self.session
            .runtime_request::<cate_protocol::agent_rpc::ReviewPrompt>(request)
            .await
            .map_err(|error| match error {
                DocumentTransportError::Controller(DocumentConnectionIssue::Remote(refused)) => {
                    refused.message
                }
                _ => "Could not start agent review".into(),
            })
    }

    /// The draft with the context the agent of `panel` would get, if there is
    /// any; otherwise why it could not be read.
    pub async fn preview_context(
        &mut self,
        panel: cate_model::PanelId,
    ) -> Result<Option<cate_model::FilePath>, String> {
        let request = cate_protocol::agent_rpc::ContextPreviewRequest { panel, draft: true };
        self.session
            .runtime_request::<cate_protocol::agent_rpc::PreviewContext>(&request)
            .await
            .map(|preview| preview.file)
            .map_err(|error| match error {
                DocumentTransportError::Controller(DocumentConnectionIssue::Remote(refused)) => {
                    refused.message
                }
                _ => "Could not preview the context".into(),
            })
    }

    pub async fn repository_apply_command(
        &mut self,
        request: &cate_protocol::repository_rpc::ApplyCommandRequest,
    ) -> Result<String, DocumentTransportError> {
        let mut request = request.clone();
        let mut command = String::new();
        loop {
            let part = self
                .session
                .runtime_request::<cate_protocol::repository_rpc::ApplyCommand>(&request)
                .await?;
            command.push_str(&part.text);
            if part.next.is_none() {
                return Ok(command);
            }
            request.after = part.next;
        }
    }

    pub async fn repository_combined_diff(
        &mut self,
        request: &cate_protocol::repository_rpc::CombinedDiffRequest,
    ) -> Result<cate_protocol::repository_rpc::CombinedFileDiff, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::repository_rpc::CombinedDiff>(request)
            .await
    }

    pub async fn repository_prepare_index_edit(
        &mut self,
        request: &cate_protocol::repository_rpc::IndexEditRequest,
    ) -> Result<cate_protocol::repository_rpc::IndexEditPlan, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::repository_rpc::PrepareIndexEdit>(request)
            .await
    }

    pub async fn repository_apply_index_edit(
        &mut self,
        plan: &cate_protocol::repository_rpc::IndexEditPlan,
    ) -> Result<(), DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::repository_rpc::ApplyIndexEdit>(plan)
            .await
    }

    pub async fn repository_prepare_commit(
        &mut self,
        request: &cate_protocol::repository_rpc::CommitPreparationRequest,
    ) -> Result<cate_protocol::repository_rpc::CommitPreparation, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::repository_rpc::PrepareCommit>(request)
            .await
    }

    pub async fn repository_create_commit(
        &mut self,
        request: &cate_protocol::repository_rpc::CreateCommitRequest,
    ) -> Result<cate_protocol::repository_rpc::CommitReceipt, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::repository_rpc::CreateCommit>(request)
            .await
    }

    pub async fn repository_prepare_discard(
        &mut self,
        request: &cate_protocol::repository_rpc::DiscardRequest,
    ) -> Result<cate_protocol::repository_rpc::DiscardPlan, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::repository_rpc::PrepareDiscard>(request)
            .await
    }

    pub async fn repository_apply_discard(
        &mut self,
        plan: &cate_protocol::repository_rpc::DiscardPlan,
    ) -> Result<(), DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::repository_rpc::ApplyDiscard>(plan)
            .await
    }

    pub async fn repository_diff(
        &mut self,
        request: &cate_protocol::repository_rpc::DiffRequest,
    ) -> Result<cate_protocol::repository_rpc::FileDiff, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::repository_rpc::Diff>(request)
            .await
    }

    pub async fn repository_history(
        &mut self,
        request: &cate_protocol::repository_rpc::HistoryRequest,
    ) -> Result<cate_protocol::repository_rpc::HistoryPage, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::repository_rpc::History>(request)
            .await
    }

    pub async fn repository_worktree_history(
        &mut self,
        request: &cate_protocol::repository_rpc::WorktreeHistoryRequest,
    ) -> Result<cate_protocol::repository_rpc::HistoryPage, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::repository_rpc::WorktreeHistory>(request)
            .await
    }

    pub async fn repository_branches(
        &mut self,
    ) -> Result<cate_protocol::repository_rpc::BranchInventory, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::repository_rpc::Branches>(&())
            .await
    }

    pub async fn repository_worktree_branches(
        &mut self,
        checkout: &cate_protocol::repository_rpc::WorktreeRepositorySelection,
    ) -> Result<cate_protocol::repository_rpc::BranchInventory, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::repository_rpc::WorktreeBranches>(checkout)
            .await
    }

    pub async fn repository_branch_comparison(
        &mut self,
        request: &cate_protocol::repository_rpc::BranchComparisonRequest,
    ) -> Result<cate_protocol::repository_rpc::BranchComparisonSelection, DocumentTransportError>
    {
        self.session
            .runtime_request::<cate_protocol::repository_rpc::BranchComparison>(request)
            .await
    }

    pub async fn repository_worktree_branch_comparison(
        &mut self,
        request: &cate_protocol::repository_rpc::WorktreeBranchComparisonRequest,
    ) -> Result<cate_protocol::repository_rpc::BranchComparisonSelection, DocumentTransportError>
    {
        self.session
            .runtime_request::<cate_protocol::repository_rpc::WorktreeBranchComparison>(request)
            .await
    }
    pub async fn repository_changed_files(
        &mut self,
        comparison: &cate_protocol::repository_rpc::Comparison,
    ) -> Result<cate_protocol::repository_rpc::ChangedFileList, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::repository_rpc::ChangedFiles>(comparison)
            .await
    }
    pub async fn watch_repository(
        &mut self,
        request: &cate_protocol::repository_rpc::RepositoryWatch,
    ) -> Result<cate_protocol::repository_rpc::RepositoryWatchResult, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::repository_rpc::Watch>(request)
            .await
    }

    pub async fn step_repository_review(
        &mut self,
        review: &mut cate_client::RepositoryReview,
    ) -> Result<bool, DocumentTransportError> {
        self.session.step_repository_review(review).await
    }

    pub async fn step_worktree_review(
        &mut self,
        review: &mut cate_client::RepositoryReview,
        checkout: &cate_protocol::repository_rpc::WorktreeRepositorySelection,
    ) -> Result<bool, DocumentTransportError> {
        self.session
            .step_repository_review_in(review, Some(checkout), false)
            .await
    }

    pub async fn step_filtered_repository_review(
        &mut self,
        review: &mut cate_client::RepositoryReview,
        checkout: Option<&cate_protocol::repository_rpc::WorktreeRepositorySelection>,
    ) -> Result<bool, DocumentTransportError> {
        self.session
            .step_repository_review_in(review, checkout, true)
            .await
    }

    pub async fn watch_worktree_repository(
        &mut self,
        request: &cate_protocol::repository_rpc::WorktreeWatchRequest,
    ) -> Result<cate_protocol::repository_rpc::WorktreeWatchResult, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::repository_rpc::WorktreeWatch>(request)
            .await
    }

    pub async fn poll_workspace_notifications(
        &mut self,
        request: &cate_protocol::notification_rpc::PollRequest,
    ) -> Result<cate_protocol::notification_rpc::NotificationSnapshot, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::notification_rpc::Poll>(request)
            .await
    }

    pub async fn skill_catalog(
        &mut self,
        request: &cate_protocol::skill_rpc::SkillCatalogRequest,
    ) -> Result<cate_protocol::skill_rpc::SkillCatalogPage, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::skill_rpc::Catalog>(request)
            .await
    }

    pub fn request_skill_catalog(&mut self, command: crate::SkillCatalogCommand) -> bool {
        matches!(self.state(), ReconnectState::Live { .. })
            && self.session.request_skill_catalog(command)
    }

    pub fn take_skill_catalog_reply(
        &mut self,
    ) -> Option<Result<crate::SkillCatalogResponse, cate_protocol::RpcError>> {
        self.session.take_skill_catalog_reply()
    }

    pub fn cancel_skill_catalog(&mut self) {
        self.session.cancel_skill_catalog();
    }

    pub fn request_skill_catalog_mutation(
        &mut self,
        mutation: crate::SkillCatalogMutation,
    ) -> bool {
        matches!(self.state(), ReconnectState::Live { .. })
            && self.session.request_skill_catalog_mutation(mutation)
    }

    pub fn take_skill_catalog_mutation_reply(
        &mut self,
    ) -> Option<Result<crate::SkillCatalogMutationResponse, cate_protocol::RpcError>> {
        self.session.take_skill_catalog_mutation_reply()
    }

    pub async fn refresh_skill_catalog(
        &mut self,
    ) -> Result<cate_protocol::skill_rpc::CatalogRefresh, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::skill_rpc::RefreshCatalog>(&())
            .await
    }

    pub async fn preview_skill(
        &mut self,
        request: &cate_protocol::skill_rpc::SkillPreviewRequest,
    ) -> Result<cate_protocol::skill_rpc::SkillPreview, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::skill_rpc::Preview>(request)
            .await
    }

    pub async fn install_catalog_skill(
        &mut self,
        target: &cate_protocol::skill_rpc::CatalogSkillTarget,
    ) -> Result<cate_protocol::skill_rpc::CatalogSkillInstallation, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::skill_rpc::InstallCatalog>(target)
            .await
    }

    pub async fn update_catalog_skill(
        &mut self,
        target: &cate_protocol::skill_rpc::CatalogSkillTarget,
    ) -> Result<cate_protocol::skill_rpc::CatalogSkillInstallation, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::skill_rpc::UpdateCatalog>(target)
            .await
    }

    pub async fn remove_catalog_skill(
        &mut self,
        target: &cate_protocol::skill_rpc::InstalledCatalogSkill,
    ) -> Result<cate_protocol::skill_rpc::BundledSkillRemoval, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::skill_rpc::RemoveCatalog>(target)
            .await
    }

    pub async fn skill_sources(
        &mut self,
    ) -> Result<cate_protocol::skill_rpc::SkillSources, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::skill_rpc::Sources>(&())
            .await
    }

    pub fn request_skill_sources(&mut self, command: crate::SkillSourceCommand) -> bool {
        matches!(self.state(), ReconnectState::Live { .. })
            && self.session.request_skill_sources(command)
    }

    pub fn request_direct_access(&mut self, command: crate::DirectAccessCommand) -> bool {
        matches!(self.state(), ReconnectState::Live { .. })
            && self.session.request_direct_access(command)
    }

    pub fn take_direct_access_reply(
        &mut self,
    ) -> Option<Result<crate::DirectAccessResponse, cate_protocol::RpcError>> {
        self.session.take_direct_access_reply()
    }

    /// Retire the connection-local request and any unread invitation. A
    /// request already committed by the runtime retains its authoritative effect.
    pub fn cancel_direct_access(&mut self) {
        self.session.cancel_direct_access();
    }

    pub fn take_skill_source_reply(
        &mut self,
    ) -> Option<Result<crate::SkillSourceResponse, cate_protocol::RpcError>> {
        self.session.take_skill_source_reply()
    }

    pub async fn add_skill_source(
        &mut self,
        request: &cate_protocol::skill_rpc::SkillSourceSpec,
    ) -> Result<cate_protocol::skill_rpc::SkillSource, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::skill_rpc::AddSource>(request)
            .await
    }

    pub async fn remove_skill_source(
        &mut self,
        request: &cate_protocol::skill_rpc::RemoveSkillSource,
    ) -> Result<bool, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::skill_rpc::RemoveSource>(request)
            .await
    }

    pub async fn refresh_skill_source(
        &mut self,
        request: &cate_protocol::skill_rpc::RefreshSkillSource,
    ) -> Result<u32, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::skill_rpc::RefreshSource>(request)
            .await
    }

    pub async fn bundled_skills(
        &mut self,
        request: &cate_protocol::skill_rpc::BundledSkillRequest,
    ) -> Result<cate_protocol::skill_rpc::BundledSkillPage, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::skill_rpc::Bundled>(request)
            .await
    }

    pub async fn read_bundled_skill(
        &mut self,
        request: &cate_protocol::skill_rpc::BundledSkillFileRequest,
    ) -> Result<cate_protocol::skill_rpc::BundledSkillChunk, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::skill_rpc::ReadBundled>(request)
            .await
    }

    pub async fn install_bundled_skill(
        &mut self,
        request: &cate_protocol::skill_rpc::BundledSkillTarget,
    ) -> Result<cate_protocol::skill_rpc::BundledSkillInstallation, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::skill_rpc::InstallBundled>(request)
            .await
    }

    pub async fn adopt_legacy_bundled_skill(
        &mut self,
        request: &cate_protocol::skill_rpc::BundledSkillTarget,
    ) -> Result<cate_protocol::skill_rpc::AdoptedBundledSkill, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::skill_rpc::AdoptLegacyBundled>(request)
            .await
    }

    pub async fn update_bundled_skill(
        &mut self,
        request: &cate_protocol::skill_rpc::BundledSkillTarget,
    ) -> Result<cate_protocol::skill_rpc::BundledSkillInstallation, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::skill_rpc::UpdateBundled>(request)
            .await
    }

    pub async fn remove_bundled_skill(
        &mut self,
        request: &cate_protocol::skill_rpc::BundledSkillTarget,
    ) -> Result<cate_protocol::skill_rpc::BundledSkillRemoval, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::skill_rpc::RemoveBundled>(request)
            .await
    }

    pub async fn sync_worktree_skill(
        &mut self,
        request: &cate_protocol::skill_rpc::WorktreeSkillRequest,
    ) -> Result<cate_protocol::skill_rpc::WorktreeSkillSync, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::skill_rpc::SyncWorktree>(request)
            .await
    }

    pub async fn poll_agent_conversation(
        &mut self,
        feed: &mut cate_client::AgentConversationFeed,
    ) -> Result<bool, DocumentTransportError> {
        let update = self
            .session
            .runtime_request::<cate_protocol::agent_rpc::PollConversation>(&feed.request())
            .await?;
        feed.apply(update)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error).into())
    }

    pub async fn load_older_agent_conversation(
        &mut self,
        feed: &mut cate_client::AgentConversationFeed,
    ) -> Result<bool, DocumentTransportError> {
        let Some(request) = feed.older_request() else {
            return Ok(false);
        };
        let page = self.agent_conversation(&request).await?;
        feed.apply_older(&request, page)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error).into())
    }

    pub async fn change_agent_prompt(
        &mut self,
        request: &cate_protocol::agent_rpc::PromptChange,
    ) -> Result<cate_protocol::agent_rpc::PromptQueue, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::agent_rpc::ChangePrompt>(request)
            .await
    }

    pub async fn poll_agent_prompts(
        &mut self,
        after: &cate_protocol::agent_rpc::PromptCursor,
    ) -> Result<cate_protocol::agent_rpc::PromptQueue, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::agent_rpc::PollPrompts>(after)
            .await
    }

    pub async fn agent_providers(
        &mut self,
    ) -> Result<Vec<cate_model::AgentProvider>, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::terminal_rpc::AgentProviders>(&())
            .await
    }

    pub async fn launch_configured_agent(
        &mut self,
        request: &cate_protocol::terminal_rpc::AgentLaunchRequest,
    ) -> Result<cate_protocol::terminal_rpc::LaunchReply, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::terminal_rpc::LaunchAgent>(request)
            .await
    }

    pub async fn poll_agent_activity(
        &mut self,
        after: &cate_protocol::agent_rpc::ActivityCursor,
    ) -> Result<cate_protocol::agent_rpc::ActivitySnapshot, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::agent_rpc::PollActivity>(after)
            .await
    }

    pub async fn set_agent_hook_mode(
        &mut self,
        change: &cate_protocol::agent_rpc::HookModeChange,
    ) -> Result<cate_protocol::agent_rpc::HookPolicySnapshot, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::agent_rpc::SetHookMode>(change)
            .await
    }

    /// The absolute workspace path as text on the admitted runtime.
    pub async fn runtime_workspace_location(
        &mut self,
    ) -> Result<Option<String>, DocumentTransportError> {
        self.session
            .runtime_request::<cate_protocol::runtime_rpc::WorkspaceLocation>(&())
            .await
    }

    pub(crate) async fn runtime_stop_readiness(
        &mut self,
    ) -> io::Result<cate_protocol::runtime_rpc::StopStatus> {
        let epoch = self.stoppable_epoch()?.clone();
        if let Some((route, id)) = self.on_machine() {
            return self.machine_stop_status(&route, &id, epoch).await;
        }
        let status = self
            .session
            .runtime_request::<cate_protocol::runtime_rpc::StopReadiness>(&())
            .await
            .map_err(io::Error::other)?;
        if status.epoch != epoch {
            return Err(stale_stop());
        }
        Ok(status)
    }

    pub(crate) async fn commit_runtime_stop(
        &mut self,
        status: &cate_protocol::runtime_rpc::StopStatus,
        displayed: &crate::DesktopWindowRequest,
    ) -> io::Result<cate_protocol::runtime_rpc::UpdateOutcome> {
        use cate_protocol::runtime_rpc as rpc;
        if self.stoppable_epoch()? != &status.epoch || !displayed.is_active() {
            return Err(stale_stop());
        }
        self.session.persist().await.map_err(io::Error::other)?;
        if self.stoppable_epoch()? != &status.epoch || !displayed.is_active() {
            return Err(stale_stop());
        }
        let outcome = self.request_stop(status).await?;
        if outcome == rpc::UpdateOutcome::Committed {
            self.observe_runtime_stop(WorkspaceStopped {
                epoch: status.epoch.clone(),
            });
        }
        Ok(outcome)
    }

    async fn request_stop(
        &mut self,
        status: &cate_protocol::runtime_rpc::StopStatus,
    ) -> io::Result<cate_protocol::runtime_rpc::UpdateOutcome> {
        // A workspace of the machine is closed, its daemon stays.
        if let Some((route, id)) = self.on_machine() {
            let now = self
                .machine_stop_status(&route, &id, status.epoch.clone())
                .await?;
            if now.clients != status.clients {
                return Err(stale_stop());
            }
            if now.busy && !status.busy {
                return Ok(cate_protocol::runtime_rpc::UpdateOutcome::Busy);
            }
            route
                .call::<workspaces_rpc::Close>(
                    self.declaration.clone(),
                    &workspaces_rpc::CloseWorkspace { id },
                )
                .await?;
            return Ok(cate_protocol::runtime_rpc::UpdateOutcome::Committed);
        }
        self.session
            .runtime_request::<cate_protocol::runtime_rpc::CommitConfirmedStop>(status)
            .await
            .map_err(io::Error::other)
    }

    /// Stops the connected runtime for everyone, with its running work. The
    /// person was asked before.
    pub(crate) async fn stop_runtime(&mut self) -> io::Result<()> {
        let status = self.runtime_stop_readiness().await?;
        match self.request_stop(&status).await? {
            cate_protocol::runtime_rpc::UpdateOutcome::Committed => {
                self.stop();
                Ok(())
            }
            _ => Err(io::Error::other("the runtime did not stop")),
        }
    }

    fn stoppable_epoch(&self) -> io::Result<&EpochId> {
        if !matches!(self.state(), ReconnectState::Live { .. }) {
            return Err(stale_stop());
        }
        self.session
            .core()
            .projection()
            .map(|projection| &projection.confirmed().epoch)
            .ok_or_else(stale_stop)
    }

    pub(crate) fn reconnect_on(&mut self, stream: LocalClientStream) -> io::Result<()> {
        let declaration = self.declaration.clone();
        self.reconnect_with(Box::pin(async move {
            let connection = NegotiatedConnection::connect_client(
                stream,
                VersionInfo::default(),
                declaration,
                Instant::now() + std::time::Duration::from_secs(5),
            )
            .await?;
            Ok(Control::new(connection, None))
        }))
    }

    pub(crate) fn reconnect_with(&mut self, dial: Dial) -> io::Result<()> {
        let ReconnectAction::Dial(attempt) = self
            .policy
            .tick(self.origin.elapsed())
            .map_err(io::Error::other)?
        else {
            return Err(io::Error::other(
                "runtime replacement dial was not scheduled",
            ));
        };
        self.dialing = Some((attempt, dial));
        Ok(())
    }

    pub(crate) async fn wait_for_replacement(
        &mut self,
        epoch: &EpochId,
        target: &VersionInfo,
        deadline: Instant,
    ) -> io::Result<()> {
        timeout_at(deadline, async {
            while !matches!(self.state(), ReconnectState::Live { .. }) {
                let session = self.session();
                if session.core().state() == DocumentConnectionState::Live
                    && session
                        .trust()
                        .is_some_and(|trust| trust.state() == TrustState::AwaitingDecision)
                {
                    break;
                }
                self.step().await.map_err(io::Error::other)?;
                if matches!(self.state(), ReconnectState::Blocked { .. }) {
                    return Err(io::Error::other("replacement runtime did not synchronize"));
                }
            }
            let session = self.session();
            if !session
                .peer_version()
                .zip(session.core().projection())
                .is_some_and(|(actual, projection)| {
                    runtime_update_confirmed(epoch, &projection.confirmed().epoch, target, actual)
                })
            {
                return Err(io::Error::other(
                    "replacement runtime did not match the requested build and fresh epoch",
                ));
            }
            Ok(())
        })
        .await
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::TimedOut,
                "replacement runtime synchronization deadline",
            )
        })?
    }
    /// Caller notification of deliberate stop/closed workspace. No RPC workspace
    /// stop is sent. Wake/network hints cannot undo this state.
    pub fn stop(&mut self) {
        self.policy.stop();
        self.next_dial = None;
        self.stopped_runtime = None;
        self.dialing = None;
        self.incompatible_attempt = None;
        self.session.disconnect();
    }

    /// The epoch confirmed by the runtime or by its durable stop record.
    pub fn stopped_runtime(&self) -> Option<&WorkspaceStopped> {
        self.stopped_runtime.as_ref()
    }

    fn observe_runtime_stop(&mut self, stopped: WorkspaceStopped) {
        self.stop();
        self.failure = None;
        self.stopped_runtime = Some(stopped);
    }

    /// After sleep or a network change: a connection that is down is dialed at
    /// once, and one that looks alive is asked. Without an answer it counts as
    /// broken and is dialed again.
    pub fn wake(&mut self) -> Result<bool, ReconnectError> {
        if let ReconnectState::Live { attempt } = self.state() {
            return match self.session.check_alive() {
                Ok(()) => Ok(true),
                Err(error) => self.failed(attempt, error).map(|_| true),
            };
        }
        self.policy.wake(self.origin.elapsed())
    }
    pub async fn persist(&mut self) -> Result<(), DocumentTransportError> {
        self.session.persist().await
    }

    fn failed(
        &mut self,
        attempt: ConnectionAttempt,
        error: DocumentTransportError,
    ) -> Result<LocalReconnectProgress, ReconnectError> {
        if let DocumentTransportError::WorkspaceStopped(stopped) = error {
            self.observe_runtime_stop(stopped);
            return Ok(LocalReconnectProgress::RuntimeStopped);
        }
        if self.connected == Some(attempt) {
            self.last_connected = Some(SystemTime::now());
        }
        let mut reason = classify(&error);
        self.incompatible_attempt = (reason == ConnectionFailure::Incompatible).then_some(attempt);
        self.failure = Some(error);
        let mut sample = [0; 2];
        if reason.retryable()
            && let Err(error) = fill_random(&mut sample)
        {
            self.failure = Some(DocumentTransportError::Io(error));
            reason = ConnectionFailure::Configuration;
        }
        self.policy.failed(
            attempt,
            self.origin.elapsed(),
            reason,
            u16::from_le_bytes(sample),
        )?;
        self.dialing = None;
        self.session.disconnect();
        Ok(LocalReconnectProgress::ConnectionFailed)
    }
    /// Cancellation preserves the actual dial and document I/O. Explicit
    /// stop/retry disposes a dial immediately; no network task is detached.
    pub async fn step(&mut self) -> Result<LocalReconnectProgress, ReconnectError> {
        loop {
            match self.policy.tick(self.origin.elapsed())? {
                ReconnectAction::Dial(attempt) => {
                    if let Some(dial) = self.next_dial.take() {
                        self.dialing = Some((attempt, dial));
                        return Ok(LocalReconnectProgress::AttemptStarted);
                    }
                    let endpoint = self.endpoint.clone();
                    let local_paths = self.local_paths.clone();
                    let declaration = self.declaration.clone();
                    self.dialing = Some((
                        attempt,
                        Box::pin(
                            async move { endpoint.dial(declaration, local_paths.as_ref()).await },
                        ),
                    ));
                    return Ok(LocalReconnectProgress::AttemptStarted);
                }
                ReconnectAction::Stable => return Ok(LocalReconnectProgress::Stable),
                ReconnectAction::None => {}
            }
            if let Some((attempt, task)) = &mut self.dialing {
                let attempt = *attempt;
                let result = task.await;
                self.dialing = None;
                match result.and_then(|control| {
                    self.session
                        .attach_control(&self.endpoint, self.declaration.clone(), control)
                }) {
                    Ok(()) => {
                        self.policy.synchronizing(attempt);
                        return Ok(LocalReconnectProgress::TransportConnected);
                    }
                    Err(error) => return self.failed(attempt, error),
                }
            }
            let origin = self.origin;
            let next = self.policy.next_wake();
            let timer = async move {
                if let Some(at) = next {
                    sleep_until(origin + at).await;
                } else {
                    pending::<()>().await;
                }
            };
            if let Some(attempt) = self.policy.current_attempt() {
                tokio::select! {
                    biased;
                    () = timer => {},
                    result = self.session.step() => {
                        match result {
                            Err(error) => return self.failed(attempt, error),
                            Ok(DocumentTransportProgress::Deadline) => return self.failed(attempt, DocumentTransportError::Io(io::Error::new(io::ErrorKind::TimedOut, "document RPC liveness deadline"))),
                            Ok(progress) => {
                                match self.session.core().state() {
                                    DocumentConnectionState::Live if self.session.synchronized() => {
                                        if self.policy.ready(attempt, self.origin.elapsed())? {
                                            self.failure = None;
                                            self.connected = Some(attempt);
                                        }
                                    }
                                    DocumentConnectionState::Blocked => {
                                        let issue = self.session.core().issue().cloned().expect("blocked controller issue");
                                        return self.failed(attempt, DocumentTransportError::Controller(issue));
                                    }
                                    _ => { self.policy.synchronizing(attempt); }
                                }
                                return Ok(LocalReconnectProgress::Document(progress));
                            }
                        }
                    }
                }
            } else {
                timer.await;
            }
        }
    }
}
fn stale_stop() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "runtime stop request expired")
}

fn classify(error: &DocumentTransportError) -> ConnectionFailure {
    use ConnectionFailure as F;
    match error {
        DocumentTransportError::Incompatible(_) => F::Incompatible,
        DocumentTransportError::Recovery(_) => F::Storage,
        DocumentTransportError::Installation(_)
        | DocumentTransportError::WorkspaceOverlap(_)
        | DocumentTransportError::WorkspaceStopped(_)
        | DocumentTransportError::MachineWorkspaceOverlap(_) => F::Configuration,
        DocumentTransportError::EngineMetadata(_) => F::Configuration,
        DocumentTransportError::Terminal(issue) => match issue {
            cate_client::TerminalConnectionIssue::IdExhausted => F::Configuration,
            cate_client::TerminalConnectionIssue::DeadlineExceeded => F::Timeout,
            _ => F::Protocol,
        },
        DocumentTransportError::Screen(issue) => match issue {
            cate_client::ScreenConnectionIssue::IdExhausted => F::Configuration,
            cate_client::ScreenConnectionIssue::DeadlineExceeded => F::Timeout,
            _ => F::Protocol,
        },
        DocumentTransportError::Trust(issue) => match issue {
            cate_client::TrustConnectionIssue::DeadlineExceeded => F::Timeout,
            cate_client::TrustConnectionIssue::IdExhausted => F::Configuration,
            _ => F::Protocol,
        },
        DocumentTransportError::Directory(issue) => match issue {
            cate_client::DirectoryConnectionIssue::DeadlineExceeded => F::Timeout,
            cate_client::DirectoryConnectionIssue::IdExhausted => F::Configuration,
            cate_client::DirectoryConnectionIssue::Remote(error)
                if error.code == RpcErrorCode::Gone =>
            {
                F::Unavailable
            }
            _ => F::Protocol,
        },
        DocumentTransportError::TerminalSearch(issue) => match issue {
            cate_client::TerminalSearchIssue::IdExhausted => F::Configuration,
            _ => F::Protocol,
        },
        DocumentTransportError::WorkspaceSearch(issue) => match issue {
            cate_client::WorkspaceSearchIssue::DeadlineExceeded => F::Timeout,
            cate_client::WorkspaceSearchIssue::IdExhausted => F::Configuration,
            cate_client::WorkspaceSearchIssue::Remote(error)
                if error.code == RpcErrorCode::Gone =>
            {
                F::Unavailable
            }
            _ => F::Protocol,
        },
        DocumentTransportError::TerminalText(issue) => match issue {
            cate_client::TerminalTextIssue::DeadlineExceeded => F::Timeout,
            cate_client::TerminalTextIssue::IdExhausted => F::Configuration,
            _ => F::Protocol,
        },
        DocumentTransportError::Files(issue) => match issue {
            cate_client::FileConnectionIssue::DeadlineExceeded => F::Timeout,
            cate_client::FileConnectionIssue::IdExhausted => F::Configuration,
            cate_client::FileConnectionIssue::Remote(error) if error.code == RpcErrorCode::Gone => {
                F::Unavailable
            }
            _ => F::Protocol,
        },
        DocumentTransportError::Presence(issue) => match issue {
            PresenceConnectionIssue::Remote(error) => match error.code {
                RpcErrorCode::Unauthorized => F::Denied,
                RpcErrorCode::Incompatible => F::Incompatible,
                RpcErrorCode::DeadlineExceeded => F::Timeout,
                RpcErrorCode::ResourceExhausted => F::ResourceLimit,
                RpcErrorCode::Gone | RpcErrorCode::Conflict | RpcErrorCode::Cancelled => {
                    F::Unavailable
                }
                _ => F::Protocol,
            },
            PresenceConnectionIssue::IdExhausted => F::Configuration,
            _ => F::Protocol,
        },
        DocumentTransportError::Controller(issue) => match issue {
            DocumentConnectionIssue::Domain(DocumentCommandError::Stopped) => F::Unavailable,
            DocumentConnectionIssue::Remote(error) => match error.code {
                RpcErrorCode::Unauthorized => F::Denied,
                RpcErrorCode::Incompatible => F::Incompatible,
                RpcErrorCode::DeadlineExceeded => F::Timeout,
                RpcErrorCode::ResourceExhausted => F::ResourceLimit,
                RpcErrorCode::Internal => F::Storage,
                _ => F::Protocol,
            },
            DocumentConnectionIssue::Domain(DocumentCommandError::PersistenceBlocked)
            | DocumentConnectionIssue::Projection(
                ProjectionError::PersistenceBlocked
                | ProjectionError::DurableHistoryMissing { .. }
                | ProjectionError::IdentityRetired { .. },
            ) => F::Storage,
            DocumentConnectionIssue::RequestTooLarge
            | DocumentConnectionIssue::Domain(DocumentCommandError::LimitExceeded)
            | DocumentConnectionIssue::Feed(DocumentFeedFailure::TooLarge)
            | DocumentConnectionIssue::Projection(ProjectionError::LimitExceeded) => {
                F::ResourceLimit
            }
            DocumentConnectionIssue::IdExhausted => F::Configuration,
            _ => F::Protocol,
        },
        DocumentTransportError::Io(error) => match error.kind() {
            io::ErrorKind::TimedOut => F::Timeout,
            io::ErrorKind::PermissionDenied => F::Denied,
            io::ErrorKind::InvalidData => F::Protocol,
            io::ErrorKind::InvalidInput
            | io::ErrorKind::Unsupported
            | io::ErrorKind::AlreadyExists => F::Configuration,
            _ => F::Unavailable,
        },
    }
}

#[cfg(test)]
mod problem_tests {
    use super::*;

    fn runtime(compatibility: u32) -> VersionInfo {
        VersionInfo {
            compatibility,
            ..VersionInfo::default()
        }
    }

    #[test]
    fn blocked_incompatibility_names_both_wire_versions() {
        let newer = runtime(cate_protocol::COMPATIBILITY_VERSION + 1);
        let failure = DocumentTransportError::Incompatible(newer.clone());
        let problem = ConnectionProblem::from_state(
            ReconnectState::Blocked {
                reason: ConnectionFailure::Incompatible,
            },
            Some(&failure),
        );
        assert_eq!(
            problem,
            Some(ConnectionProblem::Incompatible {
                desktop: VersionInfo::default(),
                runtime: newer,
            })
        );
    }

    #[test]
    fn recovery_conflicts_keep_their_watermarks_and_uncertain_edits() {
        let blocked = ReconnectState::Blocked {
            reason: ConnectionFailure::Storage,
        };
        let missing = DocumentTransportError::Controller(DocumentConnectionIssue::Projection(
            ProjectionError::DurableHistoryMissing {
                retained_through: 9,
                offered_through: 4,
                quarantined: true,
            },
        ));
        assert_eq!(
            ConnectionProblem::from_state(blocked, Some(&missing)),
            Some(ConnectionProblem::HistoryMissing {
                retained_through: 9,
                offered_through: 4,
                quarantined: true,
            })
        );
        let retired = DocumentTransportError::Controller(DocumentConnectionIssue::Projection(
            ProjectionError::IdentityRetired { uncertain: 3 },
        ));
        assert_eq!(
            ConnectionProblem::from_state(blocked, Some(&retired)),
            Some(ConnectionProblem::IdentityRetired { uncertain: 3 })
        );
        let blocked_write = DocumentTransportError::Controller(
            DocumentConnectionIssue::Projection(ProjectionError::PersistenceBlocked),
        );
        assert!(matches!(
            ConnectionProblem::from_state(blocked, Some(&blocked_write)),
            Some(ConnectionProblem::Failed {
                reason: ConnectionFailure::Storage,
                ..
            })
        ));
    }

    #[test]
    fn only_a_blocked_connection_is_a_problem() {
        let refused = DocumentTransportError::Io(io::Error::from(io::ErrorKind::ConnectionRefused));
        assert!(matches!(
            ConnectionProblem::from_state(
                ReconnectState::Blocked {
                    reason: ConnectionFailure::Denied
                },
                None
            ),
            Some(ConnectionProblem::Failed {
                reason: ConnectionFailure::Denied,
                ..
            })
        ));
        let mut policy = ReconnectController::new();
        policy.start(std::time::Duration::ZERO).unwrap();
        assert_eq!(ConnectionProblem::from_state(policy.state(), None), None);
        let ReconnectAction::Dial(attempt) = policy.tick(std::time::Duration::ZERO).unwrap() else {
            panic!("fresh attempt");
        };
        for state in [
            policy.state(),
            ReconnectState::Connecting { attempt },
            ReconnectState::Synchronizing { attempt },
            ReconnectState::Live { attempt },
            ReconnectState::Stopped,
        ] {
            assert_eq!(ConnectionProblem::from_state(state, Some(&refused)), None);
        }
    }

    #[test]
    fn open_errors_map_only_connection_failures() {
        let io = |kind| DocumentTransportError::Io(io::Error::from(kind));
        assert!(matches!(
            ConnectionProblem::from_open_error(&io(io::ErrorKind::ConnectionRefused)),
            Some(ConnectionProblem::Unreachable { .. })
        ));
        assert!(matches!(
            ConnectionProblem::from_open_error(&io(io::ErrorKind::TimedOut)),
            Some(ConnectionProblem::Failed {
                reason: ConnectionFailure::Timeout,
                ..
            })
        ));
        assert!(matches!(
            ConnectionProblem::from_open_error(&DocumentTransportError::Incompatible(runtime(1))),
            Some(ConnectionProblem::Incompatible { runtime, .. }) if runtime.compatibility == 1
        ));
        let overlap = cate_foundation::WorkspaceOverlap {
            requested: "/p/app".into(),
            active: "/p".into(),
        };
        assert_eq!(
            ConnectionProblem::from_open_error(&DocumentTransportError::WorkspaceOverlap(overlap)),
            Some(ConnectionProblem::Overlap {
                requested: "/p/app".into(),
                active: "/p".into(),
            })
        );
        assert!(matches!(
            ConnectionProblem::from_open_error(&DocumentTransportError::Io(FolderMissing.into())),
            Some(ConnectionProblem::FolderMissing { .. })
        ));
        assert!(matches!(
            ConnectionProblem::from_open_error(&io(io::ErrorKind::NotFound)),
            Some(ConnectionProblem::Unreachable { .. })
        ));
        assert_eq!(
            ConnectionProblem::from_open_error(&io(io::ErrorKind::InvalidInput)),
            None
        );
    }
}

#[cfg(all(test, unix))]
mod replacement_tests {
    use super::*;
    use cate_model::ClientId;
    use cate_protocol::{MethodSpec, Reply, RpcError, workspace_rpc};
    use cate_test_support::TestRun;
    use cate_transport::{Admission, LocalListener, RpcRequest, RpcService, RpcSession};
    use std::{path::Path, time::Duration};

    fn client(socket: PathBuf) -> LocalReconnectSession {
        LocalReconnectSession::new(
            LocalDocumentSession::new(ClientId::new("runtime-replacement").unwrap()),
            socket,
            ClientDeclaration {
                public_key: vec![93],
                name: "replacement fixture".into(),
                features: vec![],
            },
        )
    }

    #[tokio::test]
    async fn an_offline_replacement_never_completes_the_update() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let mut client = client(fixture.root().join("offline.sock"));
        let failure = client
            .wait_for_replacement(
                &EpochId::new("previous-epoch").unwrap(),
                &VersionInfo::default(),
                Instant::now() + Duration::from_secs(1),
            )
            .await
            .unwrap_err();
        assert_eq!(failure.kind(), io::ErrorKind::TimedOut);
        assert!(
            client.failure().is_some(),
            "the real socket dial must have failed"
        );
        assert!(matches!(client.state(), ReconnectState::Waiting { .. }));
    }

    struct RejectWorkspace;

    impl RpcService for RejectWorkspace {
        fn methods(&self) -> &'static [MethodSpec] {
            workspace_rpc::METHODS
        }

        async fn call(&self, _: RpcRequest) -> Reply {
            Reply::Error(RpcError {
                code: RpcErrorCode::Unauthorized,
                message: "replacement refuses this device".into(),
            })
        }
    }

    #[tokio::test]
    async fn a_refused_replacement_never_completes_the_update() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let socket = fixture.root().join("refused.sock");
        let listener = LocalListener::bind(&socket).unwrap();
        let server = tokio::spawn(async move {
            let client = listener.accept().await.unwrap();
            let connection = NegotiatedConnection::accept(
                client,
                VersionInfo::default(),
                Instant::now() + Duration::from_secs(3),
            )
            .await
            .unwrap();
            RpcSession::new(
                connection,
                Admission::WorkspaceClient,
                Arc::new(RejectWorkspace),
            )
            .unwrap()
            .serve()
            .await
        });
        let mut client = client(socket);
        let failure = client
            .wait_for_replacement(
                &EpochId::new("previous-epoch").unwrap(),
                &VersionInfo::default(),
                Instant::now() + Duration::from_secs(3),
            )
            .await
            .unwrap_err();
        assert_eq!(
            failure.to_string(),
            "replacement runtime did not synchronize"
        );
        assert_eq!(
            client.state(),
            ReconnectState::Blocked {
                reason: ConnectionFailure::Denied
            }
        );
        assert!(
            client
                .failure()
                .unwrap()
                .to_string()
                .contains("replacement refuses this device")
        );
        drop(client);
        let _ = tokio::time::timeout(Duration::from_secs(3), server)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn closing_the_workspace_never_completes_the_update() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let mut client = client(fixture.root().join("closed.sock"));
        assert_eq!(
            client.step().await.unwrap(),
            LocalReconnectProgress::AttemptStarted
        );
        client.stop();
        let failure = client
            .wait_for_replacement(
                &EpochId::new("previous-epoch").unwrap(),
                &VersionInfo::default(),
                Instant::now() + Duration::from_millis(100),
            )
            .await
            .unwrap_err();
        assert_eq!(failure.kind(), io::ErrorKind::TimedOut);
        assert_eq!(client.state(), ReconnectState::Stopped);
        assert!(client.session().core().projection().is_none());
    }
}
