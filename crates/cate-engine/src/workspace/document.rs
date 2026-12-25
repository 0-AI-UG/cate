mod backup;

use crate::{RuntimeEndpoint, browser_data_rpc::LeasedPageTitle};
use cate_foundation::{External, JsonStore, Load, StoreError};
use cate_model::{
    Batch, BrowserPanelState, BrowserTabOperation, Change, ClientId, Discard, Document,
    DocumentError, EpochId, FilePath, Operation, Panel, PanelId, PanelKind, WorktreeId,
    WorktreeStatus,
};
use cate_protocol::{
    CloseBlocker, DocumentAck, DocumentChanges, DocumentCommandError as CommandError,
    DocumentEvent, DocumentMutation, DocumentSnapshot, DocumentWarning, EditorRevealPosition,
    EditorRevealRequest, OperationKey, PersistenceProblem,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::{broadcast, mpsc, oneshot, watch},
    task::JoinHandle,
    time::{Instant, sleep_until},
};

const COMMANDS: usize = 32;
const EVENTS: usize = 64;
const HISTORY_BYTES: usize = cate_protocol::document_rpc::MAX_DOCUMENT_HISTORY_BYTES;
const CLIENTS: usize = 128;
const RECEIPTS: usize = 256;
const MAX_BATCH_BYTES: usize = 1024 * 1024;
const MAX_STATE_BYTES: usize = 16 * 1024 * 1024;
/// How long a close waits for the names of the programs it would end.
const CLOSE_CHECK: Duration = Duration::from_secs(3);
/// A guard could not read what a panel runs just now; the edit is tried again
/// for a while.
pub(crate) const GUARD_BUSY: &str = "terminal status busy";
const GUARD_WAIT: Duration = Duration::from_secs(1);
const FLUSH_DELAY: Duration = Duration::from_millis(50);
/// How often the owner looks for edits to its file made by someone else.
const EXTERNAL_CHECK: Duration = Duration::from_secs(1);
/// Quarantine evidence retention for the runtime document.
const QUARANTINE_RETAINED: usize = 8;
const QUARANTINE_MAX_AGE: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// Legacy forgot the counters of clients unseen for a week.
const CLIENT_RETIREMENT_SECONDS: u64 = 7 * 24 * 60 * 60;
/// The form of `document.json`. A file of any other form is kept aside.
const FORMAT: u32 = 2;
const REPOSITORY_CLIENT: &str = "cate-repository-owner";
const AGENT_TITLE_CLIENT: &str = "cate-agent-title-owner";
const BROWSER_TITLE_CLIENT: &str = "cate-browser-title-owner";
/// The author of Browser tab edits made through `cate browser`.
const BROWSER_CALLER_CLIENT: &str = "cate-browser-caller-owner";
/// The author of terminal panels `cate agent start` creates; their new
/// sessions are reserved for the agent launch.
pub(crate) const AGENT_START_CLIENT: &str = "cate-agent-start-owner";
/// The author of the panel changes a terminal makes through the `cate` API.
const PANEL_CALLER_CLIENT: &str = "cate-panel-caller-owner";
/// The author that turns a `once` relation context mode off after delivery.
const AGENT_CONTEXT_CLIENT: &str = "cate-agent-context-owner";

/// What a prompt's relation context is compiled from: the panel, the
/// workspace root its editor paths are shown under, and the text automatic
/// delivery last sent.
pub(crate) struct RelationContextRequest {
    pub panel: PanelId,
    pub workspace_root: String,
    pub delivered: Option<String>,
}

/// Plans one panel creation against the current document, given the next
/// counter of the reserved author (a fresh number for its IDs): the room it
/// needs first, then the panel.
pub(crate) type AgentPanelPlan =
    Box<dyn FnOnce(&Document, u64) -> Result<(PanelId, Vec<Operation>), CommandError> + Send>;

/// Plans one Browser tab edit against the current document.
pub(crate) type BrowserEditPlan =
    Box<dyn FnOnce(&Document) -> Result<(PanelId, BrowserTabOperation), CommandError> + Send>;

/// Owning modules supply read-only resource/panel-field checks. This check must
/// not start/dispose resources: size/storage checks may still reject the batch.
/// Inspect the union of removed/replaced IDs for old-session close requirements;
/// replacement keeps a document ID alive but still retires its prior session.
pub trait DocumentGuard: Send + Sync + 'static {
    fn check(&self, change: Change<'_>) -> Result<(), DocumentError>;
    /// Reserve session metadata only, after all serialized-size checks. Dropping
    /// the result aborts; no native resource may start or stop in preparation.
    fn prepare(&self, change: Change<'_>) -> Result<Box<dyn DocumentCommit>, DocumentError> {
        self.check(change)?;
        Ok(Box::new(()))
    }

    /// The work closing `closing` would end, as `check` judges it. `None`
    /// while a program's name is still being read.
    fn close_blockers(
        &self,
        _document: &Document,
        _closing: &BTreeSet<PanelId>,
    ) -> Option<Vec<CloseBlocker>> {
        Some(Vec::new())
    }

    fn prepare_mutation(
        &self,
        change: Change<'_>,
        _: &DocumentMutation,
    ) -> Result<Box<dyn DocumentCommit>, DocumentError> {
        self.prepare(change)
    }
}
/// Infallible accepted-state publication. Signal resource retirement here;
/// actual asynchronous/native cleanup keeps its own worker and ownership.
pub trait DocumentCommit: Send {
    fn commit(self: Box<Self>);
}
impl DocumentCommit for () {
    fn commit(self: Box<Self>) {}
}

pub struct DocumentSubscription {
    pub snapshot: Arc<DocumentSnapshot>,
    /// Lag is explicit (`RecvError::Lagged`): obtain a new snapshot/subscription,
    /// never apply later events as if the missing changes had been received.
    pub events: broadcast::Receiver<DocumentEvent>,
}

/// Atomically captured catch-up state and the live events after its head.
pub struct DocumentResumeSubscription {
    pub initial: DocumentInitial,
    pub events: broadcast::Receiver<DocumentEvent>,
}
pub enum DocumentInitial {
    Snapshot(Arc<DocumentSnapshot>),
    Changes(Arc<DocumentChanges>),
}

#[derive(Clone)]
pub struct DocumentHandle {
    commands: mpsc::Sender<Command>,
    mutations_paused: Arc<Mutex<bool>>,
}

pub(in crate::workspace) struct AgentCaptionScope {
    pub session: cate_protocol::terminal_rpc::SessionId,
    pub incarnation: [u8; 16],
    pub open: Arc<AtomicBool>,
    pub stopping: Arc<AtomicBool>,
    pub current_conversation: Arc<AtomicBool>,
    pub trust: watch::Receiver<cate_protocol::trust_rpc::TrustSnapshot>,
    pub expected_trust: cate_protocol::trust_rpc::TrustCursor,
}

impl AgentCaptionScope {
    fn current(&self) -> bool {
        if self.trust.has_changed().is_err() {
            return false;
        }
        let trust = self.trust.borrow();
        trust.trusted
            && trust.health == cate_protocol::trust_rpc::TrustHealth::Ready
            && trust.cursor == self.expected_trust
            && self.open.load(Ordering::Acquire)
            && !self.stopping.load(Ordering::Acquire)
            && self.current_conversation.load(Ordering::Acquire)
    }
}

/// The worktrees a reservation keeps to its holder. No panel is bound to them
/// and nothing starts in them meanwhile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ReservedWorktrees {
    Every,
    One(WorktreeId),
    /// The holder adds a worktree, or only reads the records.
    None,
}

impl ReservedWorktrees {
    fn holds(&self, worktree: &WorktreeId) -> bool {
        match self {
            Self::Every => true,
            Self::One(id) => id == worktree,
            Self::None => false,
        }
    }
}

/// A durable view of the worktree bindings while the owner excludes changes to
/// those it was asked for. Hold it for the entire resource operation, including
/// any native worker.
#[derive(Clone)]
pub struct WorktreeBindingReservation {
    document: Arc<Document>,
    _lease: Arc<()>,
    _endpoint: Arc<RuntimeEndpoint>,
}

impl WorktreeBindingReservation {
    pub fn document(&self) -> &Document {
        &self.document
    }
}

pub struct DocumentTask {
    pub endpoint: Arc<RuntimeEndpoint>,
    pub handle: DocumentHandle,
    pub task: JoinHandle<Result<(), CommandError>>,
    /// Local artifact for the composition root; clients get a retained code.
    pub quarantine: Option<PathBuf>,
    pub(crate) notifications: crate::workspace_notifications::WorkspaceNotifications,
}

