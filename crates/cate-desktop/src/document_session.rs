use crate::{
    BrowserDownloadFile, BrowserDownloadSaveError, DocumentRecoveryError,
    browser::download_save::save_download_stream,
    control_requests::{ControlRequests, RequestOwner},
    document_recovery::DocumentRecovery,
    workspace_connection::{
        Control, ResourceEndpoint, WorkspaceEndpoint, WorkspaceTunnel, WorkspaceTunnelOpening,
        dial_document,
    },
};
mod agent_launch_requests;
mod agent_notification_requests;
mod browser_upload;
mod direct_access_requests;
mod file_import;
mod file_snapshot;
mod files_lanes;
mod github_requests;
mod historical_usage_requests;
mod path_watch;
mod power_requests;
mod repository_requests;
mod skill_catalog_mutations;
mod skill_catalog_requests;
mod skill_source_requests;
use agent_launch_requests::AgentLaunchRequests;
use agent_notification_requests::AgentNotificationRequests;
pub use agent_notification_requests::AgentNotificationSnapshot;
use cate_client::{
    BookmarkChange, BookmarkConnection, BookmarkFailure, BrowserDataFailure, DirectoryConnection,
    DirectoryConnectionIssue, DirectoryFailure, DirectoryListingId, DirectoryPage,
    DocumentBulkFetch, DocumentBulkUpload, DocumentConnection, DocumentConnectionId,
    DocumentConnectionIssue, FileAttachment, FileBulkFetch, FileConnection, FileConnectionIssue,
    FileReadId, FileReadResult, LayoutHistoryDirection, LocalEditId, PresenceAttachment,
    PresenceConnection, PresenceConnectionIssue, PresenceConnectionState, PresenceView,
    SavedPasswords, ScreenBulkFetch, ScreenConnection, ScreenConnectionId, ScreenConnectionIssue,
    ScreenRetry, ScreenViewId, SessionActionId, SessionActionOutcome, SessionActionResult,
    SessionAttachment, SessionConnection, SessionRetry, TerminalAttachment, TerminalConnection,
    TerminalConnectionIssue, TerminalIntentId, TerminalResult, TerminalRetry, TerminalRetryKind,
    TrustAttachment, TrustConnection, TrustConnectionIssue, TrustDecisionResult, TrustRetry,
};
use cate_client::{
    BrowserDownloadPayload, BrowserDownloadTransfer, DownloadConnection, HistoryChange,
    HistoryConnection, PageDriverCommand, PageDriverConnection, PageDriverResult,
    PageOperationConnection,
};
use cate_client::{
    EditorCommand, EditorHistoryDirection, EditorHistoryState, EditorIssue, EditorResult,
    EditorWatchUpdate,
};
use cate_client::{
    TerminalSearchAttachment, TerminalSearchConnection, TerminalSearchId, TerminalSearchIssue,
    TerminalSearchResult,
};
use cate_client::{
    TerminalTextAttachment, TerminalTextBulkFetch, TerminalTextConnection, TerminalTextIssue,
    TerminalTextReadId, TerminalTextResult, TerminalTextRetry,
};
use cate_client::{
    WorkspaceSearchId, WorkspaceSearchIssue, WorkspaceSearchUpdate, WorkspaceWarningRequests,
};
use cate_model::{Batch, ClientId, EpochId, Operation, PanelId};
use cate_protocol::browser_data_rpc::{
    BrowserDownload, BrowserPageTarget, DownloadOrigin, DrivenPages, MAX_BUFFERED_DOWNLOAD_BYTES,
    MAX_DOWNLOAD_BYTES, PageDriverLease, PageOperation, PageOperationOutcome,
};
use cate_protocol::browser_history_rpc::HistoryQuery;
use cate_protocol::{
    BULK_CHUNK_BYTES, ClientDeclaration, ClientFeature, Compatibility, Message, Reply, RpcMethod,
    VersionInfo, document_rpc, terminal_rpc::LaunchOutcome, tunnel_rpc,
};
use cate_transport::{
    BulkTransferLimits, Frame, FrameLimits, LocalAddress, LocalClientStream, NegotiatedConnection,
};
use direct_access_requests::DirectAccessRequests;
pub use direct_access_requests::{DirectAccessCommand, DirectAccessResponse};
use file_snapshot::{FileDownload, FileSink};
pub use files_lanes::FilesView;
use files_lanes::{FilesLaneIssue, FilesLanes};
use github_requests::GitHubRequests;
use historical_usage_requests::HistoricalUsageRequests;
use power_requests::{LifetimeRequests, PowerRequests, WorkspaceSettingsRequests};
pub use repository_requests::RepositoryRequests;
use skill_catalog_mutations::SkillCatalogMutations;
pub use skill_catalog_mutations::{SkillCatalogMutation, SkillCatalogMutationResponse};
use skill_catalog_requests::SkillCatalogRequests;
pub use skill_catalog_requests::{SkillCatalogCommand, SkillCatalogResponse};
use skill_source_requests::SkillSourceRequests;
pub use skill_source_requests::{SkillSourceCommand, SkillSourceResponse};
use std::{
    collections::{BTreeMap, VecDeque},
    error::Error,
    fmt,
    fs::File,
    future::{Future, pending},
    io,
    num::NonZeroU16,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::watch,
    time::{Instant, timeout},
};

const WRITE: Duration = Duration::from_secs(5);
const DOWNLOAD: Duration = Duration::from_secs(30);
/// Up to 512 MB, over the relay too. A stalled transfer ends after [`WRITE`].
const BROWSER_DOWNLOAD: Duration = Duration::from_secs(60 * 60);
/// How long a runtime that may be gone has to say anything.
const ALIVE: Duration = Duration::from_secs(5);
const MAX_EFFECTS: usize = 8;
/// Main windows on one device that can show the same workspace at once.
const MAX_WINDOW_SLOTS: usize = 8;
/// Every request that may be open, and room for some that wait their turn.
const MAX_OUTBOUND: usize = cate_client::MAX_PENDING_REQUESTS + 16;