enum Command {
    Apply(
        DocumentMutation,
        bool,
        oneshot::Sender<Result<DocumentAck, CommandError>>,
    ),
    Snapshot(oneshot::Sender<Arc<DocumentSnapshot>>),
    CloseBlockers(Vec<PanelId>, oneshot::Sender<Option<Vec<CloseBlocker>>>),
    RevealEditor {
        panel: PanelId,
        path: FilePath,
        line: u32,
        column: Option<u32>,
        reply: oneshot::Sender<Result<(), CommandError>>,
    },
    /// Replace an Editor's record while it still is the expected one.
    MoveEditor {
        panel: PanelId,
        records: Box<(Panel, Panel)>,
        discard: bool,
        reply: oneshot::Sender<Result<(), CommandError>>,
    },
    CallerBatch(Batch, oneshot::Sender<Result<DocumentAck, CommandError>>),
    CreateAgentPanel(
        AgentPanelPlan,
        &'static str,
        oneshot::Sender<Result<PanelId, CommandError>>,
    ),
    AgentCaption(
        Box<(AgentCaptionScope, String)>,
        oneshot::Sender<Result<(), CommandError>>,
    ),
    ConsumeRelationContext(
        Box<RelationContextRequest>,
        oneshot::Sender<Result<Option<String>, CommandError>>,
    ),
    BrowserTitle(
        Box<LeasedPageTitle>,
        oneshot::Sender<Result<(), CommandError>>,
    ),
    CallerBrowserEdit(
        BrowserEditPlan,
        oneshot::Sender<Result<(u64, PanelId, BrowserPanelState), CommandError>>,
    ),
    TerminalIncarnation(
        PanelId,
        oneshot::Sender<Result<Option<[u8; 16]>, CommandError>>,
    ),
    ReserveWorktreeBindings(
        ReservedWorktrees,
        oneshot::Sender<Result<WorktreeBindingReservation, CommandError>>,
    ),
    UseWorktree(
        WorktreeId,
        oneshot::Sender<Result<WorktreeBindingReservation, CommandError>>,
    ),
    /// Take the panels off a worktree that is being discarded, or without
    /// `commit` only try it. Answers the panels with work `agreed` does not
    /// cover; those stay.
    ReleaseWorktreePanels {
        worktree: WorktreeId,
        close: bool,
        agreed: BTreeMap<PanelId, Discard>,
        commit: bool,
        reply: oneshot::Sender<Result<BTreeSet<PanelId>, CommandError>>,
    },
    /// Say that Git starts to remove a worktree, or that it did not.
    SetWorktreeStatus {
        worktree: WorktreeId,
        status: WorktreeStatus,
        reply: oneshot::Sender<Result<(), CommandError>>,
    },
    PublishWorktree(
        Box<(
            WorktreeBindingReservation,
            crate::repository::worktrees::PublishedWorktree,
        )>,
        oneshot::Sender<Result<WorktreeId, CommandError>>,
    ),
    Subscribe(oneshot::Sender<Result<DocumentSubscription, CommandError>>),
    Resume(
        cate_model::EpochId,
        u64,
        oneshot::Sender<Result<DocumentResumeSubscription, CommandError>>,
    ),
    Flush(oneshot::Sender<Result<u64, CommandError>>),
    Shutdown(oneshot::Sender<Result<(), CommandError>>),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    key: OperationKey,
    digest: String,
    sequence: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TerminalIncarnation {
    id: [u8; 16],
    created: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(from = "StoredFile")]
struct Stored {
    format: u32,
    sequence: u64,
    document: Document,
    clients: BTreeMap<ClientId, u64>,
    /// Sum of the counters of retired clients.
    #[serde(default, skip_serializing_if = "is_zero")]
    retired: u64,
    /// Unix seconds of each client's last accepted mutation.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    seen: BTreeMap<ClientId, u64>,
    receipts: VecDeque<Receipt>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    terminal_incarnations: BTreeMap<PanelId, TerminalIncarnation>,
}
/// The on-disk form. As legacy normalized hand-edited state, unknown fields
/// are dropped, and malformed optional metadata is dropped instead of
/// quarantining the document. Dropped incarnations retire resume authority,
/// and dropped last-seen times restart at load. Core fields stay strict.
#[derive(Deserialize)]
struct StoredFile {
    format: u32,
    sequence: u64,
    document: Document,
    clients: BTreeMap<ClientId, u64>,
    #[serde(default)]
    retired: u64,
    #[serde(default)]
    seen: serde_json::Value,
    receipts: VecDeque<Receipt>,
    #[serde(default)]
    terminal_incarnations: serde_json::Value,
}
impl From<StoredFile> for Stored {
    fn from(file: StoredFile) -> Self {
        Self {
            format: file.format,
            sequence: file.sequence,
            document: file.document,
            clients: file.clients,
            retired: file.retired,
            seen: serde_json::from_value(file.seen).unwrap_or_default(),
            receipts: file.receipts,
            terminal_incarnations: serde_json::from_value(file.terminal_incarnations)
                .unwrap_or_default(),
        }
    }
}
fn is_zero(value: &u64) -> bool {
    *value == 0
}
fn is_reserved_client(client: &ClientId) -> bool {
    matches!(
        client.as_str(),
        REPOSITORY_CLIENT
            | AGENT_TITLE_CLIENT
            | BROWSER_TITLE_CLIENT
            | BROWSER_CALLER_CLIENT
            | AGENT_START_CLIENT
            | PANEL_CALLER_CLIENT
            | AGENT_CONTEXT_CLIENT
    )
}
fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}
impl Default for Stored {
    fn default() -> Self {
        Self {
            format: FORMAT,
            sequence: 0,
            document: Document::default(),
            clients: BTreeMap::new(),
            retired: 0,
            seen: BTreeMap::new(),
            receipts: VecDeque::new(),
            terminal_incarnations: BTreeMap::new(),
        }
    }
}
impl Stored {
    fn store(path: &Path) -> Result<JsonStore<Self>, StoreError> {
        JsonStore::new(path, MAX_STATE_BYTES, Self::valid)
    }

    fn valid(&self) -> bool {
        if self.format != FORMAT
            || self.document.validate().is_err()
            || self.clients.len() > CLIENTS
            || self.clients.values().any(|counter| *counter == 0)
            || self
                .clients
                .values()
                .try_fold(self.retired, |sum, counter| sum.checked_add(*counter))
                != Some(self.sequence)
            || self
                .seen
                .keys()
                .any(|client| !self.clients.contains_key(client))
            || self.receipts.len() != self.sequence.min(RECEIPTS as u64) as usize
        {
            return false;
        }
        let mut incarnation_ids = BTreeSet::new();
        if !self
            .terminal_incarnations
            .iter()
            .all(|(panel, incarnation)| {
                self.terminal_scope(panel).is_some()
                    && (1..=self.sequence).contains(&incarnation.created)
                    && incarnation_ids.insert(incarnation.id)
            })
        {
            return false;
        }
        let mut keys = BTreeSet::new();
        let mut counters = BTreeMap::new();
        for (index, receipt) in self.receipts.iter().enumerate() {
            if receipt.sequence != self.sequence - self.receipts.len() as u64 + index as u64 + 1
                || receipt.key.counter == 0
                || !keys.insert(receipt.key.clone())
                || receipt.digest.len() != 64
                || !receipt
                    .digest
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
                || self
                    .clients
                    .get(&receipt.key.client)
                    .is_none_or(|counter| receipt.key.counter > *counter)
            {
                return false;
            }
            if let Some(previous) = counters.insert(receipt.key.client.clone(), receipt.key.counter)
                && previous.checked_add(1) != Some(receipt.key.counter)
            {
                return false;
            }
        }
        counters
            .iter()
            .all(|(client, counter)| self.clients.get(client) == Some(counter))
    }

    /// Startup retirement: record a load time for clients without one, then
    /// retire every non-reserved client unseen for a week whose receipts have
    /// all been evicted. Its counter moves into `retired`.
    fn retire_idle_clients(&mut self, now: u64) -> usize {
        for client in self.clients.keys() {
            self.seen.entry(client.clone()).or_insert(now);
        }
        let idle: Vec<ClientId> = self
            .clients
            .keys()
            .filter(|client| {
                !is_reserved_client(client)
                    && now.saturating_sub(self.seen[*client]) >= CLIENT_RETIREMENT_SECONDS
                    && !self
                        .receipts
                        .iter()
                        .any(|receipt| &receipt.key.client == *client)
            })
            .cloned()
            .collect();
        for client in &idle {
            self.retired += self.clients.remove(client).expect("listed client");
            self.seen.remove(client);
        }
        idle.len()
    }

    fn terminal_scope(&self, panel: &PanelId) -> Option<(Option<&WorktreeId>, Option<&str>)> {
        let panel = self
            .document
            .panels
            .get(panel)
            .filter(|panel| panel.kind == PanelKind::Terminal)?;
        let worktree = panel.worktree.as_ref();
        let path = worktree
            .and_then(|id| self.document.worktrees.get(id))
            .filter(|tree| tree.status != WorktreeStatus::Creating)
            .map(|tree| tree.path.as_str());
        Some((worktree, path))
    }

    fn reconcile_terminal_incarnations(
        &mut self,
        before: &Self,
        replaced: &BTreeSet<PanelId>,
    ) -> Result<(), CommandError> {
        let mut incarnations = std::mem::take(&mut self.terminal_incarnations);
        incarnations.retain(|panel, _| {
            self.terminal_scope(panel)
                .is_some_and(|scope| before.terminal_scope(panel) == Some(scope))
                && !replaced.contains(panel)
        });
        let mut issued = before
            .terminal_incarnations
            .values()
            .map(|old| old.id)
            .collect::<BTreeSet<_>>();
        for panel in self.document.panels.keys() {
            if self.terminal_scope(panel).is_none() || incarnations.contains_key(panel) {
                continue;
            }
            let mut id = [0; 16];
            cate_foundation::fill_random(&mut id).map_err(|_| CommandError::PersistenceFailure)?;
            if !issued.insert(id) {
                return Err(CommandError::PersistenceFailure);
            }
            incarnations.insert(
                panel.clone(),
                TerminalIncarnation {
                    id,
                    created: self.sequence,
                },
            );
        }
        self.terminal_incarnations = incarnations;
        Ok(())
    }
}

impl RuntimeEndpoint {
    /// Consume the unique endpoint lease before accepting workspace operations.
    /// The owner inherits the epoch generated when this endpoint was acquired.
    /// No services/sessions are started; callers must supply actual guards.
    pub async fn start_document(
        self,
        guard: Arc<dyn DocumentGuard>,
    ) -> Result<DocumentTask, StoreError> {
        let epoch = self.epoch().clone();
        let endpoint = Arc::new(self);
        let loading_lease = endpoint.clone();
        let loaded = tokio::task::spawn_blocking(move || {
            let mut store =
                Stored::store(&loading_lease.paths().directory().join("document.json"))?;
            let other_format = store
                .set_aside_other_format("format", FORMAT)?
                .map(|(format, _)| format);
            let (state, quarantine) = match store.load()? {
                Load::Missing => (Stored::default(), None),
                Load::Value(mut state) => {
                    state.retire_idle_clients(unix_now());
                    // A runtime that stopped during a removal. The checkout is
                    // there, or missing like any other that went without Cate.
                    for worktree in state.document.worktrees.values_mut() {
                        if worktree.status == WorktreeStatus::Removing {
                            worktree.status = WorktreeStatus::Ready;
                        }
                    }
                    (state, None)
                }
                Load::Quarantined { path, .. } => (Stored::default(), Some(path)),
            };
            store.expire_quarantined_artifacts(
                QUARANTINE_RETAINED,
                QUARANTINE_MAX_AGE,
                std::time::SystemTime::now(),
            )?;
            let has_quarantine = quarantine.is_some() || store.has_quarantined_artifact()?;
            Ok::<_, StoreError>((store, state, quarantine, has_quarantine, other_format))
        })
        .await
        .map_err(|_| StoreError::Io(io::Error::other("document load worker failed")))??;
        let (store, state, quarantine, has_quarantine, other_format) = loaded;
        let warnings = if has_quarantine {
            vec![DocumentWarning::QuarantinedState]
        } else {
            Vec::new()
        };
        let notifications =
            crate::workspace_notifications::WorkspaceNotifications::new(epoch.clone());
        if let Some(format) = other_format {
            notifications.publish(
                cate_protocol::notification_rpc::WorkspaceWarning::DocumentOfOtherFormat { format },
            );
        }
        if has_quarantine {
            notifications
                .publish(cate_protocol::notification_rpc::WorkspaceWarning::DocumentQuarantined);
        }
        let (commands, receiver) = mpsc::channel(COMMANDS);
        let (events, _) = broadcast::channel(EVENTS);
        let owner = Owner {
            durable: state.sequence,
            state,
            epoch,
            guard,
            events,
            history: VecDeque::new(),
            history_bytes: 0,
            editor_reveals: BTreeMap::new(),
            editor_reveal_sequence: 0,
            warnings,
            problem: None,
            republish: false,
            worktree_reservation: (Weak::new(), ReservedWorktrees::None),
            worktree_uses: Vec::new(),
            notifications: notifications.clone(),
            storage: Storage {
                store: Arc::new(Mutex::new(store)),
                endpoint: endpoint.clone(),
            },
        };
        let task = tokio::spawn(owner.run(receiver));
        Ok(DocumentTask {
            endpoint,
            handle: DocumentHandle {
                commands,
                mutations_paused: Arc::new(Mutex::new(false)),
            },
            task,
            quarantine,
            notifications,
        })
    }
}

impl DocumentHandle {
    pub(crate) async fn reveal_editor(
        &self,
        panel: PanelId,
        path: FilePath,
        line: u32,
        column: Option<u32>,
    ) -> Result<(), CommandError> {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command::RevealEditor {
                panel,
                path,
                line,
                column,
                reply,
            })
            .await
            .map_err(|_| CommandError::Stopped)?;
        receive.await.map_err(|_| CommandError::Stopped)?
    }

    pub(crate) fn pause_mutations(&self) -> Result<(), CommandError> {
        *self
            .mutations_paused
            .lock()
            .map_err(|_| CommandError::Stopped)? = true;
        Ok(())
    }
    pub(crate) fn resume_mutations(&self) {
        if let Ok(mut paused) = self.mutations_paused.lock() {
            *paused = false;
        }
    }
    pub async fn apply(&self, mutation: DocumentMutation) -> Result<DocumentAck, CommandError> {
        self.apply_with_page_title(mutation, false).await
    }

    pub(crate) async fn apply_with_page_title(
        &self,
        mutation: DocumentMutation,
        page_title_authorized: bool,
    ) -> Result<DocumentAck, CommandError> {
        if is_reserved_client(&mutation.key.client) {
            return Err(CommandError::InvalidBatch(
                "reserved runtime document author".into(),
            ));
        }
        if mutation
            .batch
            .operations
            .iter()
            .any(|operation| matches!(operation, Operation::SetAutomaticTerminalTitle { .. }))
        {
            return Err(CommandError::InvalidBatch(
                "automatic terminal title requires a verified agent".into(),
            ));
        }
        fingerprint(&mutation.batch, MAX_BATCH_BYTES, false)?;
        let deadline = Instant::now() + GUARD_WAIT;
        loop {
            let (reply, receive) = oneshot::channel();
            let command = Command::Apply(mutation.clone(), page_title_authorized, reply);
            self.enqueue_mutation(command)?;
            match receive.await.map_err(|_| CommandError::Stopped)? {
                Err(CommandError::InvalidBatch(reason))
                    if reason == GUARD_BUSY && Instant::now() < deadline =>
                {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                result => return result,
            }
        }
    }

    pub(in crate::workspace) async fn publish_agent_caption(
        &self,
        scope: AgentCaptionScope,
        title: String,
    ) -> Result<(), CommandError> {
        let (reply, receive) = oneshot::channel();
        self.enqueue_mutation(Command::AgentCaption(Box::new((scope, title)), reply))?;
        receive.await.map_err(|_| CommandError::Stopped)?
    }

    /// The armed relation context for the panel's prompt, compiled from the
    /// document as it is now; a `once` mode turns off once it is taken.
    pub(crate) async fn consume_relation_context(
        &self,
        request: RelationContextRequest,
    ) -> Result<Option<String>, CommandError> {
        let (reply, receive) = oneshot::channel();
        self.enqueue_mutation(Command::ConsumeRelationContext(Box::new(request), reply))?;
        receive.await.map_err(|_| CommandError::Stopped)?
    }

    /// Create the terminal panel a CLI-started agent runs in, placed by
    /// `plan` against the document as it is when the change applies.
    pub(crate) async fn create_agent_panel(
        &self,
        plan: AgentPanelPlan,
    ) -> Result<PanelId, CommandError> {
        self.create_panel_as(plan, AGENT_START_CLIENT).await
    }

    /// Create a terminal whose session is not reserved for an agent.
    pub(crate) async fn create_shell_panel(
        &self,
        plan: AgentPanelPlan,
    ) -> Result<PanelId, CommandError> {
        self.create_panel_as(plan, PANEL_CALLER_CLIENT).await
    }

    async fn create_panel_as(
        &self,
        plan: AgentPanelPlan,
        author: &'static str,
    ) -> Result<PanelId, CommandError> {
        let (reply, receive) = oneshot::channel();
        self.enqueue_mutation(Command::CreateAgentPanel(plan, author, reply))?;
        receive.await.map_err(|_| CommandError::Stopped)?
    }

    /// Apply panel changes a terminal asked for.
    pub(crate) async fn apply_as_caller(&self, batch: Batch) -> Result<DocumentAck, CommandError> {
        let (reply, receive) = oneshot::channel();
        self.enqueue_mutation(Command::CallerBatch(batch, reply))?;
        receive.await.map_err(|_| CommandError::Stopped)?
    }

    /// Replace the Editor record `before` with `after`.
    pub(crate) async fn move_editor(
        &self,
        panel: PanelId,
        before: Panel,
        after: Panel,
        discard: bool,
    ) -> Result<(), CommandError> {
        let (reply, receive) = oneshot::channel();
        self.enqueue_mutation(Command::MoveEditor {
            panel,
            records: Box::new((before, after)),
            discard,
            reply,
        })?;
        receive.await.map_err(|_| CommandError::Stopped)?
    }

    pub(crate) async fn publish_browser_title(
        &self,
        title: LeasedPageTitle,
    ) -> Result<(), CommandError> {
        let (reply, receive) = oneshot::channel();
        self.enqueue_mutation(Command::BrowserTitle(Box::new(title), reply))?;
        receive.await.map_err(|_| CommandError::Stopped)?
    }

    /// Apply one Browser tab edit planned against the document as it is when
    /// the change applies. Replies with the resulting sequence and tab state.
    pub(crate) async fn edit_browser_as_caller(
        &self,
        plan: BrowserEditPlan,
    ) -> Result<(u64, PanelId, BrowserPanelState), CommandError> {
        let (reply, receive) = oneshot::channel();
        self.enqueue_mutation(Command::CallerBrowserEdit(plan, reply))?;
        receive.await.map_err(|_| CommandError::Stopped)?
    }

    pub async fn reserve_worktree_bindings(
        &self,
    ) -> Result<WorktreeBindingReservation, CommandError> {
        self.reserve_worktrees(ReservedWorktrees::Every).await
    }

    /// One holder at a time, which alone changes the worktree records.
    pub(crate) async fn reserve_worktrees(
        &self,
        worktrees: ReservedWorktrees,
    ) -> Result<WorktreeBindingReservation, CommandError> {
        let (reply, receive) = oneshot::channel();
        self.enqueue_mutation(Command::ReserveWorktreeBindings(worktrees, reply))?;
        receive.await.map_err(|_| CommandError::Stopped)?
    }

    /// For a program that starts in `worktree`: nobody reserves that one until
    /// it has started. Refused while somebody does; any number start at once.
    pub(crate) async fn use_worktree(
        &self,
        worktree: &WorktreeId,
    ) -> Result<WorktreeBindingReservation, CommandError> {
        let (reply, receive) = oneshot::channel();
        self.enqueue_mutation(Command::UseWorktree(worktree.clone(), reply))?;
        receive.await.map_err(|_| CommandError::Stopped)?
    }

    /// Which panels of `worktree` hold a running program or unsaved edits that
    /// `agreed` does not cover, if they were closed, or moved without `close`.
    pub(crate) async fn check_worktree_panels(
        &self,
        worktree: &WorktreeId,
        close: bool,
        agreed: &BTreeMap<PanelId, Discard>,
    ) -> Result<BTreeSet<PanelId>, CommandError> {
        self.worktree_panels(worktree, close, agreed, false).await
    }

    /// Close or move the panels of `worktree`, whose checkout is gone. Answers
    /// those that stay because they gained work `agreed` does not cover.
    pub(crate) async fn release_worktree_panels(
        &self,
        worktree: &WorktreeId,
        close: bool,
        agreed: &BTreeMap<PanelId, Discard>,
    ) -> Result<BTreeSet<PanelId>, CommandError> {
        self.worktree_panels(worktree, close, agreed, true).await
    }

    async fn worktree_panels(
        &self,
        worktree: &WorktreeId,
        close: bool,
        agreed: &BTreeMap<PanelId, Discard>,
        commit: bool,
    ) -> Result<BTreeSet<PanelId>, CommandError> {
        let deadline = Instant::now() + CLOSE_CHECK;
        loop {
            let (reply, receive) = oneshot::channel();
            self.enqueue_mutation(Command::ReleaseWorktreePanels {
                worktree: worktree.clone(),
                close,
                agreed: agreed.clone(),
                commit,
                reply,
            })?;
            match receive.await.map_err(|_| CommandError::Stopped)? {
                Err(CommandError::InvalidBatch(reason))
                    if reason == GUARD_BUSY && Instant::now() < deadline =>
                {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                result => return result,
            }
        }
    }

    /// Show every client whether `worktree` is being removed. For the holder
    /// of the worktree reservation.
    pub(crate) async fn set_worktree_status(
        &self,
        worktree: &WorktreeId,
        status: WorktreeStatus,
    ) -> Result<(), CommandError> {
        let (reply, receive) = oneshot::channel();
        self.enqueue_mutation(Command::SetWorktreeStatus {
            worktree: worktree.clone(),
            status,
            reply,
        })?;
        receive.await.map_err(|_| CommandError::Stopped)?
    }

    pub(crate) async fn publish_worktree(
        &self,
        reservation: WorktreeBindingReservation,
        published: crate::repository::worktrees::PublishedWorktree,
    ) -> Result<WorktreeId, CommandError> {
        let (reply, receive) = oneshot::channel();
        self.enqueue_mutation(Command::PublishWorktree(
            Box::new((reservation, published)),
            reply,
        ))?;
        receive.await.map_err(|_| CommandError::Stopped)?
    }

    fn enqueue_mutation(&self, command: Command) -> Result<(), CommandError> {
        let paused = self
            .mutations_paused
            .lock()
            .map_err(|_| CommandError::Stopped)?;
        if *paused {
            return Err(CommandError::Stopped);
        }
        self.commands
            .try_send(command)
            .map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => CommandError::LimitExceeded,
                mpsc::error::TrySendError::Closed(_) => CommandError::Stopped,
            })
    }
    pub async fn snapshot(&self) -> Result<Arc<DocumentSnapshot>, CommandError> {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command::Snapshot(reply))
            .await
            .map_err(|_| CommandError::Stopped)?;
        receive.await.map_err(|_| CommandError::Stopped)
    }

    /// What a close of exactly `panels` would end, in their order. Changes
    /// nothing; the removal checks the same again.
    pub async fn prepare_close(
        &self,
        panels: Vec<PanelId>,
    ) -> Result<Vec<CloseBlocker>, CommandError> {
        let deadline = Instant::now() + CLOSE_CHECK;
        loop {
            let (reply, receive) = oneshot::channel();
            self.commands
                .send(Command::CloseBlockers(panels.clone(), reply))
                .await
                .map_err(|_| CommandError::Stopped)?;
            if let Some(blockers) = receive.await.map_err(|_| CommandError::Stopped)? {
                return Ok(blockers);
            }
            if Instant::now() >= deadline {
                return Err(CommandError::LimitExceeded);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Observe the current terminal binding's durable incarnation.
    /// This observation does not reserve the panel or grant launch authority.
    pub async fn durable_terminal_incarnation(
        &self,
        panel: PanelId,
    ) -> Result<Option<[u8; 16]>, CommandError> {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command::TerminalIncarnation(panel, reply))
            .await
            .map_err(|_| CommandError::Stopped)?;
        receive.await.map_err(|_| CommandError::Stopped)?
    }
    pub async fn subscribe(&self) -> Result<DocumentSubscription, CommandError> {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command::Subscribe(reply))
            .await
            .map_err(|_| CommandError::Stopped)?;
        receive.await.map_err(|_| CommandError::Stopped)?
    }
    pub async fn resume(
        &self,
        epoch: EpochId,
        after: u64,
    ) -> Result<DocumentResumeSubscription, CommandError> {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command::Resume(epoch, after, reply))
            .await
            .map_err(|_| CommandError::Stopped)?;
        receive.await.map_err(|_| CommandError::Stopped)?
    }
    pub async fn flush(&self) -> Result<u64, CommandError> {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command::Flush(reply))
            .await
            .map_err(|_| CommandError::Stopped)?;
        receive.await.map_err(|_| CommandError::Stopped)?
    }
    pub async fn shutdown(&self) -> Result<(), CommandError> {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command::Shutdown(reply))
            .await
            .map_err(|_| CommandError::Stopped)?;
        receive.await.map_err(|_| CommandError::Stopped)?
    }
}