#[derive(Debug)]
pub enum DocumentTransportError {
    Io(io::Error),
    Controller(DocumentConnectionIssue),
    Incompatible(VersionInfo),
    Recovery(DocumentRecoveryError),
    Presence(PresenceConnectionIssue),
    Files(FileConnectionIssue),
    TerminalText(TerminalTextIssue),
    TerminalSearch(TerminalSearchIssue),
    WorkspaceSearch(WorkspaceSearchIssue),
    Directory(DirectoryConnectionIssue),
    Trust(TrustConnectionIssue),
    Screen(ScreenConnectionIssue),
    Terminal(TerminalConnectionIssue),
    Installation(cate_foundation::EngineInstallError),
    WorkspaceOverlap(cate_foundation::WorkspaceOverlap),
    WorkspaceStopped(cate_foundation::WorkspaceStopped),
    MachineWorkspaceOverlap(cate_protocol::machine_folders::MachineWorkspaceOverlap),
    EngineMetadata(cate_protocol::EngineMetadataError),
}
impl fmt::Display for DocumentTransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "document transport: {error}"),
            Self::Controller(error) => write!(f, "document controller: {error}"),
            Self::Incompatible(_) => f.write_str("document peer requires version recovery"),
            Self::Recovery(error) => write!(f, "document {error}"),
            Self::Presence(error) => write!(f, "presence controller: {error}"),
            Self::Files(error) => write!(f, "file controller: {error}"),
            Self::TerminalSearch(error) => write!(f, "terminal search controller: {error}"),
            Self::WorkspaceSearch(error) => write!(f, "workspace search controller: {error}"),
            Self::TerminalText(error) => write!(f, "terminal text controller: {error}"),
            Self::Directory(error) => write!(f, "directory controller: {error}"),
            Self::Trust(error) => write!(f, "trust controller: {error}"),
            Self::Screen(error) => write!(f, "screen controller: {error}"),
            Self::Terminal(error) => write!(f, "terminal controller: {error}"),
            Self::Installation(error) => write!(f, "workspace {error}"),
            Self::WorkspaceOverlap(error) => error.fmt(f),
            Self::WorkspaceStopped(error) => error.fmt(f),
            Self::MachineWorkspaceOverlap(error) => error.fmt(f),
            Self::EngineMetadata(error) => write!(f, "workspace {error}"),
        }
    }
}
impl Error for DocumentTransportError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Controller(error) => Some(error),
            Self::Incompatible(_) => None,
            Self::Recovery(error) => Some(error),
            Self::Presence(error) => Some(error),
            Self::Files(error) => Some(error),
            Self::TerminalText(error) => Some(error),
            Self::TerminalSearch(error) => Some(error),
            Self::WorkspaceSearch(error) => Some(error),
            Self::Directory(error) => Some(error),
            Self::Trust(error) => Some(error),
            Self::Screen(error) => Some(error),
            Self::Terminal(error) => Some(error),
            Self::Installation(error) => Some(error),
            Self::WorkspaceOverlap(error) => Some(error),
            Self::WorkspaceStopped(error) => Some(error),
            Self::MachineWorkspaceOverlap(error) => Some(error),
            Self::EngineMetadata(error) => Some(error),
        }
    }
}
impl From<io::Error> for DocumentTransportError {
    fn from(error: io::Error) -> Self {
        if let Some(stopped) = error
            .get_ref()
            .and_then(|source| source.downcast_ref::<cate_foundation::WorkspaceStopped>())
        {
            return Self::WorkspaceStopped(stopped.clone());
        }
        if let Some(overlap) = error.get_ref().and_then(|source| {
            source.downcast_ref::<cate_protocol::machine_folders::MachineWorkspaceOverlap>()
        }) {
            return Self::MachineWorkspaceOverlap(overlap.clone());
        }
        Self::Io(error)
    }
}
impl From<DocumentConnectionIssue> for DocumentTransportError {
    fn from(error: DocumentConnectionIssue) -> Self {
        Self::Controller(error)
    }
}
impl From<PresenceConnectionIssue> for DocumentTransportError {
    fn from(error: PresenceConnectionIssue) -> Self {
        Self::Presence(error)
    }
}
impl From<TrustConnectionIssue> for DocumentTransportError {
    fn from(error: TrustConnectionIssue) -> Self {
        Self::Trust(error)
    }
}
impl From<ScreenConnectionIssue> for DocumentTransportError {
    fn from(error: ScreenConnectionIssue) -> Self {
        Self::Screen(error)
    }
}
impl From<TerminalConnectionIssue> for DocumentTransportError {
    fn from(error: TerminalConnectionIssue) -> Self {
        Self::Terminal(error)
    }
}
impl From<DirectoryConnectionIssue> for DocumentTransportError {
    fn from(error: DirectoryConnectionIssue) -> Self {
        Self::Directory(error)
    }
}
impl From<TerminalSearchIssue> for DocumentTransportError {
    fn from(error: TerminalSearchIssue) -> Self {
        Self::TerminalSearch(error)
    }
}
impl From<WorkspaceSearchIssue> for DocumentTransportError {
    fn from(error: WorkspaceSearchIssue) -> Self {
        Self::WorkspaceSearch(error)
    }
}
impl From<TerminalTextIssue> for DocumentTransportError {
    fn from(error: TerminalTextIssue) -> Self {
        Self::TerminalText(error)
    }
}
impl From<FileConnectionIssue> for DocumentTransportError {
    fn from(error: FileConnectionIssue) -> Self {
        Self::Files(error)
    }
}
impl From<DocumentRecoveryError> for DocumentTransportError {
    fn from(error: DocumentRecoveryError) -> Self {
        Self::Recovery(error)
    }
}
impl From<cate_foundation::EngineInstallError> for DocumentTransportError {
    fn from(error: cate_foundation::EngineInstallError) -> Self {
        Self::Installation(error)
    }
}
impl From<cate_protocol::EngineMetadataError> for DocumentTransportError {
    fn from(error: cate_protocol::EngineMetadataError) -> Self {
        Self::EngineMetadata(error)
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocumentTransportProgress {
    Sent,
    Received,
    PresenceReceived,
    BookmarksReceived,
    BookmarksDeadline,
    BrowserHistoryReceived,
    BrowserHistoryDeadline,
    BrowserPageDriverReceived,
    BrowserPageDriverDeadline,
    BrowserDownloadsReceived,
    BrowserDownloadsDeadline,
    BrowserDownloadCompleted,
    BrowserDownloadSaved,
    BrowserDownloadUploaded,
    TerminalSearchReceived,
    TerminalSearchDeadline,
    WorkspaceSearchReceived,
    WorkspaceSearchDeadline,
    TerminalTextReceived,
    TerminalTextCompleted,
    TerminalTextRetry,
    FileReceived,
    FileCompleted,
    FileDeadline,
    EditorReceived,
    EditorCompleted,
    EditorDeadline,
    DirectoryReceived,
    DirectoryDeadline,
    TrustReceived,
    TrustDeadline,
    TrustRetry,
    ScreenReceived,
    ScreenCompleted,
    ScreenDeadline,
    ScreenRetry,
    TerminalReceived,
    TerminalDeadline,
    TerminalRetry,
    SessionReceived,
    SessionDeadline,
    SessionRetry,
    BulkCompleted,
    UploadCompleted,
    Deadline,
    Checkpointed,
}
type Download = Pin<Box<dyn Future<Output = io::Result<Vec<u8>>> + Send>>;
type Upload = Pin<Box<dyn Future<Output = io::Result<u64>> + Send>>;

type BrowserSaveTask = Pin<Box<dyn Future<Output = Result<(), BrowserDownloadSaveError>> + Send>>;

enum BrowserSave {
    Opening(PathBuf),
    Receiving(Arc<AtomicBool>),
    Finished(Result<(), BrowserDownloadSaveError>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserDownloadTransferKind {
    Read,
    Save,
    Upload,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrowserDownloadProgress {
    pub kind: BrowserDownloadTransferKind,
    /// Bytes flushed to the receiving sink or acknowledged by the runtime.
    pub transferred_bytes: u64,
    pub total_bytes: u64,
}

enum BrowserTransfer {
    Read(Download),
    Save(BrowserSaveTask),
    Upload(Upload),
}

enum BrowserTransferResult {
    Read(Option<Vec<u8>>),
    Save(Result<(), BrowserDownloadSaveError>),
    Upload(Option<u64>),
}

impl BrowserTransfer {
    async fn finish(&mut self) -> BrowserTransferResult {
        match self {
            Self::Read(task) => BrowserTransferResult::Read(task.await.ok()),
            Self::Save(task) => BrowserTransferResult::Save(task.await),
            Self::Upload(task) => BrowserTransferResult::Upload(task.await.ok()),
        }
    }
}

/// Native transport owner, with no UI or engine link. Call `step` in an owner
/// loop that also selects UI commands/shutdown. Dropping a step future preserves
/// partial frames and bulk progress; disconnect explicitly disposes all I/O.
/// Recoverable sessions wait for actual checkpoint publication before sending.
/// On shutdown, disconnect then await `persist` before releasing the session.
/// Presence can share this control connection. Retry/backoff, runtime launch,
/// device keys and UI event wiring are separate composition ports; this adapter
/// never reconnects automatically.
pub struct LocalDocumentSession {
    core: DocumentConnection,
    files: FileConnection,
    files_lanes: FilesLanes,
    last_device_key: Option<Vec<u8>>,
    power_requests: PowerRequests,
    lifetime_requests: LifetimeRequests,
    workspace_settings_requests: WorkspaceSettingsRequests,
    skill_catalog_requests: SkillCatalogRequests,
    skill_catalog_mutations: SkillCatalogMutations,
    skill_source_requests: SkillSourceRequests,
    direct_access_requests: DirectAccessRequests,
    agent_notifications: AgentNotificationRequests,
    workspace_warnings: WorkspaceWarningRequests,
    agent_launch_requests: AgentLaunchRequests,
    github_requests: GitHubRequests,
    historical_usage_requests: HistoricalUsageRequests,
    agent_review: cate_client::AgentReviewConnection,
    agent_conversation: cate_client::AgentConversationConnection,
    agent_thread_watches: cate_client::AgentThreadWatches,
    agent_prompt: cate_client::AgentPromptConnection,
    editor_download: Option<(FilesView, Download)>,
    search: TerminalSearchConnection,
    search_generation: Option<TerminalSearchAttachment>,
    text: TerminalTextConnection,
    text_generation: Option<TerminalTextAttachment>,
    text_download: Option<(TerminalTextBulkFetch, Download)>,
    text_retry: Option<(TerminalTextRetry, Instant)>,
    screens: ScreenConnection,
    terminals: TerminalConnection,
    sessions: SessionConnection,
    session_generation: Option<SessionAttachment>,
    session_retry: Option<(SessionRetry, Instant)>,
    terminal_generation: Option<TerminalAttachment>,
    terminal_retries: BTreeMap<TerminalRetryKind, (TerminalRetry, Instant)>,
    screen_generation: Option<ScreenConnectionId>,
    screen_download: Option<(ScreenBulkFetch, Download)>,
    screen_retries: BTreeMap<ScreenViewId, (ScreenRetry, Instant)>,
    file_generation: Option<FileAttachment>,
    file_download: Option<(FileBulkFetch, FileDownload)>,
    file_sink: Option<(FileReadId, FileSink)>,
    generation: Option<DocumentConnectionId>,
    presence: Option<PresenceConnection>,
    bookmarks: Option<BookmarkConnection>,
    /// Settings → Passwords while it is open; closing drops any revealed
    /// password.
    saved_passwords: Option<SavedPasswords>,
    browser_history: HistoryConnection,
    browser_page_driver: PageDriverConnection,
    browser_page_operations: PageOperationConnection,
    browser_downloads: Box<DownloadConnection>,
    browser_transfer: Option<BrowserTransfer>,
    browser_progress: watch::Sender<Option<BrowserDownloadProgress>>,
    browser_save: Option<Box<BrowserSave>>,
    browser_upload_file: Option<File>,
    trust: Option<TrustConnection>,
    trust_generation: Option<TrustAttachment>,
    trust_retry: Option<(TrustRetry, Instant)>,
    presence_generation: Option<PresenceAttachment>,
    presence_observed: Option<Instant>,
    requests: ControlRequests,
    next_runtime_rpc: u64,
    next_alive_check: u64,
    /// The runtime was asked whether it is still there and must say anything
    /// by then.
    alive_by: Option<Instant>,
    runtime_reply: Option<RuntimeWaiter>,
    repository_lane: repository_requests::RepositoryLane,
    file_imports: file_import::FileImports,
    awaiting_shutdown_commit: bool,
    control: Option<Box<Control>>,
    endpoint: Option<WorkspaceEndpoint>,
    resources: Option<Arc<ResourceEndpoint>>,
    declaration: Option<ClientDeclaration>,
    outbound: VecDeque<Message>,
    deferred: VecDeque<(RequestOwner, Message)>,
    deadlines: BTreeMap<u64, Instant>,
    writing: Option<Instant>,
    bulk: Option<(DocumentBulkFetch, Download)>,
    upload: Option<(DocumentBulkUpload, Upload)>,
    recovery: Option<DocumentRecovery>,
}

struct RuntimeWaiter {
    reply: tokio::sync::oneshot::Sender<Reply>,
    cancel_on_drop: bool,
    prepares_file_import: bool,
}

impl LocalDocumentSession {
    /// In-memory session; `persist` explicitly fails without recovery storage.
    pub fn new(client: ClientId) -> Self {
        Self::with_core(DocumentConnection::new(client))
    }
    /// Open caller-selected private storage, refusing concurrent writers and
    /// invalid recovery evidence. No account or default data path is consulted.
    pub async fn open_recoverable(
        client: ClientId,
        scope: String,
        directory: PathBuf,
    ) -> Result<Self, DocumentTransportError> {
        Self::open_slot(client, scope, directory, None).await
    }
    async fn open_slot(
        client: ClientId,
        scope: String,
        directory: PathBuf,
        shared: Option<PathBuf>,
    ) -> Result<Self, DocumentTransportError> {
        let (recovery, core) = DocumentRecovery::open(directory, shared, scope, client).await?;
        let mut session = Self::with_core(core);
        session.recovery = Some(recovery);
        Ok(session)
    }
    /// Open a main-window recovery slot under `directory`, so several windows
    /// on one device can show the same workspace as separate clients. Slot 0
    /// is `directory` with `client`; slot n is `directory/window-n` with client
    /// `<client>.window-n`. A free slot holding unconfirmed edits is taken
    /// first, else the lowest free slot. Fails with `WouldBlock` once every
    /// slot is held.
    pub async fn open_recoverable_window(
        client: ClientId,
        scope: String,
        directory: PathBuf,
    ) -> Result<Self, DocumentTransportError> {
        let main = directory.clone();
        let mut free = None;
        for slot in 0..MAX_WINDOW_SLOTS {
            let (client, directory) = if slot == 0 {
                (client.clone(), directory.clone())
            } else {
                let name = format!("window-{slot}");
                let derived =
                    ClientId::new(format!("{}.{name}", client.as_str())).map_err(|_| {
                        io::Error::new(io::ErrorKind::InvalidInput, "invalid window client")
                    })?;
                (derived, directory.join(name))
            };
            // A slot never used holds nothing to replay; create it only to use it.
            if slot > 0 && !tokio::fs::try_exists(&directory).await? {
                if free.is_none() {
                    let shared = Some(main.clone());
                    free = Some(Self::open_slot(client, scope.clone(), directory, shared).await?);
                }
                continue;
            }
            let shared = (slot > 0).then(|| main.clone());
            match Self::open_slot(client, scope.clone(), directory, shared).await {
                Ok(session) if session.has_unconfirmed_edits() => return Ok(session),
                Ok(session) => {
                    free.get_or_insert(session);
                }
                Err(DocumentTransportError::Recovery(DocumentRecoveryError::Io(error)))
                    if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(error) => return Err(error),
            }
        }
        free.ok_or_else(|| {
            DocumentRecoveryError::Io(io::Error::new(
                io::ErrorKind::WouldBlock,
                "every window recovery slot is held",
            ))
            .into()
        })
    }
    fn has_unconfirmed_edits(&self) -> bool {
        self.core
            .projection()
            .is_some_and(|projection| projection.pending().next().is_some())
    }
    /// Restore into an in-memory session. Use `open_recoverable` to own storage.
    pub fn restore(
        client: ClientId,
        scope: &str,
        bytes: &[u8],
    ) -> Result<Self, DocumentConnectionIssue> {
        Ok(Self::with_core(DocumentConnection::restore(
            client, scope, bytes,
        )?))
    }
    fn with_core(core: DocumentConnection) -> Self {
        Self {
            core,
            files: FileConnection::default(),
            files_lanes: FilesLanes::default(),
            last_device_key: None,
            power_requests: PowerRequests::default(),
            lifetime_requests: LifetimeRequests::default(),
            workspace_settings_requests: WorkspaceSettingsRequests::default(),
            skill_catalog_requests: SkillCatalogRequests::default(),
            skill_catalog_mutations: SkillCatalogMutations::default(),
            skill_source_requests: SkillSourceRequests::default(),
            direct_access_requests: DirectAccessRequests::default(),
            agent_notifications: AgentNotificationRequests::default(),
            workspace_warnings: WorkspaceWarningRequests::default(),
            agent_launch_requests: AgentLaunchRequests::default(),
            github_requests: GitHubRequests::default(),
            historical_usage_requests: HistoricalUsageRequests::default(),
            agent_review: cate_client::AgentReviewConnection::default(),
            agent_conversation: cate_client::AgentConversationConnection::default(),
            agent_thread_watches: cate_client::AgentThreadWatches::default(),
            agent_prompt: cate_client::AgentPromptConnection::default(),
            editor_download: None,
            search: TerminalSearchConnection::default(),
            search_generation: None,
            text: TerminalTextConnection::default(),
            text_generation: None,
            text_download: None,
            text_retry: None,
            screens: ScreenConnection::default(),
            terminals: TerminalConnection::default(),
            sessions: SessionConnection::default(),
            session_generation: None,
            session_retry: None,
            terminal_generation: None,
            terminal_retries: BTreeMap::new(),
            screen_generation: None,
            screen_download: None,
            screen_retries: BTreeMap::new(),
            file_generation: None,
            file_download: None,
            file_sink: None,
            generation: None,
            presence: None,
            bookmarks: None,
            saved_passwords: None,
            browser_history: HistoryConnection::default(),
            browser_page_driver: PageDriverConnection::default(),
            browser_page_operations: PageOperationConnection::default(),
            browser_downloads: Box::default(),
            browser_transfer: None,
            browser_progress: watch::channel(None).0,
            browser_save: None,
            browser_upload_file: None,
            trust: None,
            trust_generation: None,
            trust_retry: None,
            presence_generation: None,
            presence_observed: None,
            requests: ControlRequests::default(),
            next_runtime_rpc: 0,
            next_alive_check: 0,
            alive_by: None,
            runtime_reply: None,
            repository_lane: Default::default(),
            file_imports: file_import::FileImports::default(),
            awaiting_shutdown_commit: false,
            control: None,
            endpoint: None,
            resources: None,
            declaration: None,
            outbound: VecDeque::new(),
            deferred: VecDeque::new(),
            deadlines: BTreeMap::new(),
            writing: None,
            bulk: None,
            upload: None,
            recovery: None,
        }
    }
    pub fn enable_trust(&mut self) -> Result<bool, DocumentTransportError> {
        if self.trust.is_some() {
            return Ok(false);
        }
        let mut trust = TrustConnection::default();
        if self.generation.is_some() {
            self.trust_generation = Some(trust.attach()?);
        }
        self.trust = Some(trust);
        Ok(true)
    }
    pub fn trust(&self) -> Option<&TrustConnection> {
        self.trust.as_ref()
    }
    pub fn decide_trust(&mut self, trusted: bool) -> Result<(), TrustConnectionIssue> {
        if self.core.state() != cate_client::DocumentConnectionState::Live
            || !self
                .core
                .projection()
                .zip(self.trust.as_ref().and_then(|trust| trust.snapshot()))
                .is_some_and(|(document, snapshot)| {
                    document.confirmed().epoch == snapshot.cursor.epoch
                })
        {
            return Err(TrustConnectionIssue::NotReady);
        }
        self.trust
            .as_mut()
            .ok_or(TrustConnectionIssue::NotEnabled)?
            .decide(trusted)
    }
    pub fn take_trust_result(&mut self) -> Option<TrustDecisionResult> {
        self.trust.as_mut()?.take_result()
    }
    pub fn refresh_trust(&mut self) {
        if let Some(trust) = &mut self.trust {
            trust.refresh();
        }
    }
    /// Application readiness requires an observed, resolved trust decision.
    /// This is not authority to execute workspace content.
    pub fn workspace_ready(&self) -> bool {
        self.trust.is_some() && self.synchronized()
    }
    pub fn core(&self) -> &DocumentConnection {
        &self.core
    }
    pub fn terminals(&self) -> &TerminalConnection {
        &self.terminals
    }
    pub fn terminal_sessions(&self) -> &SessionConnection {
        &self.sessions
    }
    pub(crate) fn trusted_document_connection(&self) -> Option<(DocumentConnectionId, EpochId)> {
        if self.core.state() != cate_client::DocumentConnectionState::Live {
            return None;
        }
        let trust = self.trust.as_ref()?;
        let epoch = &self.core.projection()?.confirmed().epoch;
        (trust.state() == cate_client::TrustState::Trusted
            && &trust.snapshot()?.cursor.epoch == epoch)
            .then_some((self.generation?, epoch.clone()))
    }
    fn agent_notification_connection(&self) -> Option<(DocumentConnectionId, EpochId)> {
        self.trusted_document_connection()
    }
    pub(crate) fn watch_agent_notifications(&mut self, enabled: bool) {
        let epoch = enabled
            .then(|| self.trusted_document_connection())
            .flatten()
            .map(|(_, epoch)| epoch);
        self.agent_notifications.watch(epoch);
    }
    pub(crate) fn take_agent_notification_snapshot(&mut self) -> Option<AgentNotificationSnapshot> {
        let (_, epoch) = self.agent_notification_connection()?;
        self.agent_notifications
            .take_snapshot()
            .filter(|snapshot| snapshot.activity.cursor.epoch == epoch)
    }
    pub(crate) fn workspace_warning_connection(&self) -> Option<(DocumentConnectionId, EpochId)> {
        self.workspace_ready().then_some(())?;
        Some((
            self.generation?,
            self.core.projection()?.confirmed().epoch.clone(),
        ))
    }
    pub(crate) fn watch_workspace_warnings(&mut self, enabled: bool) {
        let epoch = enabled
            .then(|| self.workspace_warning_connection())
            .flatten()
            .map(|(_, epoch)| epoch);
        self.workspace_warnings.watch(epoch);
    }
    pub(crate) fn take_workspace_warnings(
        &mut self,
    ) -> Option<cate_protocol::notification_rpc::NotificationSnapshot> {
        self.workspace_warning_connection()?;
        self.workspace_warnings.take_snapshot()
    }
    pub(crate) fn request_agent_providers(&mut self) -> bool {
        self.agent_notification_connection().is_some()
            && self.agent_launch_requests.refresh_providers()
    }
    pub(crate) fn take_agent_providers(
        &mut self,
    ) -> Option<Result<Vec<cate_model::AgentProvider>, cate_protocol::RpcErrorCode>> {
        self.agent_notification_connection()?;
        self.agent_launch_requests.take_providers()
    }
    pub(crate) fn request_agent_setups(&mut self) -> bool {
        self.agent_notification_connection().is_some()
            && self.agent_launch_requests.refresh_setups()
    }
    pub(crate) fn take_agent_setups(
        &mut self,
    ) -> Option<Result<Vec<cate_protocol::terminal_rpc::AgentSetup>, cate_protocol::RpcErrorCode>>
    {
        self.agent_notification_connection()?;
        self.agent_launch_requests.take_setups()
    }
    pub(crate) fn request_agent_limits(&mut self) -> bool {
        self.agent_notification_connection().is_some()
            && self.agent_launch_requests.refresh_limits()
    }
    pub(crate) fn take_agent_limits(
        &mut self,
    ) -> Option<Result<Vec<cate_protocol::terminal_rpc::AgentLimits>, cate_protocol::RpcErrorCode>>
    {
        self.agent_notification_connection()?;
        self.agent_launch_requests.take_limits()
    }
    pub(crate) fn request_pull_requests(&mut self, refresh: bool) -> bool {
        self.agent_notification_connection().is_some() && self.github_requests.list(refresh)
    }
    pub(crate) fn take_pull_requests(
        &mut self,
    ) -> Option<Result<cate_protocol::github_rpc::PullRequestsResult, cate_protocol::RpcErrorCode>>
    {
        self.agent_notification_connection()?;
        self.github_requests.take_list()
    }
    pub(crate) fn request_repository_remotes(&mut self) -> bool {
        self.agent_notification_connection().is_some() && self.github_requests.remotes()
    }
    pub(crate) fn take_repository_remotes(
        &mut self,
    ) -> Option<
        Result<Vec<cate_protocol::repository_rpc::RepositoryRemote>, cate_protocol::RpcErrorCode>,
    > {
        self.agent_notification_connection()?;
        self.github_requests.take_remotes()
    }
    pub(crate) fn request_worktree_reports(
        &mut self,
        request: &cate_protocol::repository_rpc::WorktreePullRequestsRequest,
    ) -> bool {
        self.agent_notification_connection().is_some() && self.github_requests.reports(request)
    }
    pub(crate) fn take_worktree_summaries(
        &mut self,
    ) -> Option<Result<cate_protocol::repository_rpc::WorktreeReports, cate_protocol::RpcErrorCode>>
    {
        self.agent_notification_connection()?;
        self.github_requests.take_summaries()
    }
    pub(crate) fn take_worktree_pull_requests(
        &mut self,
    ) -> Option<cate_protocol::repository_rpc::WorktreePullRequestReport> {
        self.agent_notification_connection()?;
        self.github_requests.take_worktree_pulls()
    }
    pub(crate) fn request_github_connection(&mut self) -> bool {
        self.agent_notification_connection().is_some() && self.github_requests.connection()
    }
    pub(crate) fn github_connection_requested(&self) -> bool {
        self.github_requests.connection_requested()
    }
    pub(crate) fn take_github_connection(
        &mut self,
    ) -> Option<Result<cate_protocol::github_rpc::GitHubConnection, cate_protocol::RpcErrorCode>>
    {
        self.agent_notification_connection()?;
        self.github_requests.take_connection()
    }
    pub(crate) fn request_github_login(
        &mut self,
        operation: cate_protocol::github_rpc::GitHubLoginOperation,
    ) -> bool {
        self.agent_notification_connection().is_some() && self.github_requests.login(operation)
    }
    pub(crate) fn take_github_login(
        &mut self,
    ) -> Option<Result<cate_protocol::github_rpc::GitHubLoginState, cate_protocol::RpcErrorCode>>
    {
        self.agent_notification_connection()?;
        self.github_requests.take_login()
    }
    pub(crate) fn request_agent_approval(&mut self) -> bool {
        self.agent_notification_connection().is_some()
            && self.agent_launch_requests.refresh_approval()
    }
    pub(crate) fn take_agent_approval(
        &mut self,
    ) -> Option<Result<cate_protocol::terminal_rpc::AgentApproval, cate_protocol::RpcErrorCode>>
    {
        self.agent_notification_connection()?;
        self.agent_launch_requests.take_approval()
    }
    pub(crate) fn request_agent_launch(
        &mut self,
        request: cate_protocol::terminal_rpc::AgentLaunchRequest,
    ) -> bool {
        self.agent_notification_connection()
            .is_some_and(|(_, epoch)| request.terminal.session.epoch == epoch)
            && self.agent_launch_requests.launch(request)
    }
    pub(crate) fn request_agent_hooks(
        &mut self,
        change: Option<cate_protocol::agent_rpc::HookModeChange>,
    ) -> bool {
        self.agent_notification_connection()
            .is_some_and(|(_, epoch)| {
                change
                    .as_ref()
                    .is_none_or(|change| change.expected.epoch == epoch)
            })
            && self.agent_launch_requests.hooks(change)
    }
    pub(crate) fn take_agent_hooks(
        &mut self,
    ) -> Option<Result<cate_protocol::agent_rpc::HookPolicySnapshot, cate_protocol::RpcErrorCode>>
    {
        self.agent_notification_connection()?;
        self.agent_launch_requests.take_hooks()
    }
    pub(crate) fn take_agent_launch(
        &mut self,
    ) -> Option<(
        cate_protocol::terminal_rpc::AgentLaunchRequest,
        Result<cate_protocol::terminal_rpc::LaunchReply, cate_protocol::RpcErrorCode>,
    )> {
        self.agent_notification_connection()?;
        self.agent_launch_requests.take_launch()
    }
    pub(crate) fn request_historical_usage(
        &mut self,
        request: cate_protocol::agent_rpc::HistoricalUsageRequest,
    ) -> bool {
        self.agent_notification_connection().is_some()
            && self.historical_usage_requests.queue(request)
    }
    pub(crate) fn cancel_historical_usage(&mut self) {
        self.historical_usage_requests.cancel();
    }
    pub(crate) fn take_historical_usage_reply(
        &mut self,
    ) -> Option<Result<cate_protocol::agent_rpc::HistoricalUsageReply, cate_protocol::RpcErrorCode>>
    {
        self.agent_notification_connection()?;
        self.historical_usage_requests.take_result()
    }
    pub fn refresh_terminal_sessions(&mut self) -> Result<(), TerminalConnectionIssue> {
        if self.core.state() != cate_client::DocumentConnectionState::Live {
            return Err(TerminalConnectionIssue::NotReady);
        }
        let epoch = self
            .core
            .projection()
            .ok_or(TerminalConnectionIssue::NotReady)?
            .confirmed()
            .epoch
            .clone();
        self.sessions.refresh(epoch)
    }
    pub fn launch_terminal(
        &mut self,
        request: cate_protocol::terminal_rpc::LaunchRequest,
    ) -> Result<SessionActionId, TerminalConnectionIssue> {
        if self.core.state() != cate_client::DocumentConnectionState::Live {
            return Err(TerminalConnectionIssue::NotReady);
        }
        self.sessions.launch(request)
    }
    pub fn continue_terminal_shell(
        &mut self,
        request: cate_protocol::terminal_rpc::ContinueShellRequest,
    ) -> Result<SessionActionId, TerminalConnectionIssue> {
        if self.core.state() != cate_client::DocumentConnectionState::Live {
            return Err(TerminalConnectionIssue::NotReady);
        }
        self.sessions.continue_shell(request)
    }
    pub fn launch_terminal_shell(
        &mut self,
        request: cate_protocol::terminal_rpc::ShellLaunchRequest,
    ) -> Result<SessionActionId, TerminalConnectionIssue> {
        if self.core.state() != cate_client::DocumentConnectionState::Live {
            return Err(TerminalConnectionIssue::NotReady);
        }
        self.sessions.launch_shell(request)
    }
    pub fn stop_terminal(
        &mut self,
        request: cate_protocol::terminal_rpc::StopRequest,
    ) -> Result<SessionActionId, TerminalConnectionIssue> {
        if self.core.state() != cate_client::DocumentConnectionState::Live {
            return Err(TerminalConnectionIssue::NotReady);
        }
        self.sessions.stop(request)
    }
    pub fn recover_terminal_action(
        &mut self,
        action: SessionActionId,
    ) -> Result<(), TerminalConnectionIssue> {
        if self.core.state() != cate_client::DocumentConnectionState::Live {
            return Err(TerminalConnectionIssue::NotReady);
        }
        self.sessions.recover(action)
    }
    pub fn cancel_terminal_action(&mut self, action: SessionActionId) -> bool {
        self.sessions.cancel(action)
    }
    pub fn forget_terminal_recovery(&mut self, action: SessionActionId) -> bool {
        self.sessions.forget_recovery(action)
    }
    pub fn take_terminal_action_result(&mut self) -> Option<SessionActionResult> {
        let result = self.sessions.take_result()?;
        if matches!(
            result.result,
            Ok(SessionActionOutcome::Shell {
                outcome: LaunchOutcome::Started { .. },
                ..
            })
        ) && self
            .core
            .projection()
            .is_some_and(|projection| projection.confirmed().epoch == result.session.epoch)
        {
            // The launch retired its session catalog. Discover the new session
            // and its input capability without waiting for a canvas refresh.
            let _ = self.refresh_terminal_sessions();
            let _ = self.refresh_terminals();
        }
        Some(result)
    }
    pub fn refresh_terminals(&mut self) -> Result<(), TerminalConnectionIssue> {
        if self.core.state() != cate_client::DocumentConnectionState::Live {
            return Err(TerminalConnectionIssue::NotReady);
        }
        let epoch = self
            .core
            .projection()
            .ok_or(TerminalConnectionIssue::NotReady)?
            .confirmed()
            .epoch
            .clone();
        self.terminals.refresh(epoch)
    }
    pub fn terminal_input(
        &mut self,
        terminal: u64,
        bytes: Vec<u8>,
    ) -> Result<TerminalIntentId, TerminalConnectionIssue> {
        if self.core.state() != cate_client::DocumentConnectionState::Live {
            return Err(TerminalConnectionIssue::NotReady);
        }
        self.terminals.input(terminal, bytes)
    }
    pub fn terminal_event(
        &mut self,
        view: ScreenViewId,
        observed: &cate_protocol::terminal_screen::Cursor,
        event: cate_client::TerminalInputEvent<'_>,
    ) -> Result<Option<TerminalIntentId>, TerminalConnectionIssue> {
        if self.core.state() != cate_client::DocumentConnectionState::Live {
            return Err(TerminalConnectionIssue::NotReady);
        }
        if self.screens.state(view) != Some(cate_client::ScreenViewState::Live) {
            return Err(TerminalConnectionIssue::NotReady);
        }
        let frame = self
            .screens
            .frame(view)
            .ok_or(TerminalConnectionIssue::NotReady)?;
        self.terminals.event(frame, observed, event)
    }
    pub fn resize_terminal(
        &mut self,
        terminal: u64,
        size: cate_protocol::terminal_screen::Size,
    ) -> Result<TerminalIntentId, TerminalConnectionIssue> {
        if self.core.state() != cate_client::DocumentConnectionState::Live {
            return Err(TerminalConnectionIssue::NotReady);
        }
        self.terminals.resize(terminal, size)
    }
    pub fn set_terminal_palette(
        &mut self,
        terminal: u64,
        palette: cate_protocol::terminal_rpc::LaunchPalette,
    ) -> Result<TerminalIntentId, TerminalConnectionIssue> {
        if self.core.state() != cate_client::DocumentConnectionState::Live {
            return Err(TerminalConnectionIssue::NotReady);
        }
        self.terminals.set_palette(terminal, palette)
    }
    pub fn cancel_terminal(&mut self, intent: TerminalIntentId) -> bool {
        self.terminals.cancel(intent)
    }
    pub fn take_terminal_result(&mut self) -> Option<TerminalResult> {
        self.terminals.take_result()
    }
    pub fn screens(&self) -> &ScreenConnection {
        &self.screens
    }
    pub fn open_screen(&mut self, terminal: u64) -> Result<ScreenViewId, ScreenConnectionIssue> {
        self.open_screen_at(terminal, 0)
    }
    pub fn open_screen_at(
        &mut self,
        terminal: u64,
        offset: u16,
    ) -> Result<ScreenViewId, ScreenConnectionIssue> {
        if self.core.state() != cate_client::DocumentConnectionState::Live {
            return Err(ScreenConnectionIssue::NotReady);
        }
        let epoch = self
            .core
            .projection()
            .ok_or(ScreenConnectionIssue::NotReady)?
            .confirmed()
            .epoch
            .clone();
        self.screens.open_at(epoch, terminal, offset)
    }
    pub fn set_screen_history_offset(
        &mut self,
        view: ScreenViewId,
        offset: u16,
    ) -> Result<bool, ScreenConnectionIssue> {
        if self.core.state() != cate_client::DocumentConnectionState::Live {
            return Err(ScreenConnectionIssue::NotReady);
        }
        let changed = self.screens.set_history_offset(view, offset)?;
        if self
            .screen_download
            .as_ref()
            .is_some_and(|(fetch, _)| !self.screens.is_bulk_fetch_current(fetch))
        {
            self.screen_download = None;
        }
        Ok(changed)
    }
    pub fn close_screen(&mut self, view: ScreenViewId) -> bool {
        let closed = self.screens.close(view);
        if self
            .screen_download
            .as_ref()
            .is_some_and(|(fetch, _)| !self.screens.is_bulk_fetch_current(fetch))
        {
            self.screen_download = None;
        }
        closed
    }
    /// The view's directory listing, once the view has used one.
    pub fn directories(&self, view: FilesView) -> Option<&DirectoryConnection> {
        self.files_lanes.get(view).map(|lane| &lane.directories)
    }
    pub fn open_directory(
        &mut self,
        view: FilesView,
        path: cate_protocol::file_rpc::FilePath,
    ) -> Result<DirectoryListingId, DirectoryConnectionIssue> {
        let (lane, ids) = self
            .files_lanes
            .open_listing(view)
            .map_err(|issue| match issue {
                FilesLaneIssue::Directory(issue) => issue,
                FilesLaneIssue::Search(_) => DirectoryConnectionIssue::NotConnected,
            })?;
        lane.directories.open(ids, path)
    }
    pub fn close_directory(&mut self, view: FilesView) -> bool {
        self.files_lanes
            .get_mut(view)
            .is_some_and(|lane| lane.directories.close())
    }
    pub fn continue_directory(
        &mut self,
        view: FilesView,
        listing: DirectoryListingId,
        page: u64,
    ) -> bool {
        self.files_lanes
            .get_mut(view)
            .is_some_and(|lane| lane.directories.continue_after(listing, page))
    }

    pub fn set_directory_watch_enabled(&mut self, view: FilesView, enabled: bool) {
        if let Ok(lane) = self.files_lanes.open(view) {
            lane.directories.set_watch_enabled(enabled);
        }
    }
    pub fn take_directory_page(&mut self, view: FilesView) -> Option<DirectoryPage> {
        self.files_lanes.get_mut(view)?.directories.take_page()
    }
    pub fn take_directory_failure(&mut self, view: FilesView) -> Option<DirectoryFailure> {
        self.files_lanes.get_mut(view)?.directories.take_failure()
    }
    pub fn start_workspace_search(
        &mut self,
        view: FilesView,
        request: cate_protocol::file_rpc::search::Search,
    ) -> Result<WorkspaceSearchId, WorkspaceSearchIssue> {
        let (lane, ids) = self
            .files_lanes
            .open_search(view)
            .map_err(|issue| match issue {
                FilesLaneIssue::Search(issue) => issue,
                FilesLaneIssue::Directory(_) => WorkspaceSearchIssue::NotConnected,
            })?;
        lane.search.search(ids, request)
    }
    pub fn cancel_workspace_search(&mut self, view: FilesView) -> bool {
        self.files_lanes
            .get_mut(view)
            .is_some_and(|lane| lane.search.cancel())
    }
    pub fn take_workspace_search_update(
        &mut self,
        view: FilesView,
    ) -> Option<WorkspaceSearchUpdate> {
        self.files_lanes.get_mut(view)?.search.take_update()
    }
    /// The view is gone: its listing and search close, then its lane goes.
    pub fn release_files_view(&mut self, view: FilesView) {
        if let Some(lane) = self.files_lanes.get_mut(view) {
            lane.directories.close();
            lane.search.cancel();
            lane.editor_watch.cancel();
            lane.path_watch.stop();
        }
        self.files_lanes.release(view);
    }
    /// A Files view of its own for a new Files panel.
    pub fn new_files_view(&mut self) -> FilesView {
        self.files_lanes.new_view()
    }
    pub fn files(&self) -> &FileConnection {
        &self.files
    }
    pub fn start_file_watch(
        &mut self,
        view: FilesView,
        request: cate_protocol::file_rpc::watch::Request,
    ) -> bool {
        self.file_generation.is_some()
            && self
                .files_lanes
                .open(view)
                .is_ok_and(|lane| lane.path_watch.start(request))
    }
    pub fn take_file_watch_result(
        &mut self,
        view: FilesView,
    ) -> Option<Result<cate_protocol::file_rpc::watch::Snapshot, cate_protocol::RpcError>> {
        self.files_lanes.get_mut(view)?.path_watch.take_result()
    }
    pub fn cancel_file_watch(&mut self, view: FilesView) {
        if let Some(lane) = self.files_lanes.get_mut(view) {
            lane.path_watch.stop();
        }
    }
    pub(crate) fn observe_power(
        &mut self,
        after: Option<cate_protocol::runtime_rpc::PowerCursor>,
    ) -> bool {
        self.power_requests.observe(after)
    }
    pub(crate) fn change_power(
        &mut self,
        change: &cate_protocol::runtime_rpc::PowerChange,
    ) -> bool {
        self.power_requests.change(change)
    }
    pub(crate) fn take_power_reply(
        &mut self,
    ) -> Option<Result<cate_protocol::runtime_rpc::PowerSnapshot, cate_protocol::RpcError>> {
        self.power_requests.take_result()
    }
    pub(crate) fn cancel_power_observation(&mut self) {
        self.power_requests.cancel_observation();
    }
    pub(crate) fn observe_lifetime(
        &mut self,
        after: Option<cate_protocol::runtime_rpc::LifetimeCursor>,
    ) -> bool {
        self.lifetime_requests.observe(after)
    }
    pub(crate) fn change_lifetime_availability(
        &mut self,
        change: &cate_protocol::runtime_rpc::LifetimeChange,
    ) -> bool {
        self.lifetime_requests.change_availability(change)
    }
    pub(crate) fn change_lifetime_activity(
        &mut self,
        change: &cate_protocol::runtime_rpc::LifetimeActivityChange,
    ) -> bool {
        self.lifetime_requests.change_activity(change)
    }
    pub(crate) fn take_lifetime_reply(
        &mut self,
    ) -> Option<Result<cate_protocol::runtime_rpc::LifetimeSnapshot, cate_protocol::RpcError>> {
        self.lifetime_requests.take_result()
    }
    pub(crate) fn cancel_lifetime_observation(&mut self) {
        self.lifetime_requests.cancel_observation();
    }
    pub(crate) fn observe_workspace_settings(
        &mut self,
        after: Option<cate_protocol::runtime_rpc::WorkspaceSettingsCursor>,
    ) -> bool {
        self.workspace_settings_requests.observe(after)
    }
    pub(crate) fn set_workspace_setting(
        &mut self,
        change: &cate_protocol::runtime_rpc::WorkspaceSettingChange,
    ) -> bool {
        self.workspace_settings_requests.set(change)
    }
    #[allow(clippy::type_complexity)]
    pub(crate) fn take_workspace_settings_reply(
        &mut self,
    ) -> Option<(
        Result<cate_protocol::runtime_rpc::WorkspaceSettingsFeed, cate_protocol::RpcError>,
        bool,
    )> {
        self.workspace_settings_requests.take_reply()
    }
    pub(crate) fn cancel_workspace_settings_observation(&mut self) {
        self.workspace_settings_requests.cancel_observation();
    }
    pub(crate) fn request_skill_catalog(&mut self, command: SkillCatalogCommand) -> bool {
        if matches!(command, SkillCatalogCommand::Installations(_))
            && self.agent_notification_connection().is_none()
        {
            return false;
        }
        self.skill_catalog_requests.queue(command)
    }
    pub(crate) fn take_skill_catalog_reply(
        &mut self,
    ) -> Option<Result<SkillCatalogResponse, cate_protocol::RpcError>> {
        self.skill_catalog_requests.take_result()
    }
    pub(crate) fn cancel_skill_catalog(&mut self) {
        self.skill_catalog_requests.cancel();
    }
    pub(crate) fn request_skill_catalog_mutation(
        &mut self,
        mutation: SkillCatalogMutation,
    ) -> bool {
        self.agent_notification_connection().is_some()
            && self.skill_catalog_mutations.queue(mutation)
    }
    pub(crate) fn take_skill_catalog_mutation_reply(
        &mut self,
    ) -> Option<Result<SkillCatalogMutationResponse, cate_protocol::RpcError>> {
        self.skill_catalog_mutations.take_result()
    }
    pub(crate) fn request_skill_sources(&mut self, command: SkillSourceCommand) -> bool {
        self.skill_source_requests.queue(command)
    }
    pub(crate) fn request_direct_access(&mut self, command: DirectAccessCommand) -> bool {
        if self.core.state() != cate_client::DocumentConnectionState::Live {
            return false;
        }
        let Some(projection) = self.core.projection() else {
            return false;
        };
        self.direct_access_requests
            .queue(command, &projection.confirmed().epoch)
    }
    pub(crate) fn take_direct_access_reply(
        &mut self,
    ) -> Option<Result<DirectAccessResponse, cate_protocol::RpcError>> {
        self.direct_access_requests.take_result()
    }
    pub(crate) fn cancel_direct_access(&mut self) {
        self.direct_access_requests.cancel();
    }
    pub(crate) fn take_skill_source_reply(
        &mut self,
    ) -> Option<Result<SkillSourceResponse, cate_protocol::RpcError>> {
        self.skill_source_requests.take_result()
    }
    pub(crate) fn agent_review(&mut self) -> &mut cate_client::AgentReviewConnection {
        &mut self.agent_review
    }

    pub(crate) fn agent_conversation_connection(
        &mut self,
    ) -> &mut cate_client::AgentConversationConnection {
        &mut self.agent_conversation
    }

    pub(crate) fn agent_thread_watches(&mut self) -> &mut cate_client::AgentThreadWatches {
        &mut self.agent_thread_watches
    }

    pub(crate) fn agent_prompt_connection(&mut self) -> &mut cate_client::AgentPromptConnection {
        &mut self.agent_prompt
    }
    pub fn search_terminal(
        &mut self,
        cursor: cate_protocol::terminal_screen::Cursor,
        query: String,
        case_sensitive: bool,
        direction: cate_protocol::terminal_rpc::TerminalSearchDirection,
        origin: Option<cate_protocol::terminal_rpc::TerminalTextPoint>,
    ) -> Result<TerminalSearchId, TerminalSearchIssue> {
        if self.core.state() != cate_client::DocumentConnectionState::Live
            || self
                .core
                .projection()
                .is_none_or(|p| p.confirmed().epoch != cursor.epoch)
        {
            return Err(TerminalSearchIssue::NotConnected);
        }
        self.search
            .find(cursor, query, case_sensitive, direction, origin)
    }
    pub fn take_terminal_search(&mut self) -> Option<TerminalSearchResult> {
        self.search.take_result()
    }
    pub fn cancel_terminal_search(&mut self) -> bool {
        self.search.cancel()
    }
    pub fn copy_terminal_text(
        &mut self,
        cursor: cate_protocol::terminal_screen::Cursor,
        selection: cate_protocol::terminal_rpc::TerminalSelection,
    ) -> Result<TerminalTextReadId, TerminalTextIssue> {
        self.copy_terminal_text_target(cate_protocol::terminal_rpc::TerminalTextTarget::Observed {
            cursor,
            selection,
        })
    }
    pub fn copy_terminal_text_target(
        &mut self,
        target: cate_protocol::terminal_rpc::TerminalTextTarget,
    ) -> Result<TerminalTextReadId, TerminalTextIssue> {
        if self.core.state() != cate_client::DocumentConnectionState::Live
            || self
                .core
                .projection()
                .is_none_or(|p| &p.confirmed().epoch != target.epoch())
        {
            return Err(TerminalTextIssue::NotConnected);
        }
        self.text.read_target(target)
    }
    pub fn take_terminal_text(&mut self) -> Option<TerminalTextResult> {
        self.text.take_result()
    }
    pub fn cancel_terminal_text(&mut self) -> bool {
        let canceled = self.text.cancel();
        if self
            .text_download
            .as_ref()
            .is_some_and(|(fetch, _)| !self.text.is_bulk_fetch_current(fetch))
        {
            self.text_download = None;
        }
        canceled
    }
    pub fn watch_editor(
        &mut self,
        view: FilesView,
        buffer: cate_model::TextBufferId,
        after: Option<cate_protocol::file_rpc::text::Head>,
    ) -> Result<(), EditorIssue> {
        if self.core.state() != cate_client::DocumentConnectionState::Live {
            return Err(EditorIssue::NotReady);
        }
        let lane = self
            .files_lanes
            .open(view)
            .map_err(|_| EditorIssue::NotReady)?;
        lane.editor_watch.start(buffer, after)?;
        lane.editor_watch_retry = None;
        Ok(())
    }

    pub fn stop_editor_watch(&mut self, view: FilesView) -> bool {
        self.files_lanes.get_mut(view).is_some_and(|lane| {
            lane.editor_watch_retry = None;
            lane.editor_watch.stop()
        })
    }

    pub fn take_editor_update(&mut self, view: FilesView) -> Option<EditorWatchUpdate> {
        self.files_lanes.get_mut(view)?.editor_watch.take_update()
    }

    /// While disconnected, an edit is journaled for replay after its buffer
    /// reopens (`EditorConnection::journal_offline`); other commands wait.
    pub fn submit_editor(
        &mut self,
        view: FilesView,
        command: EditorCommand,
    ) -> Result<(), EditorIssue> {
        let live = self.core.state() == cate_client::DocumentConnectionState::Live;
        let lane = self
            .files_lanes
            .open(view)
            .map_err(|_| EditorIssue::NotReady)?;
        if !live {
            return lane.editor.journal_offline(&command);
        }
        lane.editor.submit(command)
    }

    pub fn take_editor_result(&mut self, view: FilesView) -> Option<EditorResult> {
        self.files_lanes.get_mut(view)?.editor.take_result()
    }

    pub fn editor_history(
        &self,
        view: FilesView,
        buffer: cate_model::TextBufferId,
    ) -> EditorHistoryState {
        self.files_lanes
            .get(view)
            .map(|lane| lane.editor.history(buffer))
            .unwrap_or_default()
    }

    pub fn submit_editor_history(
        &mut self,
        view: FilesView,
        observed: &cate_protocol::file_rpc::text::Head,
        direction: EditorHistoryDirection,
    ) -> Result<(), EditorIssue> {
        if self.core.state() != cate_client::DocumentConnectionState::Live {
            return Err(EditorIssue::NotReady);
        }
        self.files_lanes
            .get_mut(view)
            .ok_or(EditorIssue::NotReady)?
            .editor
            .submit_history(observed, direction)
    }

    pub fn read_file(
        &mut self,
        path: cate_protocol::file_rpc::FilePath,
        max_bytes: u32,
    ) -> Result<FileReadId, FileConnectionIssue> {
        self.files.read(path, max_bytes)
    }
    pub fn take_file_result(&mut self) -> Option<FileReadResult> {
        self.files.take_result()
    }
    pub fn read_file_owned(
        &mut self,
        path: cate_protocol::file_rpc::FilePath,
        max_bytes: u32,
    ) -> Result<FileReadId, FileConnectionIssue> {
        self.files.read_owned(path, max_bytes)
    }
    pub(crate) fn read_worktree_file_owned(
        &mut self,
        checkout: cate_protocol::repository_rpc::WorktreeRepositorySelection,
        path: cate_protocol::file_rpc::FilePath,
        max_bytes: u32,
    ) -> Result<FileReadId, FileConnectionIssue> {
        self.files.read_worktree_owned(checkout, path, max_bytes)
    }
    pub(crate) fn read_handoff_file_owned(
        &mut self,
        proof: cate_protocol::file_rpc::FileHandoff,
        max_bytes: u32,
    ) -> Result<FileReadId, FileConnectionIssue> {
        self.files.read_handoff_owned(proof, max_bytes)
    }
    pub(crate) fn read_repository_sides_owned(
        &mut self,
        checkout: Option<cate_protocol::repository_rpc::WorktreeRepositorySelection>,
        diff: cate_protocol::repository_rpc::DiffRequest,
    ) -> Result<FileReadId, FileConnectionIssue> {
        self.files.read_repository_sides_owned(checkout, diff)
    }
    pub(crate) fn read_file_owned_with_source(
        &mut self,
        path: cate_protocol::file_rpc::FilePath,
        max_bytes: u32,
        observed: Option<cate_protocol::file_rpc::FileSourcePage>,
    ) -> Result<FileReadId, FileConnectionIssue> {
        self.files.read_owned_with_source(path, max_bytes, observed)
    }
    pub fn take_file_result_for(&mut self, id: FileReadId) -> Option<FileReadResult> {
        self.files.take_result_for(id)
    }
    pub fn cancel_file_read(&mut self, id: FileReadId) -> bool {
        let cancelled = self.files.cancel_read(id);
        let owned = self
            .file_sink
            .as_ref()
            .is_some_and(|(owner, _)| *owner == id);
        if owned {
            self.file_sink = None;
        }
        self.clear_retired_file_download();
        cancelled || owned
    }
    pub fn cancel_file(&mut self) -> bool {
        let cancelled = self.files.cancel();
        if cancelled {
            self.file_sink = None;
        }
        self.clear_retired_file_download();
        cancelled
    }
    fn clear_retired_file_download(&mut self) {
        if self
            .file_download
            .as_ref()
            .is_some_and(|(fetch, _)| !self.files.is_bulk_fetch_current(fetch))
        {
            self.file_download = None;
        }
    }
    /// Enable ephemeral presence on this same control connection. No native
    /// work starts here; drive `step` to obtain a validated initial snapshot.
    pub fn enable_presence(&mut self) -> Result<bool, DocumentTransportError> {
        if self.presence.is_some() {
            return Ok(false);
        }
        let mut presence = PresenceConnection::default();
        if self.generation.is_some() {
            self.presence_generation = Some(presence.attach()?);
        }
        self.presence = Some(presence);
        Ok(true)
    }
    pub fn presence(&self) -> Option<&PresenceConnection> {
        self.presence.as_ref()
    }

    /// Start or resume the bookmark feed when the shell needs browser data.
    pub fn enable_bookmarks(&mut self) -> bool {
        if let Some(bookmarks) = &mut self.bookmarks {
            return bookmarks.resume_feed();
        }
        let mut bookmarks = BookmarkConnection::default();
        if self.generation.is_some() {
            bookmarks.attach();
        }
        self.bookmarks = Some(bookmarks);
        true
    }

    pub fn pause_bookmark_feed(&mut self) {
        if let Some(bookmarks) = &mut self.bookmarks {
            bookmarks.pause_feed();
        }
    }

    pub fn bookmarks(&self) -> Option<&BookmarkConnection> {
        self.bookmarks.as_ref()
    }

    pub fn submit_bookmark_change(&mut self, change: BookmarkChange) -> bool {
        self.bookmarks
            .as_mut()
            .is_some_and(|bookmarks| bookmarks.submit(change))
    }

    pub fn take_bookmark_change_result(&mut self) -> Option<Result<(), BookmarkFailure>> {
        self.bookmarks.as_mut()?.take_change_result()
    }

    pub fn retry_bookmark_feed(&mut self) -> bool {
        self.bookmarks
            .as_mut()
            .is_some_and(BookmarkConnection::retry_feed)
    }

    /// Open Settings → Passwords: list the runtime's saved logins.
    pub fn open_saved_passwords(&mut self) {
        if self.saved_passwords.is_some() {
            return;
        }
        let mut saved = SavedPasswords::default();
        if self.generation.is_some() {
            saved.attach();
        }
        self.saved_passwords = Some(saved);
    }

    /// Close the page. A late reply to its last request is dropped.
    pub fn close_saved_passwords(&mut self) {
        self.saved_passwords = None;
    }

    pub fn saved_passwords(&self) -> Option<&SavedPasswords> {
        self.saved_passwords.as_ref()
    }

    pub fn saved_passwords_mut(&mut self) -> Option<&mut SavedPasswords> {
        self.saved_passwords.as_mut()
    }

    pub fn watch_browser_downloads(&mut self) -> bool {
        self.browser_downloads.start_watch()
    }

    pub fn stop_watching_browser_downloads(&mut self) {
        self.browser_downloads.stop_watch();
    }

    pub fn refresh_browser_downloads(&mut self) -> bool {
        self.browser_downloads.refresh()
    }

    pub fn browser_downloads(&self) -> Option<Result<&[BrowserDownload], &BrowserDataFailure>> {
        self.browser_downloads.entries()
    }

    pub fn open_browser_download(&mut self, id: &str) -> bool {
        self.browser_downloads.open(id)
    }

    pub fn take_browser_download(
        &mut self,
    ) -> Option<Result<BrowserDownloadPayload, BrowserDataFailure>> {
        self.browser_downloads.take_payload()
    }

    /// Watch the latest byte counts for the active browser transfer. A
    /// value of None marks an idle transfer channel. Save and publication
    /// results are delivered separately after verification and finalization.
    pub fn subscribe_browser_download_progress(
        &self,
    ) -> watch::Receiver<Option<BrowserDownloadProgress>> {
        self.browser_progress.subscribe()
    }

    fn begin_browser_download_progress(
        &self,
        kind: BrowserDownloadTransferKind,
        total_bytes: u64,
    ) -> impl FnMut(u64) + Send + 'static {
        self.browser_progress
            .send_replace(Some(BrowserDownloadProgress {
                kind,
                transferred_bytes: 0,
                total_bytes,
            }));
        let sender = self.browser_progress.clone();
        move |transferred_bytes| {
            sender.send_modify(|state| {
                if let Some(state) = state {
                    state.transferred_bytes = transferred_bytes;
                }
            });
        }
    }

    pub fn save_browser_download_to(&mut self, id: &str, destination: PathBuf) -> bool {
        if self.browser_save.is_some() || !self.browser_downloads.open_file(id) {
            return false;
        }
        self.browser_save = Some(Box::new(BrowserSave::Opening(destination)));
        true
    }

    /// Cancel an opening or transferring download before commit or local
    /// publication begins. The workspace session remains attached.
    pub fn cancel_browser_download_transfer(&mut self) -> bool {
        if matches!(self.browser_save.as_deref(),
            Some(BrowserSave::Receiving(publishing)) if publishing.load(Ordering::Acquire))
            || !self.browser_downloads.cancel_transfer()
        {
            return false;
        }

        self.browser_transfer = None;
        self.browser_progress
            .send_if_modified(|state| state.take().is_some());
        self.browser_upload_file = None;
        if matches!(
            self.browser_save.as_deref(),
            Some(BrowserSave::Opening(_) | BrowserSave::Receiving(_)),
        ) {
            self.browser_downloads.take_payload();
            if let Some(save) = self.browser_save.as_deref_mut() {
                *save = BrowserSave::Finished(Err(BrowserDownloadSaveError::Cancelled));
            }
        }
        true
    }

    pub fn take_browser_download_save(&mut self) -> Option<Result<(), BrowserDownloadSaveError>> {
        if matches!(self.browser_save.as_deref(), Some(BrowserSave::Finished(_)))
            && let Some(save) = self.browser_save.take()
            && let BrowserSave::Finished(result) = *save
        {
            return Some(result);
        }
        None
    }

    fn finish_browser_save_request(&mut self) {
        if let Some(BrowserSave::Opening(_)) = self.browser_save.as_deref()
            && let Some(Err(error)) = self.browser_downloads.take_payload()
        {
            self.browser_save = Some(Box::new(BrowserSave::Finished(Err(
                BrowserDownloadSaveError::Request(error),
            ))));
        }
    }

    pub fn remove_browser_download(&mut self, id: &str) -> bool {
        self.browser_downloads.remove(id)
    }

    pub fn take_browser_download_removal(&mut self) -> Option<Result<(), BrowserDataFailure>> {
        self.browser_downloads.take_removal()
    }

    pub fn publish_browser_download(
        &mut self,
        url: String,
        filename: String,
        bytes: Vec<u8>,
    ) -> bool {
        self.browser_downloads.publish(url, filename, bytes)
    }

    pub fn browser_download_origin(&self, panel: &PanelId, tab: u64) -> Option<DownloadOrigin> {
        self.browser_page_target(panel, tab)
    }

    pub fn browser_page_target(&self, panel: &PanelId, tab: u64) -> Option<BrowserPageTarget> {
        if self.core.state() != cate_client::DocumentConnectionState::Live {
            return None;
        }
        BrowserPageTarget::capture(self.core.projection()?.confirmed(), panel, tab)
    }

    pub fn submit_browser_page_driver_command(&mut self, command: PageDriverCommand) -> bool {
        let target = match &command {
            PageDriverCommand::Claim(target) => target,
            PageDriverCommand::RecordVisit(visit) => &visit.lease.target,
            PageDriverCommand::ReportTitle(report) => &report.lease.target,
            PageDriverCommand::Release(_) => return self.browser_page_driver.submit(command),
        };
        if self.browser_page_target(&target.panel, target.tab).as_ref() != Some(target) {
            return false;
        }
        self.browser_page_driver.submit(command)
    }

    /// Declare the Browser tabs this client renders, so the runtime routes
    /// `cate browser` page operations for them here.
    pub fn declare_driven_browser_pages(&mut self, pages: DrivenPages) -> bool {
        self.browser_page_operations.declare(pages)
    }

    pub fn take_browser_page_operation(&mut self) -> Option<PageOperation> {
        self.browser_page_operations.take_operation()
    }

    pub fn report_browser_page_operation(
        &mut self,
        id: u64,
        outcome: PageOperationOutcome,
    ) -> bool {
        self.browser_page_operations.report(id, outcome)
    }

    pub fn report_browser_page_result(
        &mut self,
        id: u64,
        result: cate_protocol::browser_data_rpc::PageOperationResult,
    ) -> bool {
        self.browser_page_operations.report_result(id, result)
    }

    pub fn take_browser_page_driver_result(
        &mut self,
    ) -> Option<Result<PageDriverResult, BrowserDataFailure>> {
        self.browser_page_driver.take_result()
    }

    pub fn report_browser_page_title(
        &mut self,
        lease: &PageDriverLease,
        title: Option<String>,
    ) -> Result<LocalEditId, DocumentConnectionIssue> {
        let target = &lease.target;
        if !lease.valid()
            || self.browser_page_target(&target.panel, target.tab).as_ref() != Some(target)
        {
            return Err(DocumentConnectionIssue::NotReady);
        }
        self.submit(Batch {
            operations: vec![Operation::EditBrowser {
                id: target.panel.clone(),
                operation: lease.title_operation(title),
            }],
            discard: Default::default(),
        })
    }

    pub fn publish_browser_download_file(
        &mut self,
        source: BrowserDownloadFile,
    ) -> Result<(), BrowserDownloadFile> {
        let draft = &source.manifest;
        if !self.browser_downloads.publish_file_with_lease(
            draft.url.clone(),
            draft.filename.clone(),
            draft.length,
            draft.sha256,
            draft.lease.clone(),
        ) {
            return Err(source);
        }
        self.browser_upload_file = Some(source.file);
        Ok(())
    }

    pub fn take_browser_download_publication(
        &mut self,
    ) -> Option<Result<BrowserDownload, BrowserDataFailure>> {
        self.browser_downloads.take_publication()
    }

    pub fn query_browser_history(&mut self, query: HistoryQuery) -> bool {
        self.browser_history.query(query)
    }

    pub fn stop_browser_history_query(&mut self) {
        self.browser_history.stop_query();
    }

    pub fn browser_history(&self) -> &HistoryConnection {
        &self.browser_history
    }

    pub fn submit_browser_history_change(&mut self, change: HistoryChange) -> bool {
        self.browser_history.submit(change)
    }

    pub fn take_browser_history_result(&mut self) -> Option<Result<(), BrowserDataFailure>> {
        self.browser_history.take_mutation_result()
    }

    pub fn publish_presence(
        &mut self,
        view: PresenceView,
        active: bool,
    ) -> Result<(), DocumentTransportError> {
        self.presence
            .as_mut()
            .ok_or(PresenceConnectionIssue::NotEnabled)?
            .publish(view, active)?;
        Ok(())
    }
    pub fn presence_activity_age_ms(&self, connection: u64) -> Option<u64> {
        let elapsed = self.presence_observed?.elapsed().as_millis();
        self.presence
            .as_ref()?
            .projection()
            .activity_age_ms(connection, u64::try_from(elapsed).unwrap_or(u64::MAX))
    }
    pub fn synchronized(&self) -> bool {
        self.trust.as_ref().is_none_or(|trust| {
            trust.resolved()
                && self.core.projection().zip(trust.snapshot()).is_some_and(
                    |(document, snapshot)| document.confirmed().epoch == snapshot.cursor.epoch,
                )
        }) && self.core.state() == cate_client::DocumentConnectionState::Live
            && self.presence.as_ref().is_none_or(|presence| {
                presence.state() == PresenceConnectionState::Live
                    && self
                        .core
                        .projection()
                        .zip(presence.projection().cursor())
                        .is_some_and(|(document, cursor)| {
                            document.confirmed().epoch == cursor.epoch
                        })
            })
    }
    /// Metadata from this live negotiated transport, not a cached assumption
    /// about the selected executable. Lost connections expose no current peer.
    pub fn peer_version(&self) -> Option<&VersionInfo> {
        self.control.as_ref().map(|control| &control.version)
    }

    /// Open a dedicated connection to a loopback port on this workspace's runtime.
    pub async fn open_loopback_tunnel(
        &mut self,
        port: NonZeroU16,
    ) -> Result<WorkspaceTunnel, DocumentTransportError> {
        Ok(self.prepare_loopback_tunnel(port).await?.connect().await?)
    }

    /// Issue a one-use opening, releasing the session before resource I/O.
    pub async fn prepare_loopback_tunnel(
        &mut self,
        port: NonZeroU16,
    ) -> Result<WorkspaceTunnelOpening, DocumentTransportError> {
        let unavailable = || {
            io::Error::new(
                io::ErrorKind::NotConnected,
                "workspace tunnel is unavailable",
            )
        };
        let control = self
            .control
            .as_ref()
            .filter(|control| {
                self.core.state() == cate_client::DocumentConnectionState::Live
                    && control.compatibility == Compatibility::Compatible
            })
            .ok_or_else(unavailable)?;
        let lifetime = control.tunnel_lifetime();
        let endpoint = self.resources.clone().ok_or_else(unavailable)?;
        let declaration = self.declaration.clone().ok_or_else(unavailable)?;
        let ticket = self
            .runtime_request::<tunnel_rpc::Open>(&tunnel_rpc::OpenTunnel { port })
            .await?;
        Ok(WorkspaceTunnelOpening::new(
            endpoint,
            declaration,
            ticket,
            lifetime,
        ))
    }

    /// Dispatch one pending review request on this workspace's admitted connection.
    pub async fn step_repository_review(
        &mut self,
        review: &mut cate_client::RepositoryReview,
    ) -> Result<bool, DocumentTransportError> {
        self.step_repository_review_in(review, None, false).await
    }

    pub(crate) async fn step_repository_review_in(
        &mut self,
        review: &mut cate_client::RepositoryReview,
        checkout: Option<&cate_protocol::repository_rpc::WorktreeRepositorySelection>,
        ignore_whitespace: bool,
    ) -> Result<bool, DocumentTransportError> {
        use cate_client::{RepositoryReviewRequest, ReviewRequestId};
        use cate_protocol::repository_rpc::{
            ChangeArea, ChangedFile, ChangedFileList, ChangedFiles, Comparison, Diff,
            FilteredChangedFiles, WorktreeChangedFiles, WorktreeCommitChanges,
            WorktreeCommitRequest, WorktreeComparisonRequest, WorktreeDiff, WorktreeDiffRequest,
            WorktreeStatus,
        };

        struct Pending<'a> {
            review: &'a mut cate_client::RepositoryReview,
            id: ReviewRequestId,
        }
        impl Drop for Pending<'_> {
            fn drop(&mut self) {
                self.review.interrupt_request(self.id);
            }
        }

        let Some(request) = review.take_request() else {
            return Ok(false);
        };
        let id = match &request {
            RepositoryReviewRequest::ChangedFiles { id, .. }
            | RepositoryReviewRequest::Diff { id, .. } => *id,
        };
        let pending = Pending { review, id };
        let result = async {
            let accepted = match request {
                RepositoryReviewRequest::ChangedFiles { comparison, .. } => {
                    let files = if let Some(checkout) = checkout {
                        match comparison {
                            Comparison::Commit { id } => {
                                self.runtime_request::<WorktreeCommitChanges>(
                                    &WorktreeCommitRequest {
                                        checkout: checkout.clone(),
                                        id,
                                        old: None,
                                        ignore_whitespace,
                                    },
                                )
                                .await?
                            }
                            Comparison::Staged | Comparison::Working => {
                                let area = if comparison == Comparison::Staged {
                                    ChangeArea::Staged
                                } else {
                                    ChangeArea::Working
                                };
                                if ignore_whitespace {
                                    self.runtime_request::<WorktreeChangedFiles>(
                                        &WorktreeComparisonRequest {
                                            checkout: checkout.clone(),
                                            area,
                                        },
                                    )
                                    .await?
                                } else {
                                    let status =
                                        self.runtime_request::<WorktreeStatus>(checkout).await?;
                                    let files = status
                                        .changes
                                        .into_iter()
                                        .filter(|row| row.area == area)
                                        .map(|row| ChangedFile {
                                            path: row.path,
                                            previous_path: row.previous_path,
                                            kind: row.kind,
                                        })
                                        .collect();
                                    ChangedFileList {
                                        files,
                                        truncated: status.truncated,
                                        counts: Vec::new(),
                                    }
                                }
                            }
                            Comparison::Commits { old, new } => {
                                self.runtime_request::<WorktreeCommitChanges>(
                                    &WorktreeCommitRequest {
                                        checkout: checkout.clone(),
                                        id: new,
                                        old: Some(old),
                                        ignore_whitespace,
                                    },
                                )
                                .await?
                            }
                        }
                    } else if ignore_whitespace {
                        self.runtime_request::<FilteredChangedFiles>(&comparison)
                            .await?
                    } else {
                        self.runtime_request::<ChangedFiles>(&comparison).await?
                    };
                    pending.review.complete_changed_files(id, files)
                }
                RepositoryReviewRequest::Diff { request, .. } => {
                    let diff = if let Some(checkout) = checkout {
                        self.runtime_request::<WorktreeDiff>(&WorktreeDiffRequest {
                            checkout: checkout.clone(),
                            diff: request,
                        })
                        .await?
                    } else {
                        self.runtime_request::<Diff>(&request).await?
                    };
                    pending.review.complete_diff(id, diff)
                }
            };
            Ok(accepted)
        }
        .await;
        if result.is_err() {
            pending.review.request_failed(id);
        }
        result
    }

    /// For repository changes, which must not hold this session up.
    pub(crate) fn repository_requests(&self) -> RepositoryRequests {
        self.repository_lane.requests()
    }

    pub(crate) async fn runtime_request<M: RpcMethod>(
        &mut self,
        params: &M::Params,
    ) -> Result<M::Output, DocumentTransportError> {
        self.cancel_abandoned_runtime_poll()?;
        let receive = self.queue_runtime_request::<M>(params)?;
        self.receive_runtime_reply::<M>(receive).await
    }

    /// Asks a runtime whose connection may be dead without this client knowing
    /// (after sleep or a network change) for any answer. Silence fails the
    /// connection at its next step after [`ALIVE`].
    pub(crate) fn check_alive(&mut self) -> Result<(), DocumentTransportError> {
        if self.control.is_none() || self.alive_by.is_some() {
            return Ok(());
        }
        let id = self
            .next_alive_check
            .checked_add(1)
            .ok_or_else(|| io::Error::other("connection check IDs exhausted"))?;
        let message = cate_protocol::runtime_rpc::LifetimePolicy::request(id, &())
            .map_err(io::Error::other)?;
        self.queue_control(RequestOwner::Alive, message)?;
        self.next_alive_check = id;
        self.alive_by = Some(Instant::now() + ALIVE);
        self.changed();
        Ok(())
    }

    async fn receive_runtime_reply<M: RpcMethod>(
        &mut self,
        mut receive: tokio::sync::oneshot::Receiver<Reply>,
    ) -> Result<M::Output, DocumentTransportError> {
        let reply = loop {
            tokio::select! {
                biased;
                reply = &mut receive => break reply.map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "runtime update reply retired"))?,
                step = self.step() => { step?; }
            }
        };
        match reply {
            Reply::Ok(value) => Ok(M::decode_output(value).map_err(io::Error::other)?),
            Reply::Error(error) => Err(DocumentConnectionIssue::Remote(error).into()),
        }
    }