struct Storage {
    store: Arc<Mutex<JsonStore<Stored>>>,
    endpoint: Arc<RuntimeEndpoint>,
}
impl Storage {
    async fn save(&self, state: Stored) -> Result<(), StoreError> {
        let store = self.store.clone();
        let lease = self.endpoint.clone();
        tokio::task::spawn_blocking(move || {
            // Native fsync cannot be cancelled mid-call. Keep writer exclusion
            // even if the awaiting actor is aborted while this worker runs.
            let _lease = lease;
            store
                .lock()
                .map_err(|_| StoreError::Io(io::Error::other("document store lock failed")))?
                .save(&state)
        })
        .await
        .map_err(|_| StoreError::Io(io::Error::other("document save worker failed")))?
    }

    /// Move an externally written document aside and bound retained evidence.
    async fn quarantine_external(&self) -> Result<External, StoreError> {
        let store = self.store.clone();
        let lease = self.endpoint.clone();
        tokio::task::spawn_blocking(move || {
            let _lease = lease;
            let mut store = store
                .lock()
                .map_err(|_| StoreError::Io(io::Error::other("document store lock failed")))?;
            let external = store.quarantine_external()?;
            if matches!(external, External::Quarantined(_)) {
                store.expire_quarantined_artifacts(
                    QUARANTINE_RETAINED,
                    QUARANTINE_MAX_AGE,
                    std::time::SystemTime::now(),
                )?;
            }
            Ok(external)
        })
        .await
        .map_err(|_| StoreError::Io(io::Error::other("document watch worker failed")))?
    }
}

struct Owner {
    state: Stored,
    epoch: EpochId,
    durable: u64,
    guard: Arc<dyn DocumentGuard>,
    storage: Storage,
    events: broadcast::Sender<DocumentEvent>,
    history: VecDeque<(DocumentEvent, usize)>,
    history_bytes: usize,
    editor_reveals: BTreeMap<PanelId, EditorRevealPosition>,
    editor_reveal_sequence: u64,
    warnings: Vec<DocumentWarning>,
    problem: Option<PersistenceProblem>,
    /// The file no longer holds the durable state and must be written again.
    republish: bool,
    worktree_reservation: (Weak<()>, ReservedWorktrees),
    /// Programs that start now, each with its worktree.
    worktree_uses: Vec<(Weak<()>, WorktreeId)>,
    notifications: crate::workspace_notifications::WorkspaceNotifications,
}
impl Owner {
    fn reveal_editor(
        &mut self,
        panel: PanelId,
        path: FilePath,
        line: u32,
        column: Option<u32>,
    ) -> Result<(), CommandError> {
        if self
            .state
            .document
            .panels
            .get(&panel)
            .and_then(|record| record.editor_file_path())
            .as_ref()
            != Some(&path)
        {
            return Err(CommandError::Gone(
                "the Editor no longer shows this file".into(),
            ));
        }
        let seq = self
            .editor_reveal_sequence
            .checked_add(1)
            .ok_or(CommandError::LimitExceeded)?;
        let reveal = EditorRevealRequest {
            panel: panel.clone(),
            path,
            line,
            column,
            seq,
        };
        let position = reveal.position();
        if !position.valid() {
            return Err(CommandError::InvalidBatch("invalid Editor position".into()));
        }
        self.editor_reveal_sequence = seq;
        self.editor_reveals.insert(panel, position);
        let _ = self.events.send(DocumentEvent::EditorReveal {
            epoch: self.epoch.clone(),
            reveal,
        });
        Ok(())
    }

    async fn reserve_worktree_bindings(
        &mut self,
        worktrees: ReservedWorktrees,
    ) -> Result<WorktreeBindingReservation, CommandError> {
        self.worktree_uses
            .retain(|(lease, _)| lease.strong_count() != 0);
        if self.reserved_worktrees().is_some()
            || self.worktree_uses.iter().any(|(_, id)| worktrees.holds(id))
        {
            return Err(CommandError::LimitExceeded);
        }
        let reservation = self.lease_worktree_bindings().await?;
        self.worktree_reservation = (Arc::downgrade(&reservation._lease), worktrees);
        Ok(reservation)
    }

    async fn use_worktree(
        &mut self,
        worktree: WorktreeId,
    ) -> Result<WorktreeBindingReservation, CommandError> {
        if (self.reserved_worktrees()).is_some_and(|reserved| reserved.holds(&worktree)) {
            return Err(CommandError::LimitExceeded);
        }
        let reservation = self.lease_worktree_bindings().await?;
        self.worktree_uses
            .retain(|(lease, _)| lease.strong_count() != 0);
        self.worktree_uses
            .push((Arc::downgrade(&reservation._lease), worktree));
        Ok(reservation)
    }

    fn reserved_worktrees(&self) -> Option<&ReservedWorktrees> {
        let (lease, worktrees) = &self.worktree_reservation;
        (lease.strong_count() != 0).then_some(worktrees)
    }

    async fn lease_worktree_bindings(
        &mut self,
    ) -> Result<WorktreeBindingReservation, CommandError> {
        if self.problem.is_some() || self.warnings.contains(&DocumentWarning::QuarantinedState) {
            return Err(CommandError::PersistenceBlocked);
        }
        self.flush().await?;
        Ok(WorktreeBindingReservation {
            document: Arc::new(self.state.document.clone()),
            _lease: Arc::new(()),
            _endpoint: self.storage.endpoint.clone(),
        })
    }

    fn release_worktree_panels(
        &mut self,
        worktree: &WorktreeId,
        close: bool,
        mut agreed: BTreeMap<PanelId, Discard>,
        commit: bool,
    ) -> Result<BTreeSet<PanelId>, CommandError> {
        use crate::repository::worktrees::discard::panel_operations;
        let document = &self.state.document;
        let (_, retired) = panel_operations(document, worktree, close, &BTreeSet::new());
        let newer: BTreeSet<_> = self
            .guard
            .close_blockers(document, &retired)
            .ok_or_else(|| CommandError::InvalidBatch(GUARD_BUSY.into()))?
            .into_iter()
            .filter(|blocker| {
                !agreed
                    .get(&blocker.panel)
                    .is_some_and(|answer| answer.covers(&blocker.stamp))
            })
            .map(|blocker| blocker.panel)
            .collect();
        let (operations, retired) = panel_operations(document, worktree, close, &newer);
        if operations.is_empty() {
            return Ok(newer);
        }
        agreed.retain(|panel, _| retired.contains(panel));
        let batch = Batch {
            operations,
            discard: agreed,
        };
        if commit {
            let key = self.next_key(REPOSITORY_CLIENT)?;
            let mutation = DocumentMutation {
                epoch: self.epoch.clone(),
                base_sequence: self.state.sequence,
                key,
                batch,
            };
            return self.apply(mutation, false, false, None).map(|_| newer);
        }
        let guard = Arc::clone(&self.guard);
        self.state
            .document
            .clone()
            .apply_batch(&batch, |change| guard.check(change))
            .map_err(|error| CommandError::InvalidBatch(error.to_string()))
            .map(|_| newer)
    }

    fn move_editor(
        &mut self,
        panel: PanelId,
        (before, after): (Panel, Panel),
        discard: bool,
    ) -> Result<(), CommandError> {
        let document = &self.state.document;
        let ready = after.worktree.as_ref().is_none_or(|id| {
            document
                .worktrees
                .get(id)
                .is_some_and(|worktree| worktree.status == WorktreeStatus::Ready)
        });
        if document.panels.get(&panel) != Some(&before) || !ready {
            return Err(CommandError::Gone("the Editor or worktree changed".into()));
        }
        let mutation = DocumentMutation {
            epoch: self.epoch.clone(),
            base_sequence: self.state.sequence,
            key: self.next_key(REPOSITORY_CLIENT)?,
            batch: Batch {
                discard: discard
                    .then(|| (panel.clone(), Discard::Anything))
                    .into_iter()
                    .collect(),
                operations: vec![Operation::ReplacePanel {
                    id: panel,
                    panel: after,
                }],
            },
        };
        self.apply(mutation, false, false, None).map(drop)
    }

    /// The next operation key of a reserved author.
    fn next_key(&self, client: &str) -> Result<OperationKey, CommandError> {
        let client = ClientId::new(client).expect("valid reserved client ID");
        let counter = self
            .state
            .clients
            .get(&client)
            .copied()
            .unwrap_or_default()
            .checked_add(1)
            .ok_or(CommandError::LimitExceeded)?;
        Ok(OperationKey { client, counter })
    }

    fn set_worktree_status(
        &mut self,
        id: WorktreeId,
        status: WorktreeStatus,
    ) -> Result<(), CommandError> {
        let Some(current) = self.state.document.worktrees.get(&id) else {
            return Ok(());
        };
        if current.status == status {
            return Ok(());
        }
        let worktree = cate_model::Worktree {
            status,
            ..current.clone()
        };
        let mutation = DocumentMutation {
            epoch: self.epoch.clone(),
            base_sequence: self.state.sequence,
            key: self.next_key(REPOSITORY_CLIENT)?,
            batch: Batch {
                operations: vec![Operation::SetWorktree { id, worktree }],
                discard: Default::default(),
            },
        };
        self.apply(mutation, false, true, None).map(|_| ())
    }

    async fn publish_worktree(
        &mut self,
        reservation: WorktreeBindingReservation,
        published: crate::repository::worktrees::PublishedWorktree,
    ) -> Result<WorktreeId, CommandError> {
        if !self
            .worktree_reservation
            .0
            .ptr_eq(&Arc::downgrade(&reservation._lease))
            || self.problem.is_some()
            || self.warnings.contains(&DocumentWarning::QuarantinedState)
        {
            return Err(CommandError::PersistenceBlocked);
        }
        let (id, worktree, archived) = published.into_document_record(&self.state.document);
        let current = self.state.document.worktrees.get(&id);
        let operation = if archived {
            let Some(current) = current else {
                return Ok(id);
            };
            if current.path != worktree.path
                || self
                    .state
                    .document
                    .panels
                    .values()
                    .any(|panel| panel.worktree.as_ref() == Some(&id))
            {
                return Err(CommandError::InvalidBatch(
                    "Git worktree still has a document binding".into(),
                ));
            }
            Operation::RemoveWorktree { id: id.clone() }
        } else {
            if current == Some(&worktree) {
                self.flush().await?;
                return Ok(id);
            }
            if current.is_some()
                || self
                    .state
                    .document
                    .worktrees
                    .values()
                    .any(|known| known.path == worktree.path)
            {
                return Err(CommandError::InvalidBatch(
                    "Git worktree already has a document identity".into(),
                ));
            }
            Operation::SetWorktree {
                id: id.clone(),
                worktree,
            }
        };
        let key = self.next_key(REPOSITORY_CLIENT)?;
        self.apply(
            DocumentMutation {
                epoch: self.epoch.clone(),
                base_sequence: self.state.sequence,
                key,
                batch: Batch {
                    operations: vec![operation],
                    discard: Default::default(),
                },
            },
            false,
            true,
            None,
        )?;
        self.flush().await?;
        Ok(id)
    }

    fn publish_agent_caption(
        &mut self,
        scope: AgentCaptionScope,
        title: String,
    ) -> Result<(), CommandError> {
        let panel = &scope.session.panel;
        if scope.session.epoch != self.epoch
            || !scope.current()
            || !self
                .state
                .terminal_incarnations
                .get(panel)
                .is_some_and(|incarnation| {
                    incarnation.id == scope.incarnation && incarnation.created <= self.durable
                })
            || !self.state.document.panels.get(panel).is_some_and(|panel| {
                panel.allows_automatic_terminal_title() && panel.title != title
            })
        {
            return Ok(());
        }
        let client = ClientId::new(AGENT_TITLE_CLIENT).expect("valid reserved client ID");
        let counter = self
            .state
            .clients
            .get(&client)
            .copied()
            .unwrap_or_default()
            .checked_add(1)
            .ok_or(CommandError::LimitExceeded)?;
        self.apply(
            DocumentMutation {
                epoch: self.epoch.clone(),
                base_sequence: self.state.sequence,
                key: OperationKey { client, counter },
                batch: Batch {
                    operations: vec![Operation::SetAutomaticTerminalTitle {
                        id: panel.clone(),
                        title,
                    }],
                    discard: Default::default(),
                },
            },
            false,
            false,
            Some(&scope),
        )?;
        Ok(())
    }

    fn consume_relation_context(
        &mut self,
        request: &RelationContextRequest,
    ) -> Result<Option<String>, CommandError> {
        use cate_model::relations::{RelationContextMode, armed_relation_context};
        let document = &self.state.document;
        let Some(text) = armed_relation_context(
            document,
            &request.panel,
            &request.workspace_root,
            request.delivered.as_deref(),
        ) else {
            return Ok(None);
        };
        if document
            .panels
            .get(&request.panel)
            .is_some_and(|panel| RelationContextMode::of(panel) == RelationContextMode::Once)
        {
            let client = ClientId::new(AGENT_CONTEXT_CLIENT).expect("valid reserved client ID");
            let counter = self
                .state
                .clients
                .get(&client)
                .copied()
                .unwrap_or_default()
                .checked_add(1)
                .ok_or(CommandError::LimitExceeded)?;
            self.apply(
                DocumentMutation {
                    epoch: self.epoch.clone(),
                    base_sequence: self.state.sequence,
                    key: OperationKey { client, counter },
                    batch: Batch {
                        operations: vec![Operation::SetRelationContextMode {
                            id: request.panel.clone(),
                            mode: RelationContextMode::Off,
                        }],
                        discard: Default::default(),
                    },
                },
                false,
                false,
                None,
            )?;
        }
        Ok(Some(text))
    }

    fn apply_as_caller(&mut self, batch: Batch) -> Result<DocumentAck, CommandError> {
        let mutation = DocumentMutation {
            epoch: self.epoch.clone(),
            base_sequence: self.state.sequence,
            key: self.next_key(PANEL_CALLER_CLIENT)?,
            batch,
        };
        self.apply(mutation, false, false, None)
    }

    fn create_agent_panel(
        &mut self,
        plan: AgentPanelPlan,
        author: &str,
    ) -> Result<PanelId, CommandError> {
        let key = self.next_key(author)?;
        let (panel, operations) = plan(&self.state.document, key.counter)?;
        self.apply(
            DocumentMutation {
                epoch: self.epoch.clone(),
                base_sequence: self.state.sequence,
                key,
                batch: Batch {
                    operations,
                    discard: Default::default(),
                },
            },
            false,
            false,
            None,
        )?;
        Ok(panel)
    }

    fn edit_browser_as_caller(
        &mut self,
        plan: BrowserEditPlan,
    ) -> Result<(u64, PanelId, BrowserPanelState), CommandError> {
        let (panel, operation) = plan(&self.state.document)?;
        let client = ClientId::new(BROWSER_CALLER_CLIENT).expect("valid reserved client ID");
        let counter = self
            .state
            .clients
            .get(&client)
            .copied()
            .unwrap_or_default()
            .checked_add(1)
            .ok_or(CommandError::LimitExceeded)?;
        self.apply(
            DocumentMutation {
                epoch: self.epoch.clone(),
                base_sequence: self.state.sequence,
                key: OperationKey { client, counter },
                batch: Batch {
                    operations: vec![Operation::EditBrowser {
                        id: panel.clone(),
                        operation,
                    }],
                    discard: Default::default(),
                },
            },
            false,
            false,
            None,
        )?;
        let state = self
            .state
            .document
            .panels
            .get(&panel)
            .and_then(|stored| BrowserPanelState::from_panel(stored).ok())
            .ok_or(CommandError::Stopped)?;
        Ok((self.state.sequence, panel, state))
    }

    fn publish_browser_title(&mut self, title: &LeasedPageTitle) -> Result<(), CommandError> {
        let (report, _owner) = title.current().ok_or(CommandError::Stopped)?;
        let target = &report.lease.target;
        if target.epoch != self.epoch {
            return Err(CommandError::StaleEpoch);
        }
        let stale = CommandError::StaleBase {
            current: self.state.sequence,
        };
        if target.sequence != self.state.sequence {
            return Err(stale);
        }
        let tab = self
            .state
            .document
            .panels
            .get(&target.panel)
            .and_then(|panel| BrowserPanelState::from_panel(panel).ok())
            .and_then(|state| {
                state
                    .tabs
                    .into_iter()
                    .find(|tab| tab.id == target.tab && tab.navigation == target.navigation)
            })
            .ok_or(stale)?;
        if tab.title == report.title {
            return Ok(());
        }
        let client = ClientId::new(BROWSER_TITLE_CLIENT).expect("valid reserved client ID");
        let counter = self
            .state
            .clients
            .get(&client)
            .copied()
            .unwrap_or_default()
            .checked_add(1)
            .ok_or(CommandError::LimitExceeded)?;
        self.apply(
            DocumentMutation {
                epoch: self.epoch.clone(),
                base_sequence: self.state.sequence,
                key: OperationKey { client, counter },
                batch: Batch {
                    operations: vec![Operation::EditBrowser {
                        id: target.panel.clone(),
                        operation: report.lease.title_operation(report.title.clone()),
                    }],
                    discard: Default::default(),
                },
            },
            true,
            false,
            None,
        )?;
        Ok(())
    }