    fn queue_runtime_request<M: RpcMethod>(
        &mut self,
        params: &M::Params,
    ) -> Result<tokio::sync::oneshot::Receiver<Reply>, DocumentTransportError> {
        if self.control.is_none() || self.runtime_reply.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "runtime update connection is unavailable or busy",
            )
            .into());
        }
        let id = self
            .next_runtime_rpc
            .checked_add(1)
            .ok_or_else(|| io::Error::other("runtime update RPC IDs exhausted"))?;
        let message = M::request(id, params).map_err(io::Error::other)?;
        self.queue_control(RequestOwner::RuntimeUpdate, message)?;
        let (send, receive) = tokio::sync::oneshot::channel();
        self.next_runtime_rpc = id;
        self.runtime_reply = Some(RuntimeWaiter {
            reply: send,
            prepares_file_import: M::SPEC.name == cate_protocol::file_rpc::IMPORT_PREPARE,
            cancel_on_drop: matches!(
                M::SPEC.name,
                cate_protocol::runtime_rpc::POLL_LIFETIME_POLICY
                    | cate_protocol::browser_data_rpc::PREPARE_FILE_UPLOAD
                    | cate_protocol::runtime_rpc::POLL_POWER_STATUS
                    | cate_protocol::agent_rpc::POLL_ACTIVITY
                    | cate_protocol::agent_rpc::POLL_PROMPTS
                    | cate_protocol::agent_rpc::POLL_CONVERSATION
                    | cate_protocol::notification_rpc::POLL
                    | cate_protocol::repository_rpc::WATCH
                    | cate_protocol::repository_rpc::WORKTREE_WATCH
                    | cate_protocol::repository_rpc::WORKTREE_STATUS
                    | cate_protocol::repository_rpc::WORKTREE_SUMMARY
                    | cate_protocol::repository_rpc::WORKTREE_DIFF
                    | cate_protocol::repository_rpc::APPLY_COMMAND
                    | cate_protocol::repository_rpc::WORKTREES
                    | cate_protocol::repository_rpc::STATUS
                    | cate_protocol::repository_rpc::HISTORY
                    | cate_protocol::repository_rpc::WORKTREE_HISTORY
                    | cate_protocol::repository_rpc::BRANCHES
                    | cate_protocol::repository_rpc::WORKTREE_BRANCHES
                    | cate_protocol::repository_rpc::BRANCH_COMPARISON
                    | cate_protocol::repository_rpc::WORKTREE_BRANCH_COMPARISON
                    | cate_protocol::repository_rpc::CHANGED_FILES
                    | cate_protocol::repository_rpc::FILTERED_CHANGED_FILES
                    | cate_protocol::repository_rpc::WORKTREE_CHANGED_FILES
                    | cate_protocol::repository_rpc::WORKTREE_COMMIT_CHANGES
                    | cate_protocol::repository_rpc::COMBINED_STATUS
                    | cate_protocol::repository_rpc::COMBINED_DIFF
                    | cate_protocol::repository_rpc::PREPARE_COMMIT
                    | cate_protocol::repository_rpc::DIFF
                    | tunnel_rpc::OPEN
            ),
        });
        Ok(receive)
    }

    fn cancel_abandoned_runtime_poll(&mut self) -> Result<(), DocumentTransportError> {
        if self
            .runtime_reply
            .as_ref()
            .is_some_and(|waiter| waiter.cancel_on_drop && waiter.reply.is_closed())
        {
            self.runtime_reply.take();
            self.queue_control(
                RequestOwner::RuntimeUpdate,
                Message::Cancel {
                    id: self.next_runtime_rpc,
                },
            )?;
        }
        Ok(())
    }
    /// Arranges the document's windows in this session; one with recovery
    /// storage does so by itself, from what it saved.
    pub fn arrange_windows(&mut self, saved: cate_client::WindowDocks) {
        self.core.arrange_windows(saved);
    }
    /// Does an edit that only changes how this client arranges a window.
    /// False when the edit is one for the document.
    pub fn edit_window(&mut self, operation: &cate_model::Operation) -> bool {
        let edited = self.core.edit_window(operation);
        if edited {
            self.changed();
        }
        edited
    }
    pub fn submit(&mut self, batch: Batch) -> Result<LocalEditId, DocumentConnectionIssue> {
        let id = self.core.submit(batch)?;
        self.changed();
        Ok(id)
    }
    /// Submits an edit that shows only once the runtime accepted it.
    pub fn submit_held(&mut self, batch: Batch) -> Result<LocalEditId, DocumentConnectionIssue> {
        let id = self.core.submit_held(batch)?;
        self.changed();
        Ok(id)
    }
    /// The programs and unsaved files that removing exactly `panels` would end.
    pub async fn prepare_close(
        &mut self,
        panels: Vec<cate_model::PanelId>,
    ) -> Result<Vec<cate_protocol::CloseBlocker>, DocumentTransportError> {
        match self
            .runtime_request::<cate_protocol::document_rpc::PrepareClose>(
                &cate_protocol::ClosePreparation { panels },
            )
            .await?
        {
            cate_protocol::DocumentRpcResult::Value(blockers) => Ok(blockers),
            cate_protocol::DocumentRpcResult::Rejected(error) => {
                Err(DocumentConnectionIssue::Domain(error).into())
            }
            cate_protocol::DocumentRpcResult::Bulk(_) => {
                Err(io::Error::other("a close preparation is never bulk").into())
            }
        }
    }
    pub fn submit_layout_history(
        &mut self,
        direction: LayoutHistoryDirection,
    ) -> Result<LocalEditId, DocumentConnectionIssue> {
        let id = self.core.submit_layout_history(direction)?;
        self.changed();
        Ok(id)
    }
    /// Returns the exact local inverse retired because its saved terminal expired.
    pub fn take_expired_layout_edit(&mut self) -> Option<LocalEditId> {
        self.core.take_expired_layout_edit()
    }
    pub fn withdraw(&mut self, id: LocalEditId) -> Result<(), DocumentConnectionIssue> {
        self.core.withdraw(id)?;
        self.changed();
        Ok(())
    }
    pub fn resynchronize(&mut self) -> Result<(), DocumentConnectionIssue> {
        self.core.resynchronize()?;
        self.bulk = None;
        self.upload = None;
        Ok(())
    }
    fn changed(&mut self) {
        if let Some(recovery) = &mut self.recovery {
            recovery.changed();
        }
    }
    async fn persist_once(&mut self) -> Result<bool, DocumentTransportError> {
        match &mut self.recovery {
            Some(recovery) => Ok(recovery.persist_once(&self.core).await?),
            None => Ok(false),
        }
    }
    fn queue_control(
        &mut self,
        owner: RequestOwner,
        message: Message,
    ) -> Result<(), DocumentTransportError> {
        if let Message::Cancel { id } = &message
            && let Some(index) = self.deferred.iter().position(|(queued, m)| {
                *queued == owner && matches!(m,Message::Request{id:logical,..}if logical==id)
            })
        {
            self.deferred.remove(index);
            return Ok(());
        }
        if matches!(message, Message::Request { .. })
            && (!self.deferred.is_empty() || self.requests.available() == 0)
        {
            if self.outbound.len() + self.deferred.len() >= MAX_OUTBOUND {
                return Err(io::Error::other("control effect capacity exceeded").into());
            }
            self.deferred.push_back((owner, message));
            return Ok(());
        }
        if let Some(message) = self.requests.outbound(owner, message)? {
            if let Message::Cancel { id } = &message {
                self.deadlines.remove(id);
                if let Some(index) = self
                    .outbound
                    .iter()
                    .position(|m| matches!(m,Message::Request{id:wire,..}if wire==id))
                {
                    self.outbound.remove(index);
                    return Ok(());
                }
                if self.outbound.len() + self.deferred.len() >= MAX_OUTBOUND {
                    return Err(io::Error::other("control effect capacity exceeded").into());
                }
                self.outbound.push_front(message);
                return Ok(());
            }
            if self.outbound.len() + self.deferred.len() >= MAX_OUTBOUND {
                return Err(io::Error::other("control effect capacity exceeded").into());
            }
            self.outbound.push_back(message);
        }
        Ok(())
    }
    fn promote_deferred(&mut self) -> Result<(), DocumentTransportError> {
        while self.requests.available() > 0 {
            let Some((owner, message)) = self.deferred.pop_front() else {
                break;
            };
            if let Some(message) = self.requests.outbound(owner, message)? {
                self.outbound.push_back(message);
            }
        }
        Ok(())
    }
    /// Queues every Files view's requests, then retires released views
    /// whose listing and search closed.
    fn queue_files_lanes(&mut self) -> Result<(), DocumentTransportError> {
        let mut queued = Vec::new();
        // The runtime replaces the previous text publication on each capture.
        // Wait for its download and release before a different view captures.
        let mut capture_available = !self.files_lanes.editor_capture_in_flight();
        for (view, lane) in self.files_lanes.lanes_mut() {
            for effect in lane.directories.take_requests()? {
                if Some(effect.connection) != lane.directory_generation {
                    return Err(io::Error::other("directory generation mismatch").into());
                }
                queued.push((RequestOwner::Directories(view), effect.message));
            }
            for effect in lane.search.take_requests()? {
                if Some(effect.connection) != lane.search_generation {
                    return Err(io::Error::other("workspace search generation mismatch").into());
                }
                queued.push((RequestOwner::WorkspaceSearch(view), effect.message));
            }
            if let Some(message) = lane.editor_watch.take_request() {
                queued.push((RequestOwner::EditorWatch(view), message));
            }
            if let Some(message) = lane.path_watch.take_request() {
                queued.push((RequestOwner::FilePathWatch(view), message));
            }
            if let Some(message) = lane
                .editor
                .take_request_with_capture_slot(capture_available)
            {
                capture_available &= !lane.editor.capture_in_flight();
                queued.push((RequestOwner::Editor(view), message));
            }
        }
        for (owner, message) in queued {
            self.queue_control(owner, message)?;
        }
        self.files_lanes.prune();
        Ok(())
    }
    fn next_deadline(&self) -> Option<Instant> {
        self.deadlines
            .values()
            .copied()
            .chain(self.writing)
            .chain(self.alive_by)
            .min()
    }
    fn expire(
        &mut self,
        generation: DocumentConnectionId,
    ) -> Result<DocumentTransportProgress, DocumentTransportError> {
        let now = Instant::now();
        // A session nobody drove for a while has not tried its write yet: it
        // only fails once the write does not go through now.
        if self.writing.is_some_and(|at| at <= now)
            && let Some(control) = self.control.as_mut()
        {
            let flush = std::pin::pin!(control.write.flush());
            let mut context = std::task::Context::from_waker(std::task::Waker::noop());
            if let std::task::Poll::Ready(flushed) = flush.poll(&mut context) {
                flushed?;
                self.writing = None;
            }
        }
        if self.writing.is_some_and(|at| at <= now) {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "document write deadline").into());
        }
        if self.alive_by.is_some_and(|at| at <= now) {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "The workspace runtime stopped answering",
            )
            .into());
        }
        let expired: Vec<_> = self
            .deadlines
            .iter()
            .filter_map(|(id, at)| (*at <= now).then_some(*id))
            .collect();
        let mut progress = DocumentTransportProgress::FileDeadline;
        for id in expired {
            self.deadlines.remove(&id);
            let origin = self.requests.expire(id)?;
            match origin.owner {
                RequestOwner::Document => {
                    self.core.request_expired(generation, origin.id);
                    progress = DocumentTransportProgress::Deadline;
                }
                // Its own, longer deadline decides.
                RequestOwner::Alive => {}
                RequestOwner::RuntimeUpdate => {
                    self.runtime_reply.take();
                    self.awaiting_shutdown_commit = false;
                }
                RequestOwner::Presence => {
                    progress = DocumentTransportProgress::Deadline;
                    self.presence
                        .as_mut()
                        .expect("presence request owner")
                        .request_expired(
                            self.presence_generation.expect("presence attachment"),
                            origin.id,
                        );
                }
                RequestOwner::Bookmarks => {
                    self.bookmarks
                        .as_mut()
                        .expect("bookmark request owner")
                        .request_expired(origin.id);
                    if progress != DocumentTransportProgress::Deadline {
                        progress = DocumentTransportProgress::BookmarksDeadline;
                    }
                }
                RequestOwner::BrowserHistory => {
                    self.browser_history.request_expired(origin.id);
                    if progress != DocumentTransportProgress::Deadline {
                        progress = DocumentTransportProgress::BrowserHistoryDeadline;
                    }
                }
                RequestOwner::BrowserPageOperations => {
                    self.browser_page_operations.request_expired(origin.id);
                }
                RequestOwner::BrowserPageDriver => {
                    self.browser_page_driver.request_expired(origin.id);
                    if progress != DocumentTransportProgress::Deadline {
                        progress = DocumentTransportProgress::BrowserPageDriverDeadline;
                    }
                }
                RequestOwner::BrowserDownloads => {
                    self.browser_downloads.request_expired(origin.id);
                    self.finish_browser_save_request();
                    if progress != DocumentTransportProgress::Deadline {
                        progress = DocumentTransportProgress::BrowserDownloadsDeadline;
                    }
                }
                RequestOwner::Trust => {
                    self.trust
                        .as_mut()
                        .expect("trust request owner")
                        .request_expired(
                            self.trust_generation.expect("trust attachment"),
                            origin.id,
                        )?;
                    if progress != DocumentTransportProgress::Deadline {
                        progress = DocumentTransportProgress::TrustDeadline;
                    }
                }
                RequestOwner::Directories(view) => {
                    if let Some(lane) = self.files_lanes.routed(view)
                        && let Some(attachment) = lane.directory_generation
                    {
                        lane.directories.request_expired(attachment, origin.id)?;
                    }
                    if progress != DocumentTransportProgress::Deadline {
                        progress = DocumentTransportProgress::DirectoryDeadline;
                    }
                }
                RequestOwner::WorkspaceSearch(view) => {
                    if let Some(lane) = self.files_lanes.routed(view)
                        && let Some(attachment) = lane.search_generation
                    {
                        lane.search.request_expired(attachment, origin.id)?;
                    }
                    if progress != DocumentTransportProgress::Deadline {
                        progress = DocumentTransportProgress::WorkspaceSearchDeadline;
                    }
                }
                RequestOwner::Terminals => {
                    self.terminals.request_expired(
                        self.terminal_generation.expect("terminal attachment"),
                        origin.id,
                    )?;
                    if progress != DocumentTransportProgress::Deadline {
                        progress = DocumentTransportProgress::TerminalDeadline;
                    }
                }
                RequestOwner::Sessions => {
                    self.sessions.request_expired(
                        self.session_generation.expect("session attachment"),
                        origin.id,
                    )?;
                    if progress != DocumentTransportProgress::Deadline {
                        progress = DocumentTransportProgress::SessionDeadline;
                    }
                }
                RequestOwner::Screens => {
                    self.screens.request_expired(
                        self.screen_generation.expect("screen attachment"),
                        origin.id,
                    )?;
                    if progress != DocumentTransportProgress::Deadline {
                        progress = DocumentTransportProgress::ScreenDeadline;
                    }
                }
                RequestOwner::TerminalSearch => {
                    self.search.request_expired(
                        self.search_generation.expect("search attachment"),
                        origin.id,
                    )?;
                    if progress != DocumentTransportProgress::Deadline {
                        progress = DocumentTransportProgress::TerminalSearchDeadline;
                    }
                }
                RequestOwner::TerminalText => self
                    .text
                    .request_expired(self.text_generation.expect("text attachment"), origin.id)?,
                RequestOwner::EditorWatch(view) => {
                    if let Some(lane) = self.files_lanes.routed(view) {
                        lane.editor_watch.request_expired(origin.id);
                    }
                    if progress != DocumentTransportProgress::Deadline {
                        progress = DocumentTransportProgress::EditorDeadline;
                    }
                }
                RequestOwner::Editor(view) => {
                    if let Some(lane) = self.files_lanes.routed(view) {
                        lane.editor.request_expired(origin.id);
                    }
                    if progress != DocumentTransportProgress::Deadline {
                        progress = DocumentTransportProgress::EditorDeadline;
                    }
                }
                RequestOwner::Files => self
                    .files
                    .request_expired(self.file_generation.expect("file attachment"), origin.id)?,
                RequestOwner::FilePathWatch(view) => {
                    if let Some(lane) = self.files_lanes.routed(view) {
                        lane.path_watch.expire(origin.id);
                    }
                }
                RequestOwner::WorkspacePower => self.power_requests.expire(origin.id),
                RequestOwner::WorkspaceLifetime => self.lifetime_requests.expire(origin.id),
                RequestOwner::WorkspaceSettings => {
                    self.workspace_settings_requests.expire(origin.id)
                }
                RequestOwner::SavedPasswords => {
                    if let Some(saved) = &mut self.saved_passwords {
                        saved.request_expired(origin.id);
                    }
                }
                RequestOwner::SkillCatalog => self.skill_catalog_requests.expire(origin.id),
                RequestOwner::SkillCatalogMutation => {
                    self.skill_catalog_mutations.expire(origin.id)
                }
                RequestOwner::SkillSources => self.skill_source_requests.expire(origin.id),
                RequestOwner::DirectAccess => self.direct_access_requests.expire(origin.id),
                RequestOwner::AgentNotifications => self.agent_notifications.expire(origin.id, now),
                RequestOwner::WorkspaceWarnings => {
                    self.workspace_warnings.expire(origin.id, now.into_std())
                }
                RequestOwner::AgentReview => self.agent_review.expire(origin.id),
                RequestOwner::AgentConversation => self.agent_conversation.expire(origin.id),
                RequestOwner::AgentThreadActivity => self.agent_thread_watches.expire(origin.id),
                RequestOwner::HistoricalUsage => self.historical_usage_requests.expire(origin.id),
                RequestOwner::AgentPrompt => self.agent_prompt.expire(origin.id),
                RequestOwner::AgentLaunch => self.agent_launch_requests.expire(origin.id),
                RequestOwner::GitHub => self.github_requests.expire(origin.id),
                RequestOwner::Repository => self.repository_lane.expire(origin.id),
            }
        }
        Ok(progress)
    }
    async fn checkpoint_progress(
        &mut self,
        generation: DocumentConnectionId,
    ) -> Result<Option<DocumentTransportProgress>, DocumentTransportError> {
        let result = if let Some(at) = self.next_deadline() {
            match tokio::time::timeout_at(at, self.persist_once()).await {
                Ok(result) => result,
                Err(_) => {
                    return Ok(Some(self.expire(generation)?));
                }
            }
        } else {
            self.persist_once().await
        };
        Ok(result?.then_some(DocumentTransportProgress::Checkpointed))
    }
    /// Publish pending recovery changes, including offline edits. Cancellation
    /// retains the single in-progress worker; call again to observe completion.
    /// Storage errors preserve memory/file evidence and stop the writer.
    pub async fn persist(&mut self) -> Result<(), DocumentTransportError> {
        let recovery = self
            .recovery
            .as_mut()
            .ok_or(DocumentRecoveryError::NotConfigured)?;
        while recovery.persist_once(&self.core).await? {}
        Ok(())
    }
    /// Cancellation before negotiation completes leaves the journal offline.
    pub async fn connect(
        &mut self,
        endpoint: &Path,
        declaration: ClientDeclaration,
    ) -> Result<(), DocumentTransportError> {
        self.disconnect();
        let address = LocalAddress::from(endpoint.to_owned());
        let connection = dial_document(&address, declaration.clone(), None).await?;
        self.attach_negotiated(address, declaration, connection)
    }
    pub(crate) fn attach_negotiated(
        &mut self,
        address: LocalAddress,
        declaration: ClientDeclaration,
        connection: NegotiatedConnection<LocalClientStream>,
    ) -> Result<(), DocumentTransportError> {
        self.attach_control(
            &WorkspaceEndpoint::Local(address),
            declaration,
            Control::new(connection, None),
        )
    }
    pub(crate) fn attach_control(
        &mut self,
        endpoint: &WorkspaceEndpoint,
        declaration: ClientDeclaration,
        mut control: Box<Control>,
    ) -> Result<(), DocumentTransportError> {
        if control.compatibility != Compatibility::Compatible {
            return Err(DocumentTransportError::Incompatible(
                control.version.clone(),
            ));
        }
        // Control channels reject binary payloads. The framing layer requires
        // positive limits, so cap binary headers at its minimum before dispatch.
        control.read.restrict_limits(
            FrameLimits::new(cate_protocol::MAX_CONTROL_BYTES, 1)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?,
        )?;
        let generation = self.core.attach()?;
        self.generation = Some(generation);
        if let Some(presence) = &mut self.presence {
            match presence.attach() {
                Ok(attachment) => self.presence_generation = Some(attachment),
                Err(error) => {
                    self.disconnect();
                    return Err(error.into());
                }
            }
        }
        match self.search.attach() {
            Ok(a) => self.search_generation = Some(a),
            Err(e) => {
                self.disconnect();
                return Err(e.into());
            }
        }
        match self.text.attach() {
            Ok(a) => self.text_generation = Some(a),
            Err(e) => {
                self.disconnect();
                return Err(e.into());
            }
        }
        match self.files.attach() {
            Ok(attachment) => self.file_generation = Some(attachment),
            Err(error) => {
                self.disconnect();
                return Err(error.into());
            }
        }
        match self.terminals.attach() {
            Ok(attachment) => self.terminal_generation = Some(attachment),
            Err(error) => {
                self.disconnect();
                return Err(error.into());
            }
        }
        match self.sessions.attach() {
            Ok(attachment) => self.session_generation = Some(attachment),
            Err(error) => {
                self.disconnect();
                return Err(error.into());
            }
        }
        match self.screens.attach() {
            Ok(attachment) => self.screen_generation = Some(attachment),
            Err(error) => {
                self.disconnect();
                return Err(error.into());
            }
        }
        if let Err(issue) = self.files_lanes.attach() {
            self.disconnect();
            return Err(match issue {
                FilesLaneIssue::Directory(issue) => issue.into(),
                FilesLaneIssue::Search(issue) => issue.into(),
            });
        }
        if let Some(trust) = &mut self.trust {
            match trust.attach() {
                Ok(attachment) => self.trust_generation = Some(attachment),
                Err(error) => {
                    self.disconnect();
                    return Err(error.into());
                }
            }
        }
        self.requests = ControlRequests::default();
        self.runtime_reply = None;
        self.repository_lane = Default::default();
        self.file_imports = file_import::FileImports::default();
        self.next_runtime_rpc = 0;
        self.presence_observed = None;
        self.resources = Some(Arc::new(control.take_resource_route(endpoint)));
        self.control = Some(control);
        self.generation = Some(generation);
        if let Some(bookmarks) = &mut self.bookmarks {
            bookmarks.attach();
        }
        if let Some(saved) = &mut self.saved_passwords {
            saved.attach();
        }
        if self.endpoint.as_ref() != Some(endpoint)
            || self.last_device_key.as_deref() != Some(declaration.public_key.as_slice())
        {
            for (_, lane) in self.files_lanes.lanes_mut() {
                lane.editor.clear_history();
                lane.editor.clear_offline();
            }
            if self.endpoint.is_some() {
                self.browser_history.stop_query();
                self.browser_downloads.stop_watch();
            }
            self.last_device_key = Some(declaration.public_key.clone());
        }
        self.browser_history.attach();
        if declaration
            .supported_features()
            .contains(&ClientFeature::PageDriver)
        {
            self.browser_page_driver.attach();
            self.browser_page_operations.attach();
        }
        self.browser_downloads.attach();
        self.endpoint = Some(endpoint.clone());
        self.declaration = Some(declaration);
        Ok(())
    }
    pub fn disconnect(&mut self) {
        self.browser_history.connection_lost();
        self.browser_page_driver.connection_lost();
        self.browser_page_operations.connection_lost();
        self.browser_downloads.connection_lost();
        self.browser_transfer = None;
        self.browser_progress
            .send_if_modified(|state| state.take().is_some());
        self.browser_upload_file = None;
        self.finish_browser_save_request();
        if let Some(BrowserSave::Receiving(publishing)) = self.browser_save.as_deref() {
            self.browser_downloads.take_payload();
            self.browser_save = Some(Box::new(BrowserSave::Finished(Err(
                BrowserDownloadSaveError::Interrupted {
                    publication_started: publishing.load(Ordering::Acquire),
                },
            ))));
        }
        if let Some(bookmarks) = &mut self.bookmarks {
            bookmarks.connection_lost();
        }
        if let Some(saved) = &mut self.saved_passwords {
            saved.connection_lost();
        }
        self.files_lanes.connection_lost();
        self.power_requests = PowerRequests::default();
        self.lifetime_requests = LifetimeRequests::default();
        self.workspace_settings_requests = WorkspaceSettingsRequests::default();
        self.skill_catalog_requests = SkillCatalogRequests::default();
        self.skill_catalog_mutations.disconnect();
        self.skill_source_requests = SkillSourceRequests::default();
        self.direct_access_requests = DirectAccessRequests::default();
        self.agent_notifications = AgentNotificationRequests::default();
        self.workspace_warnings = WorkspaceWarningRequests::default();
        self.agent_launch_requests = AgentLaunchRequests::default();
        self.github_requests = GitHubRequests::default();
        self.historical_usage_requests = HistoricalUsageRequests::default();
        self.agent_review = cate_client::AgentReviewConnection::default();
        self.agent_conversation = cate_client::AgentConversationConnection::default();
        self.agent_thread_watches.reset();
        self.agent_prompt = cate_client::AgentPromptConnection::default();
        self.editor_download = None;
        self.session_retry = None;
        if let Some(attachment) = self.session_generation.take() {
            self.sessions.connection_lost(attachment);
        }
        self.terminal_retries.clear();
        if let Some(attachment) = self.terminal_generation.take() {
            self.terminals.connection_lost(attachment);
        }

        self.screen_download = None;
        self.screen_retries.clear();
        if let Some(attachment) = self.screen_generation.take() {
            self.screens.connection_lost(attachment);
        }
        self.trust_retry = None;
        if let Some(attachment) = self.trust_generation.take() {
            self.trust
                .as_mut()
                .expect("trust attachment owner")
                .connection_lost(attachment);
        }
        if let Some(a) = self.search_generation.take() {
            self.search.connection_lost(a);
        }
        self.text_download = None;
        self.text_retry = None;
        if let Some(a) = self.text_generation.take() {
            self.text.connection_lost(a);
        }
        self.file_download = None;
        self.file_sink = None;
        if let Some(attachment) = self.file_generation.take() {
            self.files.connection_lost(attachment);
        }
        self.bulk = None;
        self.upload = None;
        self.resources = None;
        self.control = None;
        self.outbound.clear();
        self.deferred.clear();
        self.requests = ControlRequests::default();
        self.runtime_reply = None;
        self.repository_lane = Default::default();
        self.file_imports = file_import::FileImports::default();
        self.awaiting_shutdown_commit = false;
        self.presence_observed = None;
        if let Some(attachment) = self.presence_generation.take() {
            self.presence
                .as_mut()
                .expect("presence attachment owner")
                .connection_lost(attachment);
        }
        self.deadlines.clear();
        self.writing = None;
        self.alive_by = None;
        self.declaration = None;
        if let Some(generation) = self.generation.take() {
            self.core.connection_lost(generation);
        }
    }
    /// One completed I/O/deadline event. An outer select may cancel this call
    /// to apply a UI command, then resume it without restarting native work.
    pub async fn step(&mut self) -> Result<DocumentTransportProgress, DocumentTransportError> {
        let mut result = self.step_inner().await;
        if result.is_ok()
            && self.core.state() == cate_client::DocumentConnectionState::Live
            && self
                .presence
                .as_ref()
                .is_some_and(|presence| presence.state() == PresenceConnectionState::Live)
            && self
                .core
                .projection()
                .zip(
                    self.presence
                        .as_ref()
                        .and_then(|presence| presence.projection().cursor()),
                )
                .is_some_and(|(document, cursor)| document.confirmed().epoch != cursor.epoch)
        {
            result = Err(PresenceConnectionIssue::MalformedReply.into());
        }
        if result.is_ok()
            && self.core.state() == cate_client::DocumentConnectionState::Live
            && self
                .trust
                .as_ref()
                .and_then(|trust| trust.snapshot())
                .is_some_and(|snapshot| {
                    self.core
                        .projection()
                        .is_some_and(|document| document.confirmed().epoch != snapshot.cursor.epoch)
                })
        {
            result = Err(TrustConnectionIssue::MalformedReply.into());
        }
        if result.is_ok()
            && self.core.state() == cate_client::DocumentConnectionState::Live
            && self
                .terminals
                .catalog()
                .zip(self.core.projection())
                .is_some_and(|(catalog, document)| catalog.epoch != document.confirmed().epoch)
        {
            result = Err(TerminalConnectionIssue::MalformedReply.into());
        }
        if result.is_ok()
            && self.core.state() == cate_client::DocumentConnectionState::Live
            && self
                .sessions
                .catalog()
                .zip(self.core.projection())
                .is_some_and(|(catalog, document)| catalog.epoch != document.confirmed().epoch)
        {
            result = Err(TerminalConnectionIssue::MalformedReply.into());
        }
        if !self.browser_downloads.awaiting_upload_file() {
            self.browser_upload_file = None;
        }
        if result.is_err() {
            self.disconnect();
        }
        result
    }
    async fn step_inner(&mut self) -> Result<DocumentTransportProgress, DocumentTransportError> {
        self.cancel_abandoned_runtime_poll()?;
        self.queue_abandoned_file_import_release()?;
        let generation = self.generation.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotConnected,
                "document transport disconnected",
            )
        })?;
        if let Some(progress) = self.checkpoint_progress(generation).await? {
            return Ok(progress);
        }
        if self.agent_notification_connection().is_none() {
            self.agent_notifications.watch(None);
            self.agent_launch_requests.cancel();
            self.github_requests.cancel();
            self.historical_usage_requests.cancel();
        }
        if self.workspace_warning_connection().is_none() {
            self.workspace_warnings.watch(None);
        }
        if self
            .screen_download
            .as_ref()
            .is_some_and(|(fetch, _)| !self.screens.is_bulk_fetch_current(fetch))
        {
            self.screen_download = None;
        }
        if self
            .text_download
            .as_ref()
            .is_some_and(|(fetch, _)| !self.text.is_bulk_fetch_current(fetch))
        {
            self.text_download = None;
        }
        if self
            .file_download
            .as_ref()
            .is_some_and(|(fetch, _)| !self.files.is_bulk_fetch_current(fetch))
        {
            self.file_download = None;
        }
        if self
            .bulk
            .as_ref()
            .is_some_and(|(fetch, _)| !self.core.is_bulk_fetch_current(fetch))
        {
            self.bulk = None;
        }
        if self
            .upload
            .as_ref()
            .is_some_and(|(upload, _)| !self.core.is_bulk_upload_current(upload))
        {
            self.upload = None;
        }
        if self.outbound.is_empty() && self.writing.is_none() {
            let effects = self.core.take_requests()?;
            if effects.len() > MAX_EFFECTS {
                return Err(io::Error::other("document effect capacity exceeded").into());
            }
            for effect in effects {
                if effect.connection != generation {
                    return Err(io::Error::other("document generation mismatch").into());
                }
                match &effect.message {
                    Message::Request { method, .. } => {
                        if method == document_rpc::APPLY || method == document_rpc::PREPARE_UPLOAD {
                            self.changed();
                        }
                    }
                    Message::Cancel { .. } => {}
                    _ => return Err(io::Error::other("unexpected document effect").into()),
                }
                self.queue_control(RequestOwner::Document, effect.message)?;
            }
            if let Some(trust) = &mut self.trust {
                let effects = trust.take_requests()?;
                for effect in effects {
                    if Some(effect.connection) != self.trust_generation {
                        return Err(io::Error::other("trust generation mismatch").into());
                    }
                    self.queue_control(RequestOwner::Trust, effect.message)?;
                }
            }
            self.queue_files_lanes()?;
            for effect in self.search.take_requests()? {
                if Some(effect.connection) == self.search_generation {
                    self.queue_control(RequestOwner::TerminalSearch, effect.message)?;
                }
            }
            for effect in self.text.take_requests()? {
                if Some(effect.connection) == self.text_generation {
                    self.queue_control(RequestOwner::TerminalText, effect.message)?;
                }
            }
            while let Some(message) = self.power_requests.take_request() {
                self.queue_control(RequestOwner::WorkspacePower, message)?;
            }
            while let Some(message) = self.lifetime_requests.take_request() {
                self.queue_control(RequestOwner::WorkspaceLifetime, message)?;
            }
            while let Some(message) = self.workspace_settings_requests.take_request() {
                self.queue_control(RequestOwner::WorkspaceSettings, message)?;
            }
            while let Some(message) = self.skill_catalog_requests.take_request() {
                self.queue_control(RequestOwner::SkillCatalog, message)?;
            }
            while let Some(message) = self.skill_catalog_mutations.take_request() {
                self.queue_control(RequestOwner::SkillCatalogMutation, message)?;
            }
            while let Some(message) = self.skill_source_requests.take_request() {
                self.queue_control(RequestOwner::SkillSources, message)?;
            }
            while let Some(message) = self.direct_access_requests.take_request() {
                self.queue_control(RequestOwner::DirectAccess, message)?;
            }
            while let Some(message) = self.agent_notifications.take_request() {
                self.queue_control(RequestOwner::AgentNotifications, message)?;
            }
            while let Some(message) = self
                .workspace_warnings
                .take_request(Instant::now().into_std(), true)
            {
                self.queue_control(RequestOwner::WorkspaceWarnings, message)?;
            }
            while let Some(message) = self.historical_usage_requests.take_request() {
                self.queue_control(RequestOwner::HistoricalUsage, message)?;
            }
            while let Some(message) = self.agent_review.take_request() {
                self.queue_control(RequestOwner::AgentReview, message)?;
            }
            while let Some(message) = self.agent_conversation.take_request() {
                self.queue_control(RequestOwner::AgentConversation, message)?;
            }
            while let Some(message) = self.agent_thread_watches.take_request() {
                self.queue_control(RequestOwner::AgentThreadActivity, message)?;
            }
            while let Some(message) = self.agent_prompt.take_request() {
                self.queue_control(RequestOwner::AgentPrompt, message)?;
            }
            while let Some(message) = self.agent_launch_requests.take_request() {
                self.queue_control(RequestOwner::AgentLaunch, message)?;
            }
            while let Some(message) = self.github_requests.take_request() {
                self.queue_control(RequestOwner::GitHub, message)?;
            }
            while let Some(message) = self.repository_lane.take_request() {
                self.queue_control(RequestOwner::Repository, message)?;
            }
            for effect in self.files.take_requests()? {
                if Some(effect.connection) != self.file_generation {
                    return Err(io::Error::other("file generation mismatch").into());
                }
                self.queue_control(RequestOwner::Files, effect.message)?;
            }
            for effect in self.terminals.take_requests()? {
                if Some(effect.connection) != self.terminal_generation {
                    return Err(io::Error::other("terminal generation mismatch").into());
                }
                self.queue_control(RequestOwner::Terminals, effect.message)?;
            }
            for effect in self.sessions.take_requests()? {
                if Some(effect.connection) != self.session_generation {
                    return Err(io::Error::other("session generation mismatch").into());
                }
                self.queue_control(RequestOwner::Sessions, effect.message)?;
            }
            for effect in self.screens.take_requests()? {
                if Some(effect.connection) != self.screen_generation {
                    return Err(io::Error::other("screen generation mismatch").into());
                }
                self.queue_control(RequestOwner::Screens, effect.message)?;
            }
            if let Some(presence) = &mut self.presence {
                let effects = presence.take_requests()?;
                if effects.len() > 4 {
                    return Err(io::Error::other("presence effect capacity exceeded").into());
                }
                for effect in effects {
                    if Some(effect.connection) != self.presence_generation {
                        return Err(io::Error::other("presence generation mismatch").into());
                    }
                    self.queue_control(RequestOwner::Presence, effect.message)?;
                }
            }
            while let Some(message) = self
                .bookmarks
                .as_mut()
                .and_then(BookmarkConnection::take_request)
            {
                self.queue_control(RequestOwner::Bookmarks, message)?;
            }
            while let Some(message) = self
                .saved_passwords
                .as_mut()
                .and_then(SavedPasswords::take_request)
            {
                self.queue_control(RequestOwner::SavedPasswords, message)?;
            }
            while let Some(message) = self.browser_history.take_request() {
                self.queue_control(RequestOwner::BrowserHistory, message)?;
            }
            while let Some(message) = self.browser_page_driver.take_request() {
                self.queue_control(RequestOwner::BrowserPageDriver, message)?;
            }
            while let Some(message) = self.browser_page_operations.take_request() {
                self.queue_control(RequestOwner::BrowserPageOperations, message)?;
            }
            while let Some(message) = self.browser_downloads.take_request() {
                self.queue_control(RequestOwner::BrowserDownloads, message)?;
            }
        }
        self.promote_deferred()?;
        // `take_requests` allocates operation keys. Persist that exact state
        // before even enqueueing the corresponding mutation on the socket.
        if let Some(progress) = self.checkpoint_progress(generation).await? {
            return Ok(progress);
        }
        let resources = self.resources.clone().expect("connected resource route");
        if self.bulk.is_none()
            && let Some(fetch) = self.core.take_bulk_fetch()
        {
            let endpoint = resources.clone();
            let declaration = self.declaration.clone().expect("connected declaration");
            let handle = fetch.handle.clone();
            let downloading = download(
                endpoint,
                declaration,
                handle,
                document_rpc::MAX_DOCUMENT_BULK_BYTES,
            );
            self.bulk = Some((fetch, downloading));
        }
        if self.text_download.is_none()
            && let Some(fetch) = self.text.take_bulk_fetch()
        {
            let task = download(
                resources.clone(),
                self.declaration.clone().expect("connected declaration"),
                fetch.handle.clone(),
                u64::from(cate_protocol::terminal_rpc::MAX_TERMINAL_TEXT_BYTES),
            );
            self.text_download = Some((fetch, task));
        }
        if self.editor_download.is_none()
            && let Some((view, handle)) = self
                .files_lanes
                .lanes_mut()
                .find_map(|(view, lane)| Some((view, lane.editor.take_download()?)))
        {
            self.editor_download = Some((
                view,
                download(
                    resources.clone(),
                    self.declaration.clone().expect("connected declaration"),
                    handle,
                    2 * u64::from(cate_protocol::file_rpc::text::MAX_TEXT_BYTES),
                ),
            ));
        }
        if self.file_download.is_none()
            && let Some(fetch) = self.files.take_bulk_fetch()
        {
            let downloading = self.download_file(&fetch, &resources);
            self.file_download = Some((fetch, downloading));
        }
        if self.screen_download.is_none()
            && let Some(fetch) = self.screens.take_bulk_fetch()
        {
            let task = download(
                resources.clone(),
                self.declaration.clone().expect("connected declaration"),
                fetch.handle.clone(),
                cate_protocol::terminal_screen::MAX_PACKET_BYTES as u64,
            );
            self.screen_download = Some((fetch, task));
        }
        if self.upload.is_none()
            && let Some(upload) = self.core.take_bulk_upload()
        {
            let endpoint = resources.clone();
            let declaration = self.declaration.clone().expect("connected declaration");
            let handle = upload.handle.clone();
            let bytes = upload.bytes.clone();
            let sending = send_bulk(
                endpoint,
                declaration,
                handle,
                io::Cursor::new(bytes),
                document_rpc::MAX_DOCUMENT_UPLOAD_BYTES,
                |_| {},
            );
            self.upload = Some((upload, sending));
        }
        // A successful commit closes the connection after its reply. Finish
        // writing the commit, then read its reply before sending any more.
        if !self.awaiting_shutdown_commit
            && self.writing.is_none()
            && let Some(message) = self.outbound.pop_front()
        {
            if let Message::Request { id, method, .. } = &message {
                let spec = cate_protocol::workspace_rpc::METHODS
                    .iter()
                    .find(|spec| spec.name == method)
                    .ok_or_else(|| io::Error::other("undeclared document method"))?;
                self.deadlines.insert(
                    *id,
                    Instant::now() + Duration::from_millis(u64::from(spec.timeout_ms)),
                );
                if self.deadlines.len() > cate_client::MAX_PENDING_REQUESTS {
                    return Err(io::Error::other("document deadline capacity exceeded").into());
                }
                self.awaiting_shutdown_commit = matches!(
                    method.as_str(),
                    cate_protocol::runtime_rpc::COMMIT_IDLE_UPDATE
                        | cate_protocol::runtime_rpc::COMMIT_CONFIRMED_UPDATE
                        | cate_protocol::runtime_rpc::COMMIT_IDLE_STOP
                        | cate_protocol::runtime_rpc::COMMIT_CONFIRMED_STOP
                );
            }
            if let Message::Request { id, .. } = &message {
                self.requests.sent(*id)?;
            }
            self.control
                .as_mut()
                .expect("connected control")
                .write
                .enqueue(&Frame::Control(message))?;
            self.writing = Some(Instant::now() + WRITE);
        }
        if self.trust_retry.is_some_and(|(retry, _)| {
            self.trust
                .as_ref()
                .is_none_or(|trust| !trust.is_retry_current(retry))
        }) {
            self.trust_retry = None;
        }
        if self.trust_retry.is_none()
            && let Some(retry) = self.trust.as_mut().and_then(|trust| trust.take_retry())
        {
            self.trust_retry = Some((retry, Instant::now() + retry.delay));
        }
        let trust_retry_at = self.trust_retry.map(|(_, at)| at);
        let trust_retry = async {
            match trust_retry_at {
                Some(at) => tokio::time::sleep_until(at).await,
                None => pending().await,
            }
        };
        if self
            .text_retry
            .is_some_and(|(r, _)| !self.text.is_retry_current(r))
        {
            self.text_retry = None;
        }
        if self.text_retry.is_none()
            && let Some(r) = self.text.take_retry()
        {
            self.text_retry = Some((r, Instant::now() + r.delay));
        }
        let text_retry_at = self.text_retry.map(|(_, at)| at);
        let text_retry = async {
            match text_retry_at {
                Some(at) => tokio::time::sleep_until(at).await,
                None => pending().await,
            }
        };
        self.screen_retries
            .retain(|_, (retry, _)| self.screens.is_retry_current(*retry));
        for retry in self.screens.take_retries() {
            self.screen_retries
                .entry(retry.view)
                .or_insert((retry, Instant::now() + retry.delay));
        }
        let screen_retry_at = self.screen_retries.values().map(|(_, at)| *at).min();
        let screen_retry = async {
            match screen_retry_at {
                Some(at) => tokio::time::sleep_until(at).await,
                None => pending().await,
            }
        };
        self.terminal_retries
            .retain(|_, (retry, _)| self.terminals.is_retry_current(*retry));
        for retry in self.terminals.take_retries() {
            self.terminal_retries
                .entry(retry.kind)
                .or_insert((retry, Instant::now() + retry.delay));
        }
        let terminal_retry_at = self.terminal_retries.values().map(|(_, at)| *at).min();
        let terminal_retry = async {
            match terminal_retry_at {
                Some(at) => tokio::time::sleep_until(at).await,
                None => pending().await,
            }
        };
        if self
            .session_retry
            .is_some_and(|(retry, _)| !self.sessions.is_retry_current(retry))
        {
            self.session_retry = None;
        }
        if let Some(retry) = self.sessions.take_retry() {
            self.session_retry = Some((retry, Instant::now() + retry.delay));
        }
        let session_retry_at = self.session_retry.map(|(_, at)| at);
        let session_retry = async {
            match session_retry_at {
                Some(at) => tokio::time::sleep_until(at).await,
                None => pending().await,
            }
        };
        let agent_notification_retry_at = self.agent_notifications.retry_at();
        let agent_notification_retry = async {
            match agent_notification_retry_at {
                Some(at) => tokio::time::sleep_until(at).await,
                None => pending().await,
            }
        };
        let warning_retry_at = self.workspace_warnings.retry_at().map(Instant::from_std);
        let warning_retry = async {
            match warning_retry_at {
                Some(at) => tokio::time::sleep_until(at).await,
                None => pending().await,
            }
        };
        let editor_watch_retry_at = self.files_lanes.next_editor_watch_retry();
        let editor_watch_retry = async {
            match editor_watch_retry_at {
                Some(at) => tokio::time::sleep_until(at).await,
                None => pending().await,
            }
        };
        let directory_watch_retry_at = self.files_lanes.next_directory_watch_retry();
        let directory_watch_retry = async {
            match directory_watch_retry_at {
                Some(at) => tokio::time::sleep_until(at).await,
                None => pending().await,
            }
        };
        let nearest = self.next_deadline();
        let deadline = async {
            if let Some(at) = nearest {
                tokio::time::sleep_until(at).await
            } else {
                pending().await
            }
        };
        let control = self.control.as_mut().expect("connected control");
        tokio::select! {
            biased;
            ()=deadline=>{
                self.expire(generation)
            }
            ()=agent_notification_retry=>{
                self.agent_notifications.retry_ready();
                Ok(DocumentTransportProgress::Received)
            }
            ()=warning_retry=>Ok(DocumentTransportProgress::Received),
            ()=self.repository_lane.ready()=>Ok(DocumentTransportProgress::Received),
            ()=editor_watch_retry=>{
                let now = Instant::now();
                for (_, lane) in self.files_lanes.lanes_mut() {
                    if lane.editor_watch_retry.is_some_and(|at| at <= now) {
                        lane.editor_watch_retry = None;
                        lane.editor_watch.retry_ready();
                    }
                }
                Ok(DocumentTransportProgress::EditorReceived)
            }
            ()=directory_watch_retry=>{
                let now = Instant::now();
                for (_, lane) in self.files_lanes.lanes_mut() {
                    if let Some((retry, at)) = lane.directory_watch_retry
                        && at <= now
                    {
                        lane.directory_watch_retry = None;
                        lane.directories.retry_watch(retry);
                    }
                }
                Ok(DocumentTransportProgress::DirectoryReceived)
            }
            ()=trust_retry=>{
                let (retry, _) = self.trust_retry.take().expect("trust retry timer");
                self.trust.as_mut().expect("trust retry owner").retry_ready(retry);
                Ok(DocumentTransportProgress::TrustRetry)
            }
            ()=terminal_retry=>{
                let now=Instant::now();let ready:Vec<_>=self.terminal_retries.iter().filter_map(|(kind,(_,at))|(*at<=now).then_some(*kind)).collect();
                for kind in ready {let(retry,_)=self.terminal_retries.remove(&kind).expect("terminal timer");self.terminals.retry_ready(retry);}
                Ok(DocumentTransportProgress::TerminalRetry)
            }
            ()=session_retry=>{
                let (retry, _) = self.session_retry.take().expect("session retry timer");
                self.sessions.retry_ready(retry);
                Ok(DocumentTransportProgress::SessionRetry)
            }
            ()=screen_retry=>{
                let now=Instant::now();let ready:Vec<_>=self.screen_retries.iter().filter_map(|(id,(_,at))|(*at<=now).then_some(*id)).collect();
                for id in ready{let(retry,_)=self.screen_retries.remove(&id).expect("screen timer");self.screens.retry_ready(retry);}
                Ok(DocumentTransportProgress::ScreenRetry)
            }
            // Read a buffered terminal notice before writing to a closing peer.
            result=control.read.next_frame()=>{
                let message = match result? {
                    Some(Frame::Control(message)) => message,
                    Some(Frame::Binary(_)) => return Err(io::Error::new(io::ErrorKind::InvalidData,"binary payload on document control stream").into()),
                    None => return Err(io::Error::new(io::ErrorKind::UnexpectedEof,"document control stream closed").into()),
                };
                self.alive_by = None;
                if let Message::RuntimeStopped(notice) = message {
                    if self.core.state() == cate_client::DocumentConnectionState::Live
                        && self.core.projection().is_some_and(|projection| projection.confirmed().epoch != notice.epoch)
                    {
                        return Err(io::Error::new(io::ErrorKind::InvalidData,"runtime stop notice carried a different epoch").into());
                    }
                    return Err(DocumentTransportError::WorkspaceStopped(cate_foundation::WorkspaceStopped { epoch: notice.epoch }));
                }
                let Message::Response {id,reply}=message else {return Err(io::Error::new(io::ErrorKind::InvalidData,"unexpected control message").into())};
                self.deadlines.remove(&id);
                let Some(origin)=self.requests.response(id)? else {return Ok(DocumentTransportProgress::Received)};
                match origin.owner {
                    RequestOwner::Document=>{
                        self.changed();
                        self.core.receive(generation, Message::Response { id: origin.id, reply })?;
                        #[cfg(target_os = "macos")]
                        if self.core.state() == cate_client::DocumentConnectionState::Live {
                            self.control.as_mut().expect("live document control")
                                .confirm_workspace_admission()?;
                        }
                        Ok(DocumentTransportProgress::Received)
                    }
                    RequestOwner::Alive=>Ok(DocumentTransportProgress::Received),
                    RequestOwner::RuntimeUpdate=>{
                        self.awaiting_shutdown_commit = false;
                        if let Some(waiter) = self.runtime_reply.take() {
                            if waiter.prepares_file_import {
                                self.file_imports.prepared(&reply);
                            }
                            let _ = waiter.reply.send(reply);
                        }
                        Ok(DocumentTransportProgress::Received)
                    }
                    RequestOwner::Repository=>{
                        self.repository_lane.receive(origin.id, reply);
                        Ok(DocumentTransportProgress::Received)
                    }
                    RequestOwner::Trust=>{
                        self.trust.as_mut().expect("trust request owner").receive(self.trust_generation.expect("trust attachment"),Message::Response {id:origin.id,reply})?;
                        Ok(DocumentTransportProgress::TrustReceived)
                    }
                    RequestOwner::Directories(view)=>{
                        if let Some(lane) = self.files_lanes.routed(view)
                            && let Some(attachment) = lane.directory_generation
                        {
                            lane.directories.receive(attachment, Message::Response {id:origin.id,reply})?;
                        }
                        Ok(DocumentTransportProgress::DirectoryReceived)
                    }
                    RequestOwner::WorkspaceSearch(view)=>{
                        if let Some(lane) = self.files_lanes.routed(view)
                            && let Some(attachment) = lane.search_generation
                        {
                            lane.search.receive(attachment, Message::Response {id:origin.id,reply})?;
                        }
                        Ok(DocumentTransportProgress::WorkspaceSearchReceived)
                    }
                    RequestOwner::Terminals=>{self.terminals.receive(self.terminal_generation.expect("terminal attachment"),Message::Response{id:origin.id,reply})?;Ok(DocumentTransportProgress::TerminalReceived)}
                    RequestOwner::Sessions=>{self.sessions.receive(self.session_generation.expect("session attachment"),Message::Response{id:origin.id,reply})?;Ok(DocumentTransportProgress::SessionReceived)}
                    RequestOwner::Screens=>{self.screens.receive(self.screen_generation.expect("screen attachment"),Message::Response{id:origin.id,reply})?;Ok(DocumentTransportProgress::ScreenReceived)}
                    RequestOwner::TerminalSearch=>{self.search.receive(self.search_generation.expect("search attachment"),Message::Response{id:origin.id,reply})?;Ok(DocumentTransportProgress::TerminalSearchReceived)}
                    RequestOwner::TerminalText=>{self.text.receive(self.text_generation.expect("text attachment"),Message::Response{id:origin.id,reply})?;Ok(DocumentTransportProgress::TerminalTextReceived)}
                    RequestOwner::EditorWatch(view)=>{
                        if let Some(lane) = self.files_lanes.routed(view) {
                            lane.editor_watch_retry = lane.editor_watch.receive(origin.id, reply)
                                .map(|delay| Instant::now() + delay);
                        }
                        Ok(DocumentTransportProgress::EditorReceived)
                    }
                    RequestOwner::Editor(view)=>{
                        if let Some(lane) = self.files_lanes.routed(view) {
                            lane.editor.receive(origin.id, reply);
                        }
                        Ok(DocumentTransportProgress::EditorReceived)
                    }
                    RequestOwner::Files=>{
                        self.files.receive(self.file_generation.expect("file attachment"),Message::Response {id:origin.id,reply})?;
                        Ok(DocumentTransportProgress::FileReceived)
                    }
                    RequestOwner::FilePathWatch(view)=>{
                        if let Some(lane) = self.files_lanes.routed(view) {
                            lane.path_watch.receive(origin.id, reply);
                        }
                        Ok(DocumentTransportProgress::FileReceived)
                    }
                    RequestOwner::WorkspacePower=>{
                        self.power_requests.receive(origin.id, reply);
                        Ok(DocumentTransportProgress::Received)
                    }
                    RequestOwner::WorkspaceLifetime=>{
                        self.lifetime_requests.receive(origin.id, reply);
                        Ok(DocumentTransportProgress::Received)
                    }
                    RequestOwner::WorkspaceSettings=>{
                        self.workspace_settings_requests.receive(origin.id, reply);
                        Ok(DocumentTransportProgress::Received)
                    }
                    RequestOwner::SkillCatalog=>{
                        self.skill_catalog_requests.receive(origin.id, reply);
                        Ok(DocumentTransportProgress::Received)
                    }
                    RequestOwner::SkillCatalogMutation=>{
                        self.skill_catalog_mutations.receive(origin.id, reply);
                        Ok(DocumentTransportProgress::Received)
                    }
                    RequestOwner::SkillSources=>{
                        self.skill_source_requests.receive(origin.id, reply);
                        Ok(DocumentTransportProgress::Received)
                    }
                    RequestOwner::DirectAccess=>{
                        self.direct_access_requests.receive(origin.id, reply);
                        Ok(DocumentTransportProgress::Received)
                    }
                    RequestOwner::AgentNotifications=>{
                        self.agent_notifications.receive(origin.id, reply, Instant::now());
                        Ok(DocumentTransportProgress::Received)
                    }
                    RequestOwner::WorkspaceWarnings=>{
                        self.workspace_warnings.receive(origin.id, reply, Instant::now().into_std());
                        Ok(DocumentTransportProgress::Received)
                    }
                    RequestOwner::HistoricalUsage => {
                        self.historical_usage_requests.receive(origin.id, reply);
                        Ok(DocumentTransportProgress::Received)
                    }
                    RequestOwner::AgentReview=>{
                        self.agent_review.receive(origin.id, reply);
                        Ok(DocumentTransportProgress::Received)
                    }
                    RequestOwner::AgentConversation => {
                        self.agent_conversation.receive(origin.id, reply);
                        Ok(DocumentTransportProgress::Received)
                    }
                    RequestOwner::AgentThreadActivity => {
                        self.agent_thread_watches.receive(origin.id, reply);
                        Ok(DocumentTransportProgress::Received)
                    }
                    RequestOwner::AgentPrompt => {
                        self.agent_prompt.receive(origin.id, reply);
                        Ok(DocumentTransportProgress::Received)
                    }
                    RequestOwner::AgentLaunch => {
                        self.agent_launch_requests.receive(origin.id, reply);
                        Ok(DocumentTransportProgress::Received)
                    }
                    RequestOwner::GitHub => {
                        self.github_requests.receive(origin.id, reply);
                        Ok(DocumentTransportProgress::Received)
                    }
                    RequestOwner::Presence=>{
                        let installed=self.presence.as_mut().expect("presence request owner").receive(self.presence_generation.expect("presence attachment"),Message::Response {id:origin.id,reply})?;
                        if installed {self.presence_observed=Some(Instant::now());}
                        Ok(DocumentTransportProgress::PresenceReceived)
                    }
                    RequestOwner::Bookmarks=>{
                        self.bookmarks.as_mut().expect("bookmark request owner").receive(origin.id,reply);
                        Ok(DocumentTransportProgress::BookmarksReceived)
                    }
                    RequestOwner::SavedPasswords => {
                        if let Some(saved) = &mut self.saved_passwords {
                            saved.receive(origin.id, reply);
                        }
                        Ok(DocumentTransportProgress::Received)
                    }
                    RequestOwner::BrowserHistory=>{
                        self.browser_history.receive(origin.id,reply);
                        Ok(DocumentTransportProgress::BrowserHistoryReceived)
                    }
                    RequestOwner::BrowserPageOperations=>{
                        self.browser_page_operations.receive(origin.id, reply);
                        Ok(DocumentTransportProgress::BrowserPageDriverReceived)
                    }
                    RequestOwner::BrowserPageDriver=>{
                        self.browser_page_driver.receive(origin.id, reply);
                        Ok(DocumentTransportProgress::BrowserPageDriverReceived)
                    }
                    RequestOwner::BrowserDownloads=>{
                        if let Some(transfer) = self.browser_downloads.receive(origin.id, reply) {
                            let endpoint = resources.clone();
                            let declaration = self.declaration.clone().expect("connected declaration");
                            let (kind, length) = match &transfer {
                                BrowserDownloadTransfer::Read(handle) => {
                                    let kind = if matches!(self.browser_save.as_deref(), Some(BrowserSave::Opening(_))) {
                                        BrowserDownloadTransferKind::Save
                                    } else {
                                        BrowserDownloadTransferKind::Read
                                    };
                                    (kind, handle.descriptor.length)
                                }
                                BrowserDownloadTransfer::Upload { handle, .. } | BrowserDownloadTransfer::UploadFile(handle) =>
                                    (BrowserDownloadTransferKind::Upload, handle.descriptor.length),
                            };
                            let report = self.begin_browser_download_progress(kind, length);
                            self.browser_transfer = Some(match transfer {
                                BrowserDownloadTransfer::Read(handle) => {
                                    if matches!(self.browser_save.as_deref(), Some(BrowserSave::Opening(_)))
                                        && let Some(save) = self.browser_save.take()
                                        && let BrowserSave::Opening(destination) = *save
                                    {
                                        let publishing = Arc::new(AtomicBool::new(false));
                                        self.browser_save = Some(Box::new(BrowserSave::Receiving(publishing.clone())));
                                        BrowserTransfer::Save(Box::pin(save_download_stream(
                                            endpoint, declaration, handle, destination, publishing, (BROWSER_DOWNLOAD, WRITE), report,
                                        )))
                                    } else {
                                        BrowserTransfer::Read(download_with_progress(endpoint, declaration, handle, MAX_BUFFERED_DOWNLOAD_BYTES, report))
                                    }
                                }
                                BrowserDownloadTransfer::Upload { handle, bytes } => BrowserTransfer::Upload(send_bulk(
                                    endpoint, declaration, handle, io::Cursor::new(bytes), MAX_BUFFERED_DOWNLOAD_BYTES, report,
                                )),
                                BrowserDownloadTransfer::UploadFile(handle) => {
                                    let file = self.browser_upload_file.take()
                                        .ok_or_else(|| io::Error::other("browser download upload lost its source file"))?;
                                    let mut file = tokio::fs::File::from_std(file);
                                    file.set_max_buf_size(BULK_CHUNK_BYTES);
                                    BrowserTransfer::Upload(send_bulk(endpoint, declaration, handle, file, MAX_DOWNLOAD_BYTES, report))
                                }
                            });
                        } else {
                            self.finish_browser_save_request();
                        }
                        Ok(DocumentTransportProgress::BrowserDownloadsReceived)
                    }
                }
            }
            result=control.write.flush(),if self.writing.is_some()=>{
                result?;self.writing=None;Ok(DocumentTransportProgress::Sent)
            }
            result=async {match self.bulk.as_mut(){Some((_,task))=>task.await,None=>pending().await}}=>{
                let bytes=result?;let(fetch,_)=self.bulk.take().expect("completed bulk");
                self.changed();self.core.complete_bulk_fetch(&fetch,&bytes)?;Ok(DocumentTransportProgress::BulkCompleted)
            }
            _=text_retry=>{let(r,_)=self.text_retry.take().expect("text retry");self.text.retry_ready(r);Ok(DocumentTransportProgress::TerminalTextRetry)}
            result=async{match self.text_download.as_mut(){Some((_,task))=>task.await,None=>pending().await}}=>{
                let(fetch,_)=self.text_download.take().expect("text download");
                match result{Ok(bytes)=>{self.text.complete_bulk_fetch(&fetch,bytes)?;},Err(_)=>self.text.fail_bulk_fetch(&fetch)}
                Ok(DocumentTransportProgress::TerminalTextCompleted)
            }
            result=async {match self.editor_download.as_mut(){Some((_, task))=>task.await,None=>pending().await}}=>{
                let (view, _) = self.editor_download.take().expect("editor download");
                if let Some(lane) = self.files_lanes.routed(view) {
                    lane.editor.downloaded(result.ok());
                }
                Ok(DocumentTransportProgress::EditorCompleted)
            }
            result=async {match self.browser_transfer.as_mut(){Some(task)=>task.finish().await,None=>pending().await}}=>{
                self.browser_transfer = None;
                self.browser_progress.send_if_modified(|state| state.take().is_some());
                match result {
                    BrowserTransferResult::Read(bytes) => {
                        self.browser_downloads.downloaded(bytes);
                        Ok(DocumentTransportProgress::BrowserDownloadCompleted)
                    }
                    BrowserTransferResult::Save(saved) => {
                        self.browser_downloads.saved();
                        self.browser_save = Some(Box::new(BrowserSave::Finished(saved)));
                        Ok(DocumentTransportProgress::BrowserDownloadSaved)
                    }
                    BrowserTransferResult::Upload(sent) => {
                        self.browser_downloads.uploaded(sent);
                        Ok(DocumentTransportProgress::BrowserDownloadUploaded)
                    }
                }
            }
            result=async {match self.file_download.as_mut(){Some((_,task))=>task.await,None=>pending().await}}=>{
                let(fetch,_)=self.file_download.take().expect("completed file download");
                self.finish_file_download(&fetch, result)?;
                Ok(DocumentTransportProgress::FileCompleted)
            }
            result=async{match self.screen_download.as_mut(){Some((_,task))=>task.await,None=>pending().await}}=>{
                let(fetch,_)=self.screen_download.take().expect("screen download");
                match result{Ok(bytes)=>{self.screens.complete_bulk_fetch(&fetch,bytes)?;},Err(_)=>self.screens.fail_bulk_fetch(&fetch)?,}
                Ok(DocumentTransportProgress::ScreenCompleted)
            }
            result=async {match self.upload.as_mut(){Some((_,task))=>task.await,None=>pending().await}}=>{
                result?;let(upload,_)=self.upload.take().expect("completed upload");
                self.core.complete_bulk_upload(&upload)?;Ok(DocumentTransportProgress::UploadCompleted)
            }
        }
    }
}

fn download(
    endpoint: Arc<ResourceEndpoint>,
    declaration: ClientDeclaration,
    handle: cate_protocol::BulkHandle,
    max_bytes: u64,
) -> Download {
    download_with_progress(endpoint, declaration, handle, max_bytes, |_| {})
}

fn download_with_progress(
    endpoint: Arc<ResourceEndpoint>,
    declaration: ClientDeclaration,
    handle: cate_protocol::BulkHandle,
    max_bytes: u64,
    report: impl FnMut(u64) + Send + 'static,
) -> Download {
    Box::pin(download_to(
        endpoint,
        declaration,
        handle,
        Vec::new(),
        max_bytes,
        report,
    ))
}

async fn download_to<W: tokio::io::AsyncWrite + Unpin>(
    endpoint: Arc<ResourceEndpoint>,
    declaration: ClientDeclaration,
    handle: cate_protocol::BulkHandle,
    sink: W,
    max_bytes: u64,
    report: impl FnMut(u64),
) -> io::Result<W> {
    timeout(DOWNLOAD, async {
        let (channel, _child) = endpoint.bulk(declaration, handle.clone()).await?;
        channel
            .receive_with_progress(
                sink,
                handle.descriptor,
                BulkTransferLimits {
                    max_bytes,
                    idle_timeout: WRITE,
                },
                report,
                pending(),
            )
            .await
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "workspace bulk deadline"))?
}