    fn snapshot(&self) -> Arc<DocumentSnapshot> {
        Arc::new(DocumentSnapshot {
            epoch: self.epoch.clone(),
            sequence: self.state.sequence,
            durable_through: self.durable,
            document: self.state.document.clone(),
            client_counters: self.state.clients.clone(),
            retired_counters: self.state.retired,
            warnings: self.warnings.clone(),
            persistence_problem: self.problem,
            editor_reveals: self.editor_reveals.clone(),
        })
    }
    fn resume(&self, epoch: EpochId, after: u64) -> DocumentResumeSubscription {
        let retained = self
            .history
            .front()
            .and_then(|(event, _)| match event {
                DocumentEvent::Applied { sequence, .. } => sequence.checked_sub(1),
                _ => None,
            })
            .unwrap_or(self.state.sequence);
        let initial = if epoch == self.epoch && after >= retained && after <= self.state.sequence {
            DocumentInitial::Changes(Arc::new(DocumentChanges {
                epoch: self.epoch.clone(),
                after,
                sequence: self.state.sequence,
                durable_through: self.durable,
                changes: self
                    .history
                    .iter()
                    .filter_map(|(event, _)| match event {
                        DocumentEvent::Applied { sequence, .. } if *sequence > after => {
                            Some(event.clone())
                        }
                        _ => None,
                    })
                    .collect(),
                warnings: self.warnings.clone(),
                persistence_problem: self.problem,
                editor_reveals: self.editor_reveals.clone(),
            }))
        } else {
            DocumentInitial::Snapshot(self.snapshot())
        };
        DocumentResumeSubscription {
            initial,
            events: self.events.subscribe(),
        }
    }
    fn retain_change(&mut self, event: DocumentEvent) {
        let mut size = Fingerprint {
            hash: Sha256::new(),
            remaining: HISTORY_BYTES,
        };
        if serde_json::to_writer(&mut size, &event).is_err() {
            // Never bridge a gap if a future event exceeds the history budget.
            self.history.clear();
            self.history_bytes = 0;
            let _ = self.events.send(event);
            return;
        }
        let bytes = HISTORY_BYTES - size.remaining;
        while self.history.len() >= cate_protocol::document_rpc::MAX_DOCUMENT_HISTORY_CHANGES
            || self.history_bytes + bytes > HISTORY_BYTES
        {
            if let Some((_, bytes)) = self.history.pop_front() {
                self.history_bytes -= bytes;
            }
        }
        self.history_bytes += bytes;
        self.history.push_back((event.clone(), bytes));
        let _ = self.events.send(event);
    }
    fn apply(
        &mut self,
        mutation: DocumentMutation,
        page_title_authorized: bool,
        repository_publication: bool,
        caption_scope: Option<&AgentCaptionScope>,
    ) -> Result<DocumentAck, CommandError> {
        let digest = fingerprint(&mutation.batch, MAX_BATCH_BYTES, false)?;
        if let Some(receipt) = self
            .state
            .receipts
            .iter()
            .find(|receipt| receipt.key == mutation.key)
        {
            if receipt.digest != digest {
                return Err(CommandError::DuplicateConflict);
            }
            return Ok(DocumentAck {
                epoch: self.epoch.clone(),
                sequence: receipt.sequence,
                durable_through: self.durable,
                replayed: true,
            });
        }
        let counter = self
            .state
            .clients
            .get(&mutation.key.client)
            .copied()
            .unwrap_or(0);
        if mutation.key.counter != 0 && mutation.key.counter <= counter {
            return Err(CommandError::ReceiptExpired);
        }
        let expected = counter.checked_add(1).ok_or(CommandError::LimitExceeded)?;
        if mutation.key.counter != expected {
            return Err(CommandError::CounterGap { expected });
        }
        if mutation.epoch != self.epoch {
            return Err(CommandError::StaleEpoch);
        }
        if mutation.base_sequence != self.state.sequence {
            return Err(CommandError::StaleBase {
                current: self.state.sequence,
            });
        }
        let operations = &mutation.batch.operations;
        if (!page_title_authorized || operations.len() != 1)
            && operations.iter().any(|operation| {
                matches!(
                    operation,
                    Operation::EditBrowser {
                        operation: BrowserTabOperation::SetTitle { .. },
                        ..
                    }
                )
            })
        {
            return Err(CommandError::InvalidBatch(
                "browser title requires a single update from the current page driver".into(),
            ));
        }
        if self.problem.is_some() {
            return Err(CommandError::PersistenceBlocked);
        }
        if !self.state.clients.contains_key(&mutation.key.client)
            && self.state.clients.len() >= CLIENTS
        {
            return Err(CommandError::LimitExceeded);
        }
        let mut next = self.state.clone();
        let mut retired = None;
        next.document
            .apply_batch(&mutation.batch, |change| {
                retired = Some((change.removed.clone(), change.replaced.clone()));
                Ok(())
            })
            .map_err(|error| match error {
                DocumentError::Gone(reason) => CommandError::Gone(reason.into()),
                error => CommandError::InvalidBatch(error.to_string()),
            })?;
        let (known, changed) = (&self.state.document, &next.document);
        if !known.may_become(changed) {
            return Err(CommandError::InvalidBatch(
                "context flows into terminals and areas only".into(),
            ));
        }
        let reserved = self.reserved_worktrees().is_some_and(|reserved| {
            known.worktrees != changed.worktrees
                || changed.panels.iter().any(|(id, panel)| {
                    panel
                        .worktree
                        .as_ref()
                        .is_some_and(|worktree| reserved.holds(worktree))
                        && known.panels.get(id).and_then(|old| old.worktree.as_ref())
                            != panel.worktree.as_ref()
                })
        });
        let used = self.worktree_uses.iter().any(|(lease, id)| {
            lease.strong_count() != 0 && known.worktrees.get(id) != changed.worktrees.get(id)
        });
        if !repository_publication && (reserved || used) {
            return Err(CommandError::InvalidBatch(
                "worktree bindings are reserved".into(),
            ));
        }
        next.sequence = next
            .sequence
            .checked_add(1)
            .ok_or(CommandError::LimitExceeded)?;
        next.clients
            .insert(mutation.key.client.clone(), mutation.key.counter);
        next.seen.insert(mutation.key.client.clone(), unix_now());
        next.receipts.push_back(Receipt {
            key: mutation.key.clone(),
            digest,
            sequence: next.sequence,
        });
        if next.receipts.len() > RECEIPTS {
            next.receipts.pop_front();
        }
        let (removed, replaced) = retired.expect("validated batch change");
        next.reconcile_terminal_incarnations(&self.state, &replaced)?;
        fingerprint(&next, MAX_STATE_BYTES - 1, true)?;
        let prepared = (!repository_publication)
            .then(|| {
                self.guard
                    .prepare_mutation(
                        Change {
                            before: &self.state.document,
                            after: &next.document,
                            removed: &removed,
                            replaced: &replaced,
                            discard: &mutation.batch.discard,
                        },
                        &mutation,
                    )
                    .map_err(|error| match error {
                        DocumentError::TerminalCloseExpired => CommandError::TerminalCloseExpired,
                        other => CommandError::InvalidBatch(other.to_string()),
                    })
            })
            .transpose()?;
        if caption_scope.is_some_and(|scope| !scope.current()) {
            return Err(CommandError::StaleEpoch);
        }
        self.editor_reveals.retain(|panel, _| {
            self.state
                .document
                .panels
                .get(panel)
                .zip(next.document.panels.get(panel))
                .is_some_and(|(before, after)| {
                    before.worktree == after.worktree
                        && after.kind == PanelKind::Editor
                        && before.fields.get("filePath") == after.fields.get("filePath")
                })
        });
        self.state = next;
        if let Some(prepared) = prepared {
            prepared.commit();
        }
        self.retain_change(DocumentEvent::Applied {
            epoch: self.epoch.clone(),
            sequence: self.state.sequence,
            key: mutation.key,
            batch: mutation.batch,
        });
        Ok(DocumentAck {
            epoch: self.epoch.clone(),
            sequence: self.state.sequence,
            durable_through: self.durable,
            replayed: false,
        })
    }
    async fn flush(&mut self) -> Result<u64, CommandError> {
        if self.problem.is_some() {
            return Err(CommandError::PersistenceBlocked);
        }
        if self.durable == self.state.sequence && !self.republish {
            return Ok(self.durable);
        }
        let mut saved = self.storage.save(self.state.clone()).await;
        if matches!(saved, Err(StoreError::Conflict)) {
            // An edit landed after the last watch: keep it as evidence, retry once.
            saved = match self.storage.quarantine_external().await {
                Ok(external) => {
                    self.observe_external(&external);
                    self.storage.save(self.state.clone()).await
                }
                Err(error) => Err(error),
            };
        }
        match saved {
            Ok(()) => {
                self.republish = false;
                if self.durable != self.state.sequence {
                    self.durable = self.state.sequence;
                    let _ = self.events.send(DocumentEvent::Durable {
                        epoch: self.epoch.clone(),
                        through: self.durable,
                    });
                }
                Ok(self.durable)
            }
            Err(error) => {
                self.block(&error);
                Err(CommandError::PersistenceFailure)
            }
        }
    }
    /// An explicit flush retries a write that failed with an I/O error, so a
    /// cleared disk condition persists the accepted revision unchanged. Other
    /// problems need reconciliation or restart and stay blocked.
    async fn retry_flush(&mut self) -> Result<u64, CommandError> {
        let Some(PersistenceProblem::Io) = self.problem else {
            return self.flush().await;
        };
        self.problem = None;
        self.republish = true;
        let before = self.durable;
        let result = self.flush().await;
        if result.is_ok() {
            self.notifications.retract(
                cate_protocol::notification_rpc::WorkspaceWarning::DocumentPersistenceBlocked {
                    problem: PersistenceProblem::Io,
                },
            );
            // Durability is the recovery signal for live subscribers.
            if self.durable == before {
                let _ = self.events.send(DocumentEvent::Durable {
                    epoch: self.epoch.clone(),
                    through: self.durable,
                });
            }
        }
        result
    }
    fn observe_external(&mut self, external: &External) {
        if *external == External::Unchanged {
            return;
        }
        self.republish = true;
        if matches!(external, External::Quarantined(_))
            && !self.warnings.contains(&DocumentWarning::QuarantinedState)
        {
            self.warnings.push(DocumentWarning::QuarantinedState);
            self.notifications
                .publish(cate_protocol::notification_rpc::WorkspaceWarning::DocumentQuarantined);
        }
    }
    /// The runtime stays the document's single writer while it runs. An edit
    /// made by someone else is retained as quarantine evidence with the
    /// retained warning, then the authoritative state is written again.
    async fn reconcile_external(&mut self) {
        if self.problem.is_some() {
            return;
        }
        match self.storage.quarantine_external().await {
            Ok(external) => {
                self.observe_external(&external);
                if self.republish {
                    let _ = self.flush().await;
                }
            }
            Err(error) => self.block(&error),
        }
    }
    fn block(&mut self, error: &StoreError) {
        let problem = match error {
            StoreError::Conflict => PersistenceProblem::ExternalEdit,
            StoreError::DurabilityUnknown(_) => PersistenceProblem::UncertainDurability,
            _ => PersistenceProblem::Io,
        };
        self.problem = Some(problem);
        self.notifications.publish(
            cate_protocol::notification_rpc::WorkspaceWarning::DocumentPersistenceBlocked {
                problem,
            },
        );
        let _ = self.events.send(DocumentEvent::PersistenceBlocked {
            epoch: self.epoch.clone(),
            problem,
        });
    }
    async fn run(mut self, mut commands: mpsc::Receiver<Command>) -> Result<(), CommandError> {
        let mut due = None;
        let mut watch = Instant::now() + EXTERNAL_CHECK;
        loop {
            tokio::select! {
                command = commands.recv() => {
                    match command {
                        Some(Command::Apply(mutation, page_title_authorized, reply)) => {
                            let result = self.apply(mutation, page_title_authorized, false, None);
                            if self.state.sequence > self.durable && self.problem.is_none() && due.is_none() { due = Some(Instant::now() + FLUSH_DELAY); }
                            let _ = reply.send(result);
                        }
                        Some(Command::AgentCaption(caption, reply)) => {
                            let (scope, title) = *caption;
                            let result = self.publish_agent_caption(scope, title);
                            if self.state.sequence > self.durable && self.problem.is_none() && due.is_none() { due = Some(Instant::now() + FLUSH_DELAY); }
                            let _ = reply.send(result);
                        }
                        Some(Command::ConsumeRelationContext(request, reply)) => {
                            let result = self.consume_relation_context(&request);
                            if self.state.sequence > self.durable && self.problem.is_none() && due.is_none() { due = Some(Instant::now() + FLUSH_DELAY); }
                            let _ = reply.send(result);
                        }
                        Some(Command::BrowserTitle(title, reply)) => {
                            let result = self.publish_browser_title(&title);
                            if self.state.sequence > self.durable && self.problem.is_none() && due.is_none() { due = Some(Instant::now() + FLUSH_DELAY); }
                            let _ = reply.send(result);
                        }
                        Some(Command::Snapshot(reply)) => { let _ = reply.send(self.snapshot()); }
                        Some(Command::CloseBlockers(panels, reply)) => {
                            let closing = panels.iter().cloned().collect();
                            let blockers = self.guard.close_blockers(&self.state.document, &closing).map(|mut blockers| {
                                blockers.sort_by_key(|blocker| panels.iter().position(|panel| *panel == blocker.panel));
                                blockers
                            });
                            let _ = reply.send(blockers);
                        }
                        Some(Command::RevealEditor { panel, path, line, column, reply }) => {
                            let _ = reply.send(self.reveal_editor(panel, path, line, column));
                        }
                        Some(Command::MoveEditor { panel, records, discard, reply }) => {
                            let result = self.move_editor(panel, *records, discard);
                            if self.state.sequence > self.durable && self.problem.is_none() && due.is_none() { due = Some(Instant::now() + FLUSH_DELAY); }
                            let _ = reply.send(result);
                        }
                        Some(Command::CallerBatch(batch, reply)) => {
                            let result = self.apply_as_caller(batch);
                            if self.state.sequence > self.durable && self.problem.is_none() && due.is_none() { due = Some(Instant::now() + FLUSH_DELAY); }
                            let _ = reply.send(result);
                        }
                        Some(Command::CreateAgentPanel(plan, author, reply)) => {
                            let result = self.create_agent_panel(plan, author);
                            if self.state.sequence > self.durable && self.problem.is_none() && due.is_none() { due = Some(Instant::now() + FLUSH_DELAY); }
                            let _ = reply.send(result);
                        }
                        Some(Command::CallerBrowserEdit(plan, reply)) => {
                            let result = self.edit_browser_as_caller(plan);
                            if self.state.sequence > self.durable && self.problem.is_none() && due.is_none() { due = Some(Instant::now() + FLUSH_DELAY); }
                            let _ = reply.send(result);
                        }
                        Some(Command::TerminalIncarnation(panel, reply)) => {
                            let result = if self.problem.is_some() {
                                Err(CommandError::PersistenceBlocked)
                            } else {
                                Ok(self.state.terminal_incarnations.get(&panel)
                                    .filter(|incarnation| incarnation.created <= self.durable)
                                    .map(|incarnation| incarnation.id))
                            };
                            let _ = reply.send(result);
                        }
                        Some(Command::ReserveWorktreeBindings(worktrees, reply)) => {
                            let result = self.reserve_worktree_bindings(worktrees).await;
                            if result.is_ok() { due = None; }
                            let _ = reply.send(result);
                        }
                        Some(Command::UseWorktree(worktree, reply)) => {
                            let result = self.use_worktree(worktree).await;
                            if result.is_ok() { due = None; }
                            let _ = reply.send(result);
                        }
                        Some(Command::ReleaseWorktreePanels { worktree, close, agreed, commit, reply }) => {
                            let result = self.release_worktree_panels(&worktree, close, agreed, commit);
                            if commit && result.is_ok() {
                                due.get_or_insert(Instant::now() + FLUSH_DELAY);
                            }
                            let _ = reply.send(result);
                        }
                        Some(Command::SetWorktreeStatus { worktree, status, reply }) => {
                            let result = self.set_worktree_status(worktree, status);
                            if result.is_ok() {
                                due.get_or_insert(Instant::now() + FLUSH_DELAY);
                            }
                            let _ = reply.send(result);
                        }
                        Some(Command::PublishWorktree(publication, reply)) => {
                            let (reservation, published) = *publication;
                            let result = self.publish_worktree(reservation, published).await;
                            if result.is_ok() { due = None; }
                            let _ = reply.send(result);
                        }
                        Some(Command::Subscribe(reply)) => {
                            let result = if self.events.receiver_count() >= CLIENTS { Err(CommandError::LimitExceeded) }
                                else { Ok(DocumentSubscription { snapshot: self.snapshot(), events: self.events.subscribe() }) };
                            let _ = reply.send(result);
                        }
                        Some(Command::Resume(epoch, after, reply)) => {
                            let result = if self.events.receiver_count() >= CLIENTS { Err(CommandError::LimitExceeded) }
                                else { Ok(self.resume(epoch, after)) };
                            let _ = reply.send(result);
                        }
                        Some(Command::Flush(reply)) => { let result = self.retry_flush().await; due = None; let _ = reply.send(result); }
                        Some(Command::Shutdown(reply)) => { let result = self.retry_flush().await.map(|_| ()); let _ = reply.send(result.clone()); return result; }
                        None => return self.flush().await.map(|_| ()),
                    }
                }
                _ = sleep_until(due.unwrap_or_else(Instant::now)), if due.is_some() => {
                    let _ = self.flush().await;
                    due = None;
                }
                _ = sleep_until(watch) => {
                    self.reconcile_external().await;
                    watch = Instant::now() + EXTERNAL_CHECK;
                }
            }
        }
    }
}