fn send_bulk(
    endpoint: Arc<ResourceEndpoint>,
    declaration: ClientDeclaration,
    handle: cate_protocol::BulkHandle,
    source: impl tokio::io::AsyncRead + Send + Unpin + 'static,
    max_bytes: u64,
    report: impl FnMut(u64) + Send + 'static,
) -> Upload {
    Box::pin(async move {
        timeout(BROWSER_DOWNLOAD, async {
            let (channel, _child) = endpoint.bulk(declaration, handle.clone()).await?;
            channel
                .send_with_progress(
                    source,
                    handle.descriptor,
                    BulkTransferLimits {
                        max_bytes,
                        idle_timeout: WRITE,
                    },
                    report,
                    pending(),
                )
                .await
        })
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "workspace bulk upload deadline"))?
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_catalog_mutation_remains_owned_when_canceling_a_catalog_read() {
        use cate_model::AgentProvider;
        use cate_protocol::skill_rpc as rpc;

        let mut session = LocalDocumentSession::new(ClientId::new("catalog-fixture").unwrap());
        assert!(session.request_skill_catalog(SkillCatalogCommand::Refresh));
        assert!(session.skill_catalog_requests.take_request().is_some());

        let target = rpc::BundledSkillTarget {
            id: "cate/fixture".into(),
            provider: AgentProvider::Codex,
        };
        assert!(
            session
                .skill_catalog_mutations
                .queue(SkillCatalogMutation::RemoveBundled(target))
        );
        assert!(session.skill_catalog_mutations.take_request().is_some());

        session.cancel_skill_catalog();
        assert_eq!(
            session.skill_catalog_requests.take_request(),
            Some(Message::Cancel { id: 1 })
        );
        assert_eq!(session.skill_catalog_mutations.take_request(), None);
        let removed = rpc::BundledSkillRemoval::Removed;
        session
            .skill_catalog_mutations
            .receive(1, rpc::RemoveBundled::reply(&removed).unwrap());
        assert_eq!(
            session.take_skill_catalog_mutation_reply(),
            Some(Ok(SkillCatalogMutationResponse::RemovedBundled(removed)))
        );
    }

    fn request(id: u64) -> Message {
        Message::Request {
            id,
            method: "fixture".into(),
            params: serde_json::Value::Null,
        }
    }
    #[test]
    fn full_wire_map_defers_fairly_and_cancels_without_sending_unpublished_requests() {
        let mut session = LocalDocumentSession::new(ClientId::new("queue-fixture").unwrap());
        let capacity = cate_client::MAX_PENDING_REQUESTS;
        for id in 1..=capacity as u64 {
            session
                .queue_control(RequestOwner::Document, request(id))
                .unwrap();
        }
        for id in 1..=8 {
            session
                .queue_control(RequestOwner::Screens, request(id))
                .unwrap();
        }
        assert_eq!(session.requests.available(), 0);
        assert_eq!(session.deferred.len(), 8);
        session
            .queue_control(RequestOwner::Screens, Message::Cancel { id: 1 })
            .unwrap();
        assert_eq!(session.deferred.len(), 7);
        session
            .queue_control(RequestOwner::Document, Message::Cancel { id: 1 })
            .unwrap();
        assert_eq!(session.outbound.len(), capacity - 1);
        assert!(
            session
                .outbound
                .iter()
                .all(|m| !matches!(m, Message::Cancel { .. }))
        );
        session.promote_deferred().unwrap();
        assert_eq!(session.requests.available(), 0);
        assert_eq!(session.deferred.len(), 6);
        let Message::Request { id, .. } = session.outbound.pop_front().unwrap() else {
            panic!("request")
        };
        assert_eq!(id, 2);
        session.requests.sent(id).unwrap();
        session.deadlines.insert(id, Instant::now());
        session
            .queue_control(RequestOwner::Document, Message::Cancel { id: 2 })
            .unwrap();
        assert!(matches!(
            session.outbound.front(),
            Some(Message::Cancel { id: 2 })
        ));
        assert!(session.deadlines.is_empty());
        session.promote_deferred().unwrap();
        assert_eq!(session.requests.available(), 0);
        assert_eq!(session.deferred.len(), 5);
        // Late responses to retired wire IDs cannot reach a reused logical ID.
        assert_eq!(session.requests.response(2).unwrap(), None);
        session.disconnect();
        assert!(session.outbound.is_empty());
        assert!(session.deferred.is_empty());
        assert_eq!(session.requests.available(), capacity);
    }
}