struct Fingerprint {
    hash: Sha256,
    remaining: usize,
}
impl Write for Fingerprint {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.remaining {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "document size limit",
            ));
        }
        self.remaining -= bytes.len();
        self.hash.update(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Keep persisted receipt digests comparable across JSON encoder updates.
struct ReceiptFormatter;

impl serde_json::ser::Formatter for ReceiptFormatter {
    fn write_f32<W: Write + ?Sized>(&mut self, writer: &mut W, value: f32) -> io::Result<()> {
        writer.write_all(ryu::Buffer::new().format_finite(value).as_bytes())
    }

    fn write_f64<W: Write + ?Sized>(&mut self, writer: &mut W, value: f64) -> io::Result<()> {
        writer.write_all(ryu::Buffer::new().format_finite(value).as_bytes())
    }
}

fn fingerprint<T: Serialize>(
    value: &T,
    limit: usize,
    pretty: bool,
) -> Result<String, CommandError> {
    let mut writer = Fingerprint {
        hash: Sha256::new(),
        remaining: limit,
    };
    let result = if pretty {
        serde_json::to_writer_pretty(&mut writer, value)
    } else {
        value.serialize(&mut serde_json::Serializer::with_formatter(
            &mut writer,
            ReceiptFormatter,
        ))
    };
    result.map_err(|_| CommandError::LimitExceeded)?;
    Ok(writer
        .hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::{Batch, DockId, Panel, PlacementTarget, WindowId};
    use cate_protocol::{
        terminal_rpc::SessionId,
        trust_rpc::{TrustCursor, TrustHealth, TrustSnapshot},
    };

    struct Accept;
    impl DocumentGuard for Accept {
        fn check(&self, _: Change<'_>) -> Result<(), DocumentError> {
            Ok(())
        }
    }

    /// A document of the Cate before windows were lists, as that one wrote it,
    /// and one of a Cate to come: both are kept as they are.
    #[tokio::test]
    async fn a_document_of_another_format_is_kept_and_the_workspace_starts_empty_and_editable() {
        use cate_protocol::notification_rpc::WorkspaceWarning;
        use std::os::unix::fs::PermissionsExt;
        let old = include_bytes!("../../../../fixtures/workspace/document-format-1.json");
        for (format, bytes) in [
            (1, &old[..]),
            (FORMAT + 1, br#"{"format":3,"document":{"places":[]}}"#),
        ] {
            let fixture = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
            let root = fixture.root().join("p");
            std::fs::create_dir(&root).unwrap();
            let config = crate::EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
            let endpoint = config.acquire_local_endpoint().unwrap();
            let file = endpoint.paths().directory().join("document.json");
            let kept = file.with_file_name(format!("document.json.format-{format}"));
            std::fs::write(&file, bytes).unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();

            let task = endpoint.start_document(Arc::new(Accept)).await.unwrap();
            let opened = task.handle.snapshot().await.unwrap();
            assert_eq!(
                (opened.sequence, &opened.document),
                (0, &Document::default())
            );
            assert_eq!(opened.warnings, []);
            assert_eq!(
                task.notifications.warnings(),
                [WorkspaceWarning::DocumentOfOtherFormat { format }]
            );
            assert_eq!(std::fs::read(&kept).unwrap(), bytes);
            let panel = PanelId::new("terminal").unwrap();
            task.handle
                .apply(DocumentMutation {
                    epoch: opened.epoch.clone(),
                    base_sequence: 0,
                    key: OperationKey {
                        client: ClientId::new("fixture").unwrap(),
                        counter: 1,
                    },
                    batch: Batch {
                        operations: vec![Operation::CreatePanel {
                            id: panel.clone(),
                            panel: Panel {
                                kind: PanelKind::Terminal,
                                title: "terminal".into(),
                                canvas: None,
                                worktree: None,
                                fields: Default::default(),
                            },
                            target: PlacementTarget::window(WindowId::main()),
                        }],
                        discard: Default::default(),
                    },
                })
                .await
                .unwrap();
            task.handle.shutdown().await.unwrap();
            task.task.await.unwrap().unwrap();
            drop((task.handle, task.endpoint));

            // The next start finds what this one wrote and has nothing to tell.
            let task = config
                .acquire_local_endpoint()
                .unwrap()
                .start_document(Arc::new(Accept))
                .await
                .unwrap();
            let opened = task.handle.snapshot().await.unwrap();
            assert!(opened.document.panels.contains_key(&panel));
            assert_eq!(task.notifications.warnings(), []);
            assert_eq!(std::fs::read(&kept).unwrap(), bytes);
            task.handle.shutdown().await.unwrap();
            task.task.await.unwrap().unwrap();
        }
    }

    #[tokio::test]
    async fn a_reserved_worktree_keeps_only_its_own_bindings_and_starts() {
        let fixture = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().join("p");
        std::fs::create_dir(&root).unwrap();
        let task = crate::EngineConfig::new(&root, &fixture.root().join("d"))
            .unwrap()
            .acquire_local_endpoint()
            .unwrap()
            .start_document(Arc::new(Accept))
            .await
            .unwrap();
        let epoch = task.endpoint.epoch().clone();
        let handle = &task.handle;
        let worktree = |name: &str| WorktreeId::new(name).unwrap();
        let set = |name: &str, label: &str| Operation::SetWorktree {
            id: worktree(name),
            worktree: cate_model::Worktree {
                path: root.join(name).to_str().unwrap().into(),
                color: String::new(),
                label: Some(label.into()),
                pr_number: None,
                status: WorktreeStatus::Ready,
            },
        };
        let apply = |counter, operations| {
            handle.apply(DocumentMutation {
                epoch: epoch.clone(),
                base_sequence: counter - 1,
                key: OperationKey {
                    client: ClientId::new("reservation-fixture").unwrap(),
                    counter,
                },
                batch: Batch {
                    operations,
                    discard: Default::default(),
                },
            })
        };
        let panel = PanelId::new("terminal").unwrap();
        let bind = |name: &str| {
            vec![Operation::SetPanelWorktree {
                id: panel.clone(),
                worktree: Some(worktree(name)),
            }]
        };
        let create = Operation::CreatePanel {
            id: panel.clone(),
            panel: Panel {
                kind: PanelKind::Terminal,
                title: "terminal".into(),
                canvas: None,
                worktree: None,
                fields: Default::default(),
            },
            target: PlacementTarget::window(WindowId::main()),
        };
        apply(1, vec![set("gone", ""), set("kept", ""), create])
            .await
            .unwrap();
        let reserve = |worktrees| handle.reserve_worktrees(worktrees);
        let full = |result: Result<WorktreeBindingReservation, CommandError>| {
            assert!(matches!(result, Err(CommandError::LimitExceeded)));
        };
        let blocked = |result: Result<DocumentAck, CommandError>| {
            let reserved = CommandError::InvalidBatch("worktree bindings are reserved".into());
            assert_eq!(result.unwrap_err(), reserved);
        };

        let gone = reserve(ReservedWorktrees::One(worktree("gone")))
            .await
            .unwrap();
        full(handle.use_worktree(&worktree("gone")).await);
        blocked(apply(2, bind("gone")).await);
        blocked(apply(2, vec![set("kept", "renamed")]).await);
        // The other one: programs start there, two at once, and panels move in.
        let first = handle.use_worktree(&worktree("kept")).await.unwrap();
        let second = handle.use_worktree(&worktree("kept")).await.unwrap();
        apply(2, bind("kept")).await.unwrap();
        // One change at a time, also of another worktree.
        full(reserve(ReservedWorktrees::None).await);
        drop(gone);

        // A change waits for what starts in its own worktree only.
        full(reserve(ReservedWorktrees::One(worktree("kept"))).await);
        full(reserve(ReservedWorktrees::Every).await);
        blocked(apply(3, vec![set("kept", "renamed")]).await);
        drop(
            reserve(ReservedWorktrees::One(worktree("gone")))
                .await
                .unwrap(),
        );
        drop((first, second));
        let kept = reserve(ReservedWorktrees::One(worktree("kept")))
            .await
            .unwrap();
        full(handle.use_worktree(&worktree("kept")).await);
        drop(kept);

        // Adding a worktree holds up none of those there are.
        let adding = reserve(ReservedWorktrees::None).await.unwrap();
        drop(handle.use_worktree(&worktree("gone")).await.unwrap());
        apply(3, bind("gone")).await.unwrap();
        drop(adding);
        apply(4, vec![set("kept", "renamed")]).await.unwrap();
        task.handle.shutdown().await.unwrap();
        task.task.await.unwrap().unwrap();
    }

    #[test]
    fn document_receipts_keep_the_digest_of_preupgrade_float_batches() {
        let batch = Batch {
            operations: vec![Operation::SetSplitRatios {
                split: DockId::new("audit-split").unwrap(),
                ratios: vec![1e16, 1.0],
            }],
            discard: Default::default(),
        };
        assert_eq!(
            fingerprint(&batch, MAX_BATCH_BYTES, false).unwrap(),
            "090ea4be7ebf5303b3c8f2f2c5a79573e27aad95370b5d6be16af39ea4735e59"
        );
    }

    #[tokio::test]
    async fn automatic_terminal_caption_fences_retired_conversations_and_incarnations() {
        let fixture = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().join("p");
        std::fs::create_dir(&root).unwrap();
        let config = crate::EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
        let task = config
            .acquire_local_endpoint()
            .unwrap()
            .start_document(Arc::new(Accept))
            .await
            .unwrap();
        let epoch = task.endpoint.epoch().clone();
        let panel = PanelId::new("terminal").unwrap();
        let applied = task
            .handle
            .apply(DocumentMutation {
                epoch: epoch.clone(),
                base_sequence: 0,
                key: OperationKey {
                    client: ClientId::new("caption-test").unwrap(),
                    counter: 1,
                },
                batch: Batch {
                    operations: vec![Operation::CreatePanel {
                        id: panel.clone(),
                        panel: Panel {
                            kind: PanelKind::Terminal,
                            title: "Terminal".into(),
                            canvas: None,
                            worktree: None,
                            fields: Default::default(),
                        },
                        target: PlacementTarget::window(WindowId::main()),
                    }],
                    discard: Default::default(),
                },
            })
            .await
            .unwrap();
        task.handle.flush().await.unwrap();
        let incarnation = task
            .handle
            .durable_terminal_incarnation(panel.clone())
            .await
            .unwrap()
            .unwrap();
        let trust_cursor = TrustCursor {
            epoch: epoch.clone(),
            revision: 1,
        };
        let (trust, _) = watch::channel(TrustSnapshot {
            cursor: trust_cursor.clone(),
            trusted: true,
            decided: true,
            health: TrustHealth::Ready,
        });
        let scope = |incarnation, current| AgentCaptionScope {
            session: SessionId {
                epoch: epoch.clone(),
                panel: panel.clone(),
                generation: 1,
            },
            incarnation,
            open: Arc::new(AtomicBool::new(true)),
            stopping: Arc::new(AtomicBool::new(false)),
            current_conversation: Arc::new(AtomicBool::new(current)),
            trust: trust.subscribe(),
            expected_trust: trust_cursor.clone(),
        };
        let mut retired_incarnation = incarnation;
        retired_incarnation[0] ^= 1;
        for stale in [scope(incarnation, false), scope(retired_incarnation, true)] {
            task.handle
                .publish_agent_caption(stale, "Stale caption".into())
                .await
                .unwrap();
        }
        assert_eq!(
            task.handle.snapshot().await.unwrap().sequence,
            applied.sequence
        );
        task.handle
            .publish_agent_caption(scope(incarnation, true), "Verified caption".into())
            .await
            .unwrap();
        let current = task.handle.snapshot().await.unwrap();
        assert_eq!(current.sequence, applied.sequence + 1);
        assert_eq!(current.document.panels[&panel].title, "Verified caption");
        task.handle.shutdown().await.unwrap();
        task.task.await.unwrap().unwrap();
    }
}
