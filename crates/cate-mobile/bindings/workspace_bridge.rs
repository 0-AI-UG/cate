use crate::{
    MobileNavigation, MobileTerminalConversationInterruptPhase,
    MobileTerminalConversationPromptPhase, MobileTerminalConversationPromptSnapshot,
    MobileTerminalConversationPromptState, MobileTerminalConversationSnapshot,
    MobileTerminalConversationState, MobileTerminalCopyResult, MobileTerminalFindState,
    MobileTerminalHistoryAction, MobileTerminalResumeState, MobileTerminalState,
    MobileWorkspaceControl, MobileWorkspaceSession, MobileWorkspaceSync,
    bridge::{SceneNavigation, WorkspaceLocation, scene_id},
    mobile_terminal_rows,
};
use cate_client::{
    DocumentConnectionId, DocumentConnectionState, TerminalInputEvent, TerminalKey,
    TerminalKeyEvent, TerminalKeyPhase, TrustState, terminal_modifiers,
};
use cate_model::{
    Batch, ClientId, EpochId, Operation, PanelId, PanelKind, Relation, RelationId, RelationKind,
    WorktreeId, WorktreeStatus,
};
use cate_protocol::{
    PersistenceProblem, agent_rpc::ConversationRole, notification_rpc::WorkspaceWarning,
    runtime_rpc::KeepAwake, terminal_rpc::TerminalSearchDirection, terminal_screen::Cursor,
};
use std::{
    collections::BTreeMap,
    fmt,
    sync::{Arc, Mutex, Weak},
};

#[derive(Debug, uniffi::Error)]
pub enum WorkspaceControlError {
    InvalidOpen,
    Retired,
    DecisionUnavailable,
    SynchronizationFailed,
    TransportFailed,
}

impl fmt::Display for WorkspaceControlError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::InvalidOpen => "Invalid workspace open",
            Self::Retired => "Workspace connection has retired",
            Self::DecisionUnavailable => "Workspace trust decision is unavailable",
            Self::SynchronizationFailed => "Workspace synchronization failed",
            Self::TransportFailed => "Workspace transport failed",
        })
    }
}

impl std::error::Error for WorkspaceControlError {}

#[derive(uniffi::Enum)]
pub enum WorkspaceDocumentState {
    Disconnected,
    Synchronizing,
    Live,
    Blocked,
}

impl From<DocumentConnectionState> for WorkspaceDocumentState {
    fn from(state: DocumentConnectionState) -> Self {
        match state {
            DocumentConnectionState::Disconnected => Self::Disconnected,
            DocumentConnectionState::Synchronizing => Self::Synchronizing,
            DocumentConnectionState::Live => Self::Live,
            DocumentConnectionState::Blocked => Self::Blocked,
        }
    }
}

#[derive(uniffi::Enum)]
pub enum WorkspaceTrustState {
    Disconnected,
    Synchronizing,
    AwaitingDecision,
    Changing,
    Untrusted,
    Trusted,
    Blocked,
    Stopped,
}

impl From<TrustState> for WorkspaceTrustState {
    fn from(state: TrustState) -> Self {
        match state {
            TrustState::Disconnected => Self::Disconnected,
            TrustState::Synchronizing => Self::Synchronizing,
            TrustState::AwaitingDecision => Self::AwaitingDecision,
            TrustState::Changing => Self::Changing,
            TrustState::Untrusted => Self::Untrusted,
            TrustState::Trusted => Self::Trusted,
            TrustState::Blocked => Self::Blocked,
            TrustState::Stopped => Self::Stopped,
        }
    }
}

#[derive(uniffi::Record)]
pub struct WorkspaceControlSnapshot {
    pub document: WorkspaceDocumentState,
    pub trust: WorkspaceTrustState,
    pub confirmed_sequence: Option<u64>,
    pub can_choose_initial_trust: bool,
    pub ready: bool,
}

#[derive(uniffi::Enum)]
pub enum WorkspaceStorageWarning {
    DocumentQuarantined,
    DocumentChangedOutsideCate,
    DocumentWriteFailed,
    DocumentSaveUnverified,
    SettingsQuarantined,
}

#[derive(uniffi::Record)]
pub struct WorkspaceCollaborator {
    pub name: String,
    pub attentive: bool,
}

impl From<WorkspaceWarning> for WorkspaceStorageWarning {
    fn from(warning: WorkspaceWarning) -> Self {
        match warning {
            WorkspaceWarning::DocumentQuarantined => Self::DocumentQuarantined,
            WorkspaceWarning::DocumentPersistenceBlocked { problem } => match problem {
                PersistenceProblem::ExternalEdit => Self::DocumentChangedOutsideCate,
                PersistenceProblem::Io => Self::DocumentWriteFailed,
                PersistenceProblem::UncertainDurability => Self::DocumentSaveUnverified,
            },
            WorkspaceWarning::SettingsQuarantined => Self::SettingsQuarantined,
        }
    }
}

impl From<&MobileWorkspaceControl> for WorkspaceControlSnapshot {
    fn from(control: &MobileWorkspaceControl) -> Self {
        let document = control.document();
        let trust = control.trust();
        let projection = document
            .projection()
            .map(|projection| projection.confirmed());
        let can_choose_initial_trust = document.state() == DocumentConnectionState::Live
            && trust.state() == TrustState::AwaitingDecision
            && projection
                .zip(trust.snapshot())
                .is_some_and(|(document, trust)| document.epoch == trust.cursor.epoch);
        Self {
            document: document.state().into(),
            trust: trust.state().into(),
            confirmed_sequence: projection.map(|snapshot| snapshot.sequence),
            can_choose_initial_trust,
            ready: control.ready(),
        }
    }
}

#[derive(uniffi::Enum)]
pub enum WorkspaceKeepAwake {
    Off,
    Timed { seconds: u32 },
    UntilStopped,
}

impl From<KeepAwake> for WorkspaceKeepAwake {
    fn from(mode: KeepAwake) -> Self {
        match mode {
            KeepAwake::Off => Self::Off,
            KeepAwake::Timed { seconds } => Self::Timed { seconds },
            KeepAwake::UntilStopped => Self::UntilStopped,
        }
    }
}

impl From<WorkspaceKeepAwake> for KeepAwake {
    fn from(mode: WorkspaceKeepAwake) -> Self {
        match mode {
            WorkspaceKeepAwake::Off => Self::Off,
            WorkspaceKeepAwake::Timed { seconds } => Self::Timed { seconds },
            WorkspaceKeepAwake::UntilStopped => Self::UntilStopped,
        }
    }
}

#[derive(uniffi::Record)]
pub struct WorkspacePowerSnapshot {
    pub epoch: String,
    pub revision: u64,
    pub supported: bool,
    pub mode: WorkspaceKeepAwake,
    pub expires_at_ms: Option<u64>,
    pub automatic: bool,
}

#[derive(uniffi::Record)]
pub struct WorkspacePowerState {
    pub confirmed: Option<WorkspacePowerSnapshot>,
    pub changing: bool,
    pub change_failed: bool,
}

/// Why pushes cannot reach this device right now.
#[derive(uniffi::Enum)]
pub enum WorkspacePushBlocked {
    CateConnectOff,
    ServiceUnavailable,
}

/// This device's push registration with the runtime. `known` is false
/// until the runtime answers.
#[derive(uniffi::Record)]
pub struct WorkspacePushState {
    pub known: bool,
    pub registered: bool,
    pub blocked: Option<WorkspacePushBlocked>,
    pub changing: bool,
    pub failed: bool,
}

#[derive(uniffi::Enum)]
pub enum WorkspacePanelKind {
    Terminal,
    Editor,
    Browser,
    Review,
    Canvas,
    Surface,
}

impl From<PanelKind> for WorkspacePanelKind {
    fn from(kind: PanelKind) -> Self {
        match kind {
            PanelKind::Terminal => Self::Terminal,
            PanelKind::Editor => Self::Editor,
            PanelKind::Browser => Self::Browser,
            PanelKind::Review => Self::Review,
            PanelKind::Canvas => Self::Canvas,
            PanelKind::Surface => Self::Surface,
        }
    }
}

#[derive(uniffi::Record)]
pub struct WorkspacePanelRow {
    pub id: String,
    pub kind: WorkspacePanelKind,
    /// The confirmed title; empty when the panel has none.
    pub title: String,
    pub worktree: Option<String>,
}

#[derive(uniffi::Enum)]
pub enum WorkspaceWorktreeStatus {
    Creating,
    Ready,
    Removing,
}

impl From<WorktreeStatus> for WorkspaceWorktreeStatus {
    fn from(status: WorktreeStatus) -> Self {
        match status {
            WorktreeStatus::Creating => Self::Creating,
            WorktreeStatus::Ready => Self::Ready,
            WorktreeStatus::Removing => Self::Removing,
        }
    }
}

#[derive(uniffi::Record)]
pub struct WorkspaceWorktreeRow {
    pub id: String,
    pub path: String,
    pub label: Option<String>,
    pub pr_number: Option<u32>,
    pub status: WorkspaceWorktreeStatus,
}

#[derive(PartialEq, Eq, uniffi::Enum)]
pub enum WorkspaceRelationKind {
    Use,
    Context,
    Verify,
    Trigger,
}

impl From<RelationKind> for WorkspaceRelationKind {
    fn from(kind: RelationKind) -> Self {
        match kind {
            RelationKind::Use => Self::Use,
            RelationKind::Context => Self::Context,
            RelationKind::Verify => Self::Verify,
            RelationKind::Trigger => Self::Trigger,
        }
    }
}

impl From<WorkspaceRelationKind> for RelationKind {
    fn from(kind: WorkspaceRelationKind) -> Self {
        match kind {
            WorkspaceRelationKind::Use => Self::Use,
            WorkspaceRelationKind::Context => Self::Context,
            WorkspaceRelationKind::Verify => Self::Verify,
            WorkspaceRelationKind::Trigger => Self::Trigger,
        }
    }
}

#[derive(PartialEq, Eq, uniffi::Record)]
pub struct WorkspaceRelationRow {
    pub id: String,
    pub from_panel: String,
    pub to_panel: String,
    pub kind: WorkspaceRelationKind,
    pub label: Option<String>,
}

impl WorkspaceRelationRow {
    fn from_confirmed(id: &RelationId, relation: &Relation) -> Self {
        Self {
            id: id.as_str().to_owned(),
            from_panel: relation.from.as_str().to_owned(),
            to_panel: relation.to.as_str().to_owned(),
            kind: relation.kind.into(),
            label: relation.label.clone(),
        }
    }
}

#[derive(uniffi::Record)]
pub struct WorkspacePanelVersion {
    pub epoch: String,
    pub sequence: u64,
}

#[derive(uniffi::Record)]
pub struct WorkspacePanelList {
    pub version: WorkspacePanelVersion,
    pub rows: Vec<WorkspacePanelRow>,
    pub worktrees: Vec<WorkspaceWorktreeRow>,
    pub relations: Vec<WorkspaceRelationRow>,
}

#[derive(uniffi::Enum)]
pub enum WorkspaceTerminalState {
    Loading,
    Unavailable,
    Live,
    Ended,
    Failed,
}

impl From<MobileTerminalState> for WorkspaceTerminalState {
    fn from(state: MobileTerminalState) -> Self {
        match state {
            MobileTerminalState::Loading => Self::Loading,
            MobileTerminalState::Unavailable => Self::Unavailable,
            MobileTerminalState::Live => Self::Live,
            MobileTerminalState::Ended => Self::Ended,
            MobileTerminalState::Failed => Self::Failed,
        }
    }
}

#[derive(PartialEq, Eq, uniffi::Record)]
pub struct WorkspaceTerminalFrameVersion {
    pub epoch: String,
    pub terminal: u64,
    pub viewport: u16,
    pub revision: u64,
}

impl WorkspaceTerminalFrameVersion {
    fn into_cursor(self) -> Option<Cursor> {
        Some(Cursor {
            epoch: EpochId::new(self.epoch).ok()?,
            terminal: self.terminal,
            viewport: self.viewport,
            revision: self.revision,
        })
    }
}

impl From<&Cursor> for WorkspaceTerminalFrameVersion {
    fn from(cursor: &Cursor) -> Self {
        Self {
            epoch: cursor.epoch.as_str().to_owned(),
            terminal: cursor.terminal,
            viewport: cursor.viewport,
            revision: cursor.revision,
        }
    }
}

#[derive(uniffi::Record)]
pub struct WorkspaceTerminalFrame {
    pub version: WorkspaceTerminalFrameVersion,
    pub rows: Vec<String>,
}

#[derive(uniffi::Record)]
pub struct WorkspaceTerminalSnapshot {
    pub state: WorkspaceTerminalState,
    pub frame: Option<WorkspaceTerminalFrame>,
    pub can_continue_shell: bool,
    pub shell_continuation_state: Option<WorkspaceTerminalResumeState>,
    pub can_resume_agent: bool,
    pub resume_state: Option<WorkspaceTerminalResumeState>,
    pub can_input: bool,
    pub can_open_conversation: bool,
    pub can_copy: bool,
    pub can_find: bool,
    pub find_state: Option<WorkspaceTerminalFindState>,
    pub find_highlight: Option<WorkspaceTerminalFindHighlight>,
    pub input_error: Option<String>,
    pub history_pending: bool,
    pub can_scroll_older: bool,
    pub can_scroll_newer: bool,
    pub can_return_live: bool,
}

#[derive(uniffi::Enum)]
pub enum WorkspaceTerminalResumeState {
    Pending,
    Rejected,
    Unknown,
}

impl From<MobileTerminalResumeState> for WorkspaceTerminalResumeState {
    fn from(state: MobileTerminalResumeState) -> Self {
        match state {
            MobileTerminalResumeState::Pending => Self::Pending,
            MobileTerminalResumeState::Rejected => Self::Rejected,
            MobileTerminalResumeState::Unknown => Self::Unknown,
        }
    }
}

#[derive(uniffi::Enum)]
pub enum WorkspaceTerminalConversationState {
    Loading,
    Ready,
    Unavailable,
    Failed,
}

#[derive(PartialEq, Eq, uniffi::Enum)]
pub enum WorkspaceTerminalConversationRole {
    User,
    Assistant,
}

#[derive(PartialEq, Eq, uniffi::Record)]
pub struct WorkspaceTerminalConversationMessage {
    pub role: WorkspaceTerminalConversationRole,
    pub text: String,
    pub truncated: bool,
}

#[derive(uniffi::Record)]
pub struct WorkspaceTerminalConversationSnapshot {
    pub version: u64,
    pub generation: Option<u64>,
    pub title: Option<String>,
    pub state: WorkspaceTerminalConversationState,
    pub messages: Option<Vec<WorkspaceTerminalConversationMessage>>,
    pub older_message_count: u32,
    pub can_load_older: bool,
    pub loading_older: bool,
    pub history_limit_reached: bool,
    pub can_interrupt: bool,
    pub interrupt: Option<WorkspaceTerminalConversationInterruptReceipt>,
}

#[derive(uniffi::Enum)]
pub enum WorkspaceTerminalConversationInterruptPhase {
    Pending,
    Accepted,
    Rejected,
    Unknown,
}

#[derive(uniffi::Record)]
pub struct WorkspaceTerminalConversationInterruptReceipt {
    pub id: u64,
    pub phase: WorkspaceTerminalConversationInterruptPhase,
}

#[derive(uniffi::Enum)]
pub enum WorkspaceTerminalConversationPromptState {
    Loading,
    Ready,
    Full,
    Unavailable,
    Failed,
}

#[derive(uniffi::Enum)]
pub enum WorkspaceTerminalConversationPromptPhase {
    Pending,
    Accepted { prompt_id: u64 },
    Rejected,
    Unknown,
}

#[derive(uniffi::Record)]
pub struct WorkspaceTerminalConversationPromptReceipt {
    pub id: u64,
    pub phase: WorkspaceTerminalConversationPromptPhase,
}

#[derive(uniffi::Enum)]
pub enum WorkspaceTerminalConversationQueuedPromptState {
    Queued,
    Sending,
    AwaitingConsumption,
    Failed,
}

#[derive(uniffi::Record)]
pub struct WorkspaceTerminalConversationQueuedPrompt {
    pub id: u64,
    pub text: String,
    pub state: WorkspaceTerminalConversationQueuedPromptState,
    pub files: u8,
}

#[derive(uniffi::Record)]
pub struct WorkspaceTerminalConversationPromptSnapshot {
    pub generation: Option<u64>,
    pub queue_revision: Option<u64>,
    pub prompts: Vec<WorkspaceTerminalConversationQueuedPrompt>,
    pub can_submit: bool,
    pub can_edit: bool,
    pub can_withdraw: bool,
    pub can_refresh: bool,
    pub state: WorkspaceTerminalConversationPromptState,
    pub submission: Option<WorkspaceTerminalConversationPromptReceipt>,
}

impl From<MobileTerminalConversationPromptSnapshot>
    for WorkspaceTerminalConversationPromptSnapshot
{
    fn from(snapshot: MobileTerminalConversationPromptSnapshot) -> Self {
        use MobileTerminalConversationPromptPhase as Phase;
        use MobileTerminalConversationPromptState as State;
        use WorkspaceTerminalConversationPromptPhase as BridgePhase;
        use WorkspaceTerminalConversationPromptState as BridgeState;
        use WorkspaceTerminalConversationQueuedPromptState as QueuedState;
        use cate_protocol::agent_rpc::PromptState;
        Self {
            generation: snapshot.generation,
            queue_revision: snapshot.queue_revision,
            prompts: snapshot
                .prompts
                .into_iter()
                .map(|prompt| WorkspaceTerminalConversationQueuedPrompt {
                    id: prompt.id,
                    text: prompt.text,
                    state: match prompt.state {
                        PromptState::Queued => QueuedState::Queued,
                        PromptState::Sending => QueuedState::Sending,
                        PromptState::AwaitingConsumption => QueuedState::AwaitingConsumption,
                        PromptState::Failed => QueuedState::Failed,
                    },
                    files: prompt.files,
                })
                .collect(),
            can_submit: snapshot.can_submit,
            can_edit: snapshot.can_edit,
            can_withdraw: snapshot.can_withdraw,
            can_refresh: snapshot.can_refresh,
            state: match snapshot.state {
                State::Loading => BridgeState::Loading,
                State::Ready => BridgeState::Ready,
                State::Full => BridgeState::Full,
                State::Unavailable => BridgeState::Unavailable,
                State::Failed => BridgeState::Failed,
            },
            submission: snapshot.submission.map(|receipt| {
                WorkspaceTerminalConversationPromptReceipt {
                    id: receipt.id,
                    phase: match receipt.phase {
                        Phase::Pending => BridgePhase::Pending,
                        Phase::Accepted { prompt_id } => BridgePhase::Accepted { prompt_id },
                        Phase::Rejected => BridgePhase::Rejected,
                        Phase::Unknown => BridgePhase::Unknown,
                    },
                }
            }),
        }
    }
}

impl From<MobileTerminalConversationSnapshot> for WorkspaceTerminalConversationSnapshot {
    fn from(snapshot: MobileTerminalConversationSnapshot) -> Self {
        Self {
            version: snapshot.version,
            generation: snapshot.generation,
            title: snapshot.title,
            state: match snapshot.state {
                MobileTerminalConversationState::Loading => {
                    WorkspaceTerminalConversationState::Loading
                }
                MobileTerminalConversationState::Ready => WorkspaceTerminalConversationState::Ready,
                MobileTerminalConversationState::Unavailable => {
                    WorkspaceTerminalConversationState::Unavailable
                }
                MobileTerminalConversationState::Failed => {
                    WorkspaceTerminalConversationState::Failed
                }
            },
            messages: snapshot.messages.map(|messages| {
                messages
                    .into_iter()
                    .map(|message| WorkspaceTerminalConversationMessage {
                        role: match message.role {
                            ConversationRole::User => WorkspaceTerminalConversationRole::User,
                            ConversationRole::Assistant => {
                                WorkspaceTerminalConversationRole::Assistant
                            }
                        },
                        text: message.text,
                        truncated: message.truncated,
                    })
                    .collect()
            }),
            older_message_count: snapshot.older_message_count,
            can_load_older: snapshot.can_load_older,
            loading_older: snapshot.loading_older,
            history_limit_reached: snapshot.history_limit_reached,
            can_interrupt: snapshot.can_interrupt,
            interrupt: snapshot.interrupt.map(|receipt| {
                use MobileTerminalConversationInterruptPhase as Phase;
                use WorkspaceTerminalConversationInterruptPhase as Bridge;
                WorkspaceTerminalConversationInterruptReceipt {
                    id: receipt.id,
                    phase: match receipt.phase {
                        Phase::Pending => Bridge::Pending,
                        Phase::Accepted => Bridge::Accepted,
                        Phase::Rejected => Bridge::Rejected,
                        Phase::Unknown => Bridge::Unknown,
                    },
                }
            }),
        }
    }
}

#[derive(PartialEq, Eq, uniffi::Record)]
pub struct WorkspaceTerminalFindHighlight {
    pub version: WorkspaceTerminalFrameVersion,
    pub ranges: Vec<WorkspaceTerminalFindRange>,
}

#[derive(PartialEq, Eq, uniffi::Record)]
pub struct WorkspaceTerminalFindRange {
    pub location: u32,
    pub length: u32,
}

#[derive(uniffi::Enum)]
pub enum WorkspaceTerminalFindDirection {
    Next,
    Previous,
}

impl From<WorkspaceTerminalFindDirection> for TerminalSearchDirection {
    fn from(direction: WorkspaceTerminalFindDirection) -> Self {
        match direction {
            WorkspaceTerminalFindDirection::Next => Self::Next,
            WorkspaceTerminalFindDirection::Previous => Self::Previous,
        }
    }
}

#[derive(uniffi::Enum)]
pub enum WorkspaceTerminalFindState {
    Searching,
    Revealing,
    Found { wrapped: bool },
    NoMatches,
    Unavailable,
    OutputChanged,
}

impl From<MobileTerminalFindState> for WorkspaceTerminalFindState {
    fn from(state: MobileTerminalFindState) -> Self {
        match state {
            MobileTerminalFindState::Searching => Self::Searching,
            MobileTerminalFindState::Revealing => Self::Revealing,
            MobileTerminalFindState::Found { wrapped } => Self::Found { wrapped },
            MobileTerminalFindState::NoMatches => Self::NoMatches,
            MobileTerminalFindState::Unavailable => Self::Unavailable,
            MobileTerminalFindState::OutputChanged => Self::OutputChanged,
        }
    }
}

#[derive(uniffi::Enum)]
pub enum WorkspaceTerminalCopyResult {
    Copied { text: String },
    Unavailable,
}

#[derive(uniffi::Enum)]
pub enum WorkspaceTerminalHistoryAction {
    Older,
    Newer,
    Live,
}

impl From<WorkspaceTerminalHistoryAction> for MobileTerminalHistoryAction {
    fn from(action: WorkspaceTerminalHistoryAction) -> Self {
        match action {
            WorkspaceTerminalHistoryAction::Older => Self::Older,
            WorkspaceTerminalHistoryAction::Newer => Self::Newer,
            WorkspaceTerminalHistoryAction::Live => Self::Live,
        }
    }
}

#[derive(uniffi::Enum)]
pub enum WorkspaceTerminalKey {
    Enter,
    Backspace,
    Up,
    Down,
    Left,
    Right,
    ControlC,
    Tab,
    Escape,
    Home,
    End,
    PageUp,
    PageDown,
    Delete,
}

impl WorkspaceTerminalKey {
    fn event(self) -> TerminalKeyEvent<'static> {
        let (key, modifiers) = match self {
            Self::Enter => (TerminalKey::Enter, 0),
            Self::Backspace => (TerminalKey::Backspace, 0),
            Self::Up => (TerminalKey::Up, 0),
            Self::Down => (TerminalKey::Down, 0),
            Self::Left => (TerminalKey::Left, 0),
            Self::Right => (TerminalKey::Right, 0),
            Self::ControlC => (TerminalKey::Character('c'), terminal_modifiers::CONTROL),
            Self::Tab => (TerminalKey::Tab, 0),
            Self::Escape => (TerminalKey::Escape, 0),
            Self::Home => (TerminalKey::Home, 0),
            Self::End => (TerminalKey::End, 0),
            Self::PageUp => (TerminalKey::PageUp, 0),
            Self::PageDown => (TerminalKey::PageDown, 0),
            Self::Delete => (TerminalKey::Delete, 0),
        };
        TerminalKeyEvent {
            key,
            modifiers,
            phase: TerminalKeyPhase::Press,
            text: None,
            shifted: None,
            base_layout: None,
        }
    }
}

#[derive(uniffi::Object)]
pub struct WorkspaceTerminalView {
    id: u64,
    attachment: Arc<WorkspaceAttachment>,
}

#[derive(uniffi::Object)]
pub struct WorkspaceTerminalConversationView {
    id: u64,
    attachment: Arc<WorkspaceAttachment>,
}

#[derive(uniffi::Object)]
pub struct WorkspaceAttachment {
    pub(super) id: DocumentConnectionId,
    scope: Weak<()>,
}

impl WorkspaceAttachment {
    pub(super) fn matches(&self, other: &Self) -> bool {
        self.id == other.id && Weak::ptr_eq(&self.scope, &other.scope)
    }
}

enum WorkspacePhase {
    Opening(MobileWorkspaceSync),
    Selected(MobileWorkspaceSession),
}

#[derive(uniffi::Object)]
pub struct WorkspaceControl {
    owner: Weak<Mutex<MobileNavigation>>,
    scope: Arc<()>,
    phase: Mutex<Option<WorkspacePhase>>,
}

#[uniffi::export]
impl SceneNavigation {
    pub fn begin_workspace_sync(
        &self,
        scene: u64,
        workspace: WorkspaceLocation,
        client: String,
    ) -> Result<Option<Arc<WorkspaceControl>>, WorkspaceControlError> {
        use WorkspaceControlError::*;
        let scene = scene_id(scene).map_err(|_| InvalidOpen)?;
        let workspace = workspace.try_into().map_err(|_| InvalidOpen)?;
        let client = ClientId::new(client).map_err(|_| InvalidOpen)?;
        let mut navigation = self.state.lock().map_err(|_| Retired)?;
        let Some(open) = navigation.begin_workspace_open(scene, workspace) else {
            return Ok(None);
        };
        let sync = open
            .synchronize(client)
            .map_err(|_| SynchronizationFailed)?;
        Ok(Some(Arc::new(WorkspaceControl {
            owner: Arc::downgrade(&self.state),
            scope: Arc::new(()),
            phase: Mutex::new(Some(WorkspacePhase::Opening(sync))),
        })))
    }
}

#[uniffi::export]
impl WorkspaceControl {
    pub fn snapshot(&self) -> Option<WorkspaceControlSnapshot> {
        self.with_control(|control| WorkspaceControlSnapshot::from(&*control))
    }

    pub fn workspace_warnings(
        &self,
        attachment: Arc<WorkspaceAttachment>,
    ) -> Vec<WorkspaceStorageWarning> {
        self.with_attachment(&attachment, |control| {
            control
                .workspace_warnings()
                .iter()
                .copied()
                .map(WorkspaceStorageWarning::from)
                .collect()
        })
        .unwrap_or_default()
    }

    pub fn publish_presence(
        &self,
        attachment: Arc<WorkspaceAttachment>,
        foreground: bool,
        terminal_focused: bool,
        interacted: bool,
    ) -> bool {
        self.with_attachment(&attachment, |control| {
            control
                .publish_presence(foreground, terminal_focused, interacted)
                .unwrap_or(false)
        })
        .unwrap_or(false)
    }

    pub fn collaborators(
        &self,
        attachment: Arc<WorkspaceAttachment>,
    ) -> Vec<WorkspaceCollaborator> {
        use cate_protocol::presence_rpc::Attention;

        self.with_attachment(&attachment, |control| {
            let mut devices = BTreeMap::new();
            for entry in control.collaborators() {
                let device =
                    devices
                        .entry(&entry.device)
                        .or_insert_with(|| WorkspaceCollaborator {
                            name: entry.name.clone(),
                            attentive: false,
                        });
                device.attentive |= entry.attention == Attention::Active;
            }
            devices.into_values().collect()
        })
        .unwrap_or_default()
    }

    pub fn power_state(&self, attachment: Arc<WorkspaceAttachment>) -> Option<WorkspacePowerState> {
        self.with_attachment(&attachment, |control| {
            let state = control.power_state()?;
            Some(WorkspacePowerState {
                confirmed: state.snapshot.map(|snapshot| WorkspacePowerSnapshot {
                    epoch: snapshot.epoch.as_str().to_owned(),
                    revision: snapshot.revision,
                    supported: snapshot.supported,
                    mode: snapshot.mode.into(),
                    expires_at_ms: snapshot.expires_at_ms,
                    automatic: snapshot.automatic,
                }),
                changing: state.changing,
                change_failed: state.change_failed,
            })
        })
        .flatten()
    }

    pub fn change_keep_awake(
        &self,
        attachment: Arc<WorkspaceAttachment>,
        epoch: String,
        revision: u64,
        mode: WorkspaceKeepAwake,
    ) -> bool {
        self.with_attachment(&attachment, |control| {
            control.change_keep_awake(&epoch, revision, mode.into())
        })
        .unwrap_or(false)
    }

    pub fn push_state(&self, attachment: Arc<WorkspaceAttachment>) -> Option<WorkspacePushState> {
        use cate_protocol::push::PushBlocked;
        self.with_attachment(&attachment, |control| {
            let state = control.push_state()?;
            Some(WorkspacePushState {
                known: state.status.is_some(),
                registered: state.status.is_some_and(|status| status.registered),
                blocked: state
                    .status
                    .and_then(|status| status.blocked)
                    .map(|blocked| match blocked {
                        PushBlocked::CateConnectOff => WorkspacePushBlocked::CateConnectOff,
                        PushBlocked::ServiceUnavailable => {
                            WorkspacePushBlocked::ServiceUnavailable
                        }
                    }),
                changing: state.changing,
                failed: state.failed,
            })
        })
        .flatten()
    }

    /// Registers this device's delivery target and base64 push key.
    pub fn register_push(
        &self,
        attachment: Arc<WorkspaceAttachment>,
        target: String,
        key: String,
    ) -> bool {
        self.with_attachment(&attachment, |control| control.register_push(target, key))
            .unwrap_or(false)
    }

    pub fn unregister_push(&self, attachment: Arc<WorkspaceAttachment>) -> bool {
        self.with_attachment(&attachment, MobileWorkspaceControl::unregister_push)
            .unwrap_or(false)
    }

    /// Reads the confirmed panels, worktrees, and relations of the exact ready attachment.
    pub fn confirmed_panels(
        &self,
        attachment: Arc<WorkspaceAttachment>,
        after: Option<WorkspacePanelVersion>,
    ) -> Option<WorkspacePanelList> {
        self.with_attachment(&attachment, |control| {
            if !control.ready() {
                return None;
            }
            let confirmed = control.document().projection()?.confirmed();
            let epoch = confirmed.epoch.as_str();
            let sequence = confirmed.sequence;
            if after.is_some_and(|known| known.epoch == epoch && known.sequence == sequence) {
                return None;
            }
            Some(WorkspacePanelList {
                version: WorkspacePanelVersion {
                    epoch: epoch.to_owned(),
                    sequence,
                },
                rows: confirmed
                    .document
                    .panels
                    .iter()
                    .map(|(id, panel)| WorkspacePanelRow {
                        id: id.as_str().to_owned(),
                        kind: panel.kind.into(),
                        title: panel.title.clone(),
                        worktree: panel.worktree.as_ref().map(|id| id.as_str().to_owned()),
                    })
                    .collect(),
                worktrees: confirmed
                    .document
                    .worktrees
                    .iter()
                    .map(|(id, worktree)| WorkspaceWorktreeRow {
                        id: id.as_str().to_owned(),
                        path: worktree.path.clone(),
                        label: worktree.label.clone(),
                        pr_number: worktree.pr_number,
                        status: worktree.status.into(),
                    })
                    .collect(),
                relations: confirmed
                    .document
                    .relations
                    .iter()
                    .map(|(id, relation)| WorkspaceRelationRow::from_confirmed(id, relation))
                    .collect(),
            })
        })
        .flatten()
    }

    pub fn select_terminal(
        &self,
        attachment: Arc<WorkspaceAttachment>,
        panel: String,
    ) -> Result<Option<Arc<WorkspaceTerminalView>>, WorkspaceControlError> {
        let panel = PanelId::new(panel).map_err(|_| WorkspaceControlError::InvalidOpen)?;
        Ok(self
            .with_attachment(&attachment, |control| control.select_terminal(panel))
            .flatten()
            .map(|id| Arc::new(WorkspaceTerminalView { id, attachment })))
    }

    /// Queue a new relation between two panels in the displayed document.
    pub fn create_relation(
        &self,
        attachment: Arc<WorkspaceAttachment>,
        version: WorkspacePanelVersion,
        proposed: WorkspaceRelationRow,
    ) -> bool {
        let (Ok(id), Ok(from), Ok(to)) = (
            RelationId::new(proposed.id),
            PanelId::new(proposed.from_panel),
            PanelId::new(proposed.to_panel),
        ) else {
            return false;
        };
        self.with_attachment(&attachment, |control| {
            let Some(projection) = control.document().projection() else {
                return false;
            };
            let confirmed = projection.confirmed();
            if !control.ready()
                || version.epoch != confirmed.epoch.as_str()
                || version.sequence != confirmed.sequence
                || !confirmed.document.panels.contains_key(&from)
                || !confirmed.document.panels.contains_key(&to)
            {
                return false;
            }
            control
                .submit(Batch {
                    operations: vec![Operation::AddRelation {
                        id,
                        relation: Relation {
                            from,
                            to,
                            kind: proposed.kind.into(),
                            label: proposed.label.filter(|label| !label.is_empty()),
                            from_side: None,
                            to_side: None,
                            waypoint: None,
                        },
                    }],
                    discard: Default::default(),
                })
                .is_ok()
        })
        .unwrap_or(false)
    }

    /// Queue removal of the exact relation from the displayed confirmed document.
    pub fn remove_relation(
        &self,
        attachment: Arc<WorkspaceAttachment>,
        version: WorkspacePanelVersion,
        observed: WorkspaceRelationRow,
    ) -> bool {
        self.change_observed_relation(&attachment, version, observed, |_| None)
    }

    /// Queue a kind and label edit without changing the relation identity or endpoints.
    pub fn edit_relation(
        &self,
        attachment: Arc<WorkspaceAttachment>,
        version: WorkspacePanelVersion,
        observed: WorkspaceRelationRow,
        kind: WorkspaceRelationKind,
        label: String,
    ) -> bool {
        self.change_observed_relation(&attachment, version, observed, move |relation| {
            let mut replacement = relation.clone();
            replacement.kind = kind.into();
            replacement.label = (!label.is_empty()).then_some(label);
            Some(Box::new(replacement))
        })
    }

    /// Follow the exact confirmed relation, keeping the displayed receipt if it still matches.
    pub fn select_relation_terminal(
        &self,
        attachment: Arc<WorkspaceAttachment>,
        observed: WorkspaceRelationRow,
        worktree: Option<String>,
        displayed: Option<Arc<WorkspaceTerminalView>>,
    ) -> Result<Option<Arc<WorkspaceTerminalView>>, WorkspaceControlError> {
        let relation = RelationId::new(observed.id.as_str())
            .map_err(|_| WorkspaceControlError::InvalidOpen)?;
        let worktree = worktree
            .map(WorktreeId::new)
            .transpose()
            .map_err(|_| WorkspaceControlError::InvalidOpen)?;
        Ok(self
            .with_attachment(&attachment, |control| {
                let document = &control.document().projection()?.confirmed().document;
                let current = document.relations.get(&relation)?;
                if observed != WorkspaceRelationRow::from_confirmed(&relation, current) {
                    return None;
                }
                let panel = document.panels.get(&current.to)?;
                if worktree
                    .as_ref()
                    .is_some_and(|selected| panel.worktree.as_ref() != Some(selected))
                {
                    return None;
                }
                let target = current.to.clone();
                if let Some(view) = displayed {
                    return (attachment.matches(&view.attachment)
                        && control.retains_terminal(&target, view.id))
                    .then_some(view);
                }
                control.select_terminal(target).map(|id| {
                    Arc::new(WorkspaceTerminalView {
                        id,
                        attachment: attachment.clone(),
                    })
                })
            })
            .flatten())
    }

    pub fn terminal_snapshot(
        &self,
        attachment: Arc<WorkspaceAttachment>,
        view: Arc<WorkspaceTerminalView>,
        after: Option<WorkspaceTerminalFrameVersion>,
    ) -> Option<WorkspaceTerminalSnapshot> {
        if !attachment.matches(&view.attachment) {
            return None;
        }
        self.with_attachment(&attachment, |control| {
            let (state, frame) = control.terminal_snapshot(view.id)?;
            let frame = frame.and_then(|frame| {
                let version = WorkspaceTerminalFrameVersion::from(&frame.cursor);
                if after.as_ref() == Some(&version) {
                    return None;
                }
                Some(WorkspaceTerminalFrame {
                    version,
                    rows: mobile_terminal_rows(frame),
                })
            });
            let history = control.terminal_history(view.id);
            Some(WorkspaceTerminalSnapshot {
                state: state.into(),
                frame,
                can_continue_shell: control.terminal_can_continue_shell(view.id),
                shell_continuation_state: control
                    .terminal_shell_continuation_state(view.id)
                    .map(Into::into),
                can_resume_agent: control.terminal_can_resume_agent(view.id),
                resume_state: control.terminal_resume_state(view.id).map(Into::into),
                can_input: control.terminal_can_input(view.id),
                can_open_conversation: control.terminal_can_open_conversation(view.id),
                can_copy: control.terminal_can_copy(view.id),
                can_find: control.terminal_can_find(view.id),
                find_state: control.terminal_find_state(view.id).map(Into::into),
                find_highlight: control
                    .terminal_find_highlight(view.id)
                    .map(|(cursor, ranges)| WorkspaceTerminalFindHighlight {
                        version: cursor.into(),
                        ranges: ranges
                            .iter()
                            .map(|range| WorkspaceTerminalFindRange {
                                location: range.start,
                                length: range.end - range.start,
                            })
                            .collect(),
                    }),
                input_error: control.terminal_input_error(view.id).map(str::to_owned),
                history_pending: history.pending,
                can_scroll_older: history.can_scroll_older,
                can_scroll_newer: history.can_scroll_newer,
                can_return_live: history.can_return_live,
            })
        })
        .flatten()
    }

    pub fn move_terminal_history(
        &self,
        attachment: Arc<WorkspaceAttachment>,
        view: Arc<WorkspaceTerminalView>,
        observed: WorkspaceTerminalFrameVersion,
        action: WorkspaceTerminalHistoryAction,
    ) -> bool {
        if !attachment.matches(&view.attachment) {
            return false;
        }
        let Some(observed) = observed.into_cursor() else {
            return false;
        };
        self.with_attachment(&attachment, |control| {
            control.move_terminal_history(view.id, &observed, action.into())
        })
        .unwrap_or(false)
    }

    pub fn continue_terminal_shell(
        &self,
        attachment: Arc<WorkspaceAttachment>,
        view: Arc<WorkspaceTerminalView>,
        observed: WorkspaceTerminalFrameVersion,
    ) -> bool {
        if !attachment.matches(&view.attachment) {
            return false;
        }
        let Some(observed) = observed.into_cursor() else {
            return false;
        };
        self.with_attachment(&attachment, |control| {
            control.continue_terminal_shell(view.id, &observed)
        })
        .unwrap_or(false)
    }

    pub fn resume_terminal_agent(
        &self,
        attachment: Arc<WorkspaceAttachment>,
        view: Arc<WorkspaceTerminalView>,
        observed: WorkspaceTerminalFrameVersion,
    ) -> bool {
        if !attachment.matches(&view.attachment) {
            return false;
        }
        let Some(observed) = observed.into_cursor() else {
            return false;
        };
        self.with_attachment(&attachment, |control| {
            control.resume_terminal_agent(view.id, &observed)
        })
        .unwrap_or(false)
    }

    pub fn open_terminal_conversation(
        &self,
        attachment: Arc<WorkspaceAttachment>,
        view: Arc<WorkspaceTerminalView>,
    ) -> Option<Arc<WorkspaceTerminalConversationView>> {
        if !attachment.matches(&view.attachment) {
            return None;
        }
        self.with_attachment(&attachment, |control| {
            control.open_terminal_conversation(view.id)
        })
        .flatten()
        .map(|id| Arc::new(WorkspaceTerminalConversationView { id, attachment }))
    }

    pub fn terminal_conversation_snapshot(
        &self,
        attachment: Arc<WorkspaceAttachment>,
        conversation: Arc<WorkspaceTerminalConversationView>,
        after: Option<u64>,
    ) -> Option<WorkspaceTerminalConversationSnapshot> {
        if !attachment.matches(&conversation.attachment) {
            return None;
        }
        self.with_attachment(&attachment, |control| {
            control.terminal_conversation_snapshot(conversation.id, after)
        })
        .flatten()
        .map(Into::into)
    }

    pub fn load_older_terminal_conversation(
        &self,
        attachment: Arc<WorkspaceAttachment>,
        conversation: Arc<WorkspaceTerminalConversationView>,
        observed: u64,
    ) -> bool {
        attachment.matches(&conversation.attachment)
            && self
                .with_attachment(&attachment, |control| {
                    control.load_older_terminal_conversation(conversation.id, observed)
                })
                .unwrap_or(false)
    }

    pub fn retry_terminal_conversation(
        &self,
        attachment: Arc<WorkspaceAttachment>,
        conversation: Arc<WorkspaceTerminalConversationView>,
    ) -> bool {
        attachment.matches(&conversation.attachment)
            && self
                .with_attachment(&attachment, |control| {
                    control.retry_terminal_conversation(conversation.id)
                })
                .unwrap_or(false)
    }

    pub fn close_terminal_conversation(
        &self,
        attachment: Arc<WorkspaceAttachment>,
        conversation: Arc<WorkspaceTerminalConversationView>,
    ) -> bool {
        attachment.matches(&conversation.attachment)
            && self
                .with_attachment(&attachment, |control| {
                    control.close_terminal_conversation(conversation.id)
                })
                .unwrap_or(false)
    }

    pub fn interrupt_terminal_conversation(
        &self,
        attachment: Arc<WorkspaceAttachment>,
        conversation: Arc<WorkspaceTerminalConversationView>,
        observed_generation: u64,
        observed_version: u64,
    ) -> Option<u64> {
        if !attachment.matches(&conversation.attachment) {
            return None;
        }
        self.with_attachment(&attachment, |control| {
            control.interrupt_terminal_conversation(
                conversation.id,
                observed_generation,
                observed_version,
            )
        })
        .flatten()
    }

    pub fn terminal_conversation_prompt_snapshot(
        &self,
        attachment: Arc<WorkspaceAttachment>,
        conversation: Arc<WorkspaceTerminalConversationView>,
    ) -> Option<WorkspaceTerminalConversationPromptSnapshot> {
        if !attachment.matches(&conversation.attachment) {
            return None;
        }
        self.with_attachment(&attachment, |control| {
            control.terminal_conversation_prompt_snapshot(conversation.id)
        })
        .flatten()
        .map(Into::into)
    }

    pub fn submit_terminal_conversation_prompt(
        &self,
        attachment: Arc<WorkspaceAttachment>,
        conversation: Arc<WorkspaceTerminalConversationView>,
        observed_generation: u64,
        observed_revision: u64,
        text: String,
    ) -> Option<u64> {
        if !attachment.matches(&conversation.attachment) {
            return None;
        }
        self.with_attachment(&attachment, |control| {
            control.submit_terminal_conversation_prompt(
                conversation.id,
                observed_generation,
                observed_revision,
                text,
            )
        })
        .flatten()
    }

    pub fn refresh_terminal_conversation_prompt(
        &self,
        attachment: Arc<WorkspaceAttachment>,
        conversation: Arc<WorkspaceTerminalConversationView>,
    ) -> bool {
        attachment.matches(&conversation.attachment)
            && self
                .with_attachment(&attachment, |control| {
                    control.refresh_terminal_conversation_prompt(conversation.id)
                })
                .unwrap_or(false)
    }

    pub fn withdraw_terminal_conversation_prompt(
        &self,
        attachment: Arc<WorkspaceAttachment>,
        conversation: Arc<WorkspaceTerminalConversationView>,
        observed_generation: u64,
        observed_revision: u64,
        prompt_id: u64,
    ) -> Option<u64> {
        if !attachment.matches(&conversation.attachment) {
            return None;
        }
        self.with_attachment(&attachment, |control| {
            control.withdraw_terminal_conversation_prompt(
                conversation.id,
                observed_generation,
                observed_revision,
                prompt_id,
            )
        })
        .flatten()
    }

    pub fn edit_terminal_conversation_prompt(
        &self,
        attachment: Arc<WorkspaceAttachment>,
        conversation: Arc<WorkspaceTerminalConversationView>,
        observed_generation: u64,
        observed_revision: u64,
        prompt_id: u64,
        text: String,
    ) -> Option<u64> {
        if !attachment.matches(&conversation.attachment) {
            return None;
        }
        self.with_attachment(&attachment, |control| {
            control.edit_terminal_conversation_prompt(
                conversation.id,
                observed_generation,
                observed_revision,
                prompt_id,
                text,
            )
        })
        .flatten()
    }

    pub fn begin_terminal_copy(
        &self,
        attachment: Arc<WorkspaceAttachment>,
        view: Arc<WorkspaceTerminalView>,
        observed: WorkspaceTerminalFrameVersion,
    ) -> bool {
        if !attachment.matches(&view.attachment) {
            return false;
        }
        let Some(observed) = observed.into_cursor() else {
            return false;
        };
        self.with_attachment(&attachment, |control| {
            control.begin_terminal_copy(view.id, &observed)
        })
        .unwrap_or(false)
    }

    pub fn find_terminal_text(
        &self,
        attachment: Arc<WorkspaceAttachment>,
        view: Arc<WorkspaceTerminalView>,
        observed: WorkspaceTerminalFrameVersion,
        query: String,
        direction: WorkspaceTerminalFindDirection,
    ) -> bool {
        if !attachment.matches(&view.attachment) {
            return false;
        }
        let Some(observed) = observed.into_cursor() else {
            return false;
        };
        self.with_attachment(&attachment, |control| {
            control.find_terminal_text(view.id, &observed, query, direction.into())
        })
        .unwrap_or(false)
    }

    pub fn clear_terminal_find(
        &self,
        attachment: Arc<WorkspaceAttachment>,
        view: Arc<WorkspaceTerminalView>,
        return_to_live: bool,
    ) -> bool {
        attachment.matches(&view.attachment)
            && self
                .with_attachment(&attachment, |control| {
                    control.clear_terminal_find(view.id, return_to_live)
                })
                .unwrap_or(false)
    }

    pub fn cancel_terminal_find(
        &self,
        attachment: Arc<WorkspaceAttachment>,
        view: Arc<WorkspaceTerminalView>,
        observed: WorkspaceTerminalFrameVersion,
        query: String,
    ) -> bool {
        if !attachment.matches(&view.attachment) {
            return false;
        }
        let Some(observed) = observed.into_cursor() else {
            return false;
        };
        self.with_attachment(&attachment, |control| {
            control.cancel_terminal_find(view.id, &observed, &query)
        })
        .unwrap_or(false)
    }

    pub fn take_terminal_copy(
        &self,
        attachment: Arc<WorkspaceAttachment>,
        view: Arc<WorkspaceTerminalView>,
        observed: WorkspaceTerminalFrameVersion,
    ) -> Option<WorkspaceTerminalCopyResult> {
        if !attachment.matches(&view.attachment) {
            return None;
        }
        let observed = observed.into_cursor()?;
        self.with_attachment(&attachment, |control| {
            control.take_terminal_copy(view.id, &observed)
        })
        .flatten()
        .map(|result| match result {
            MobileTerminalCopyResult::Copied(text) => WorkspaceTerminalCopyResult::Copied { text },
            MobileTerminalCopyResult::Unavailable => WorkspaceTerminalCopyResult::Unavailable,
        })
    }

    /// Accept native text into the selected view's ordered input queue.
    pub fn send_terminal_text(
        &self,
        attachment: Arc<WorkspaceAttachment>,
        view: Arc<WorkspaceTerminalView>,
        observed: WorkspaceTerminalFrameVersion,
        text: String,
    ) -> bool {
        !text.is_empty()
            && self.send_terminal_event(
                &attachment,
                &view,
                observed,
                TerminalInputEvent::Text(&text),
            )
    }

    /// Accept an explicit native paste at the displayed terminal cursor.
    pub fn send_terminal_paste(
        &self,
        attachment: Arc<WorkspaceAttachment>,
        view: Arc<WorkspaceTerminalView>,
        observed: WorkspaceTerminalFrameVersion,
        text: String,
    ) -> bool {
        !text.is_empty()
            && self.send_terminal_event(
                &attachment,
                &view,
                observed,
                TerminalInputEvent::Paste(&text),
            )
    }

    pub fn send_terminal_key(
        &self,
        attachment: Arc<WorkspaceAttachment>,
        view: Arc<WorkspaceTerminalView>,
        observed: WorkspaceTerminalFrameVersion,
        key: WorkspaceTerminalKey,
    ) -> bool {
        self.send_terminal_event(
            &attachment,
            &view,
            observed,
            TerminalInputEvent::Key(key.event()),
        )
    }

    pub fn close_terminal(
        &self,
        attachment: Arc<WorkspaceAttachment>,
        view: Arc<WorkspaceTerminalView>,
    ) -> bool {
        attachment.matches(&view.attachment)
            && self
                .with_attachment(&attachment, |control| control.close_terminal(view.id))
                .unwrap_or(false)
    }

    /// The app shows the terminal (foreground) or not (background).
    pub fn set_terminal_visible(
        &self,
        attachment: Arc<WorkspaceAttachment>,
        view: Arc<WorkspaceTerminalView>,
        visible: bool,
    ) -> bool {
        attachment.matches(&view.attachment)
            && self
                .with_attachment(&attachment, |control| {
                    control.set_terminal_visible(view.id, visible)
                })
                .unwrap_or(false)
    }

    pub fn attachment(&self) -> Option<Arc<WorkspaceAttachment>> {
        self.with_control(|control| control.attachment())
            .flatten()
            .map(|id| self.receipt(id))
    }

    pub fn decide_trust(
        &self,
        attachment: Arc<WorkspaceAttachment>,
        trusted: bool,
    ) -> Result<bool, WorkspaceControlError> {
        self.with_attachment(&attachment, |control| {
            control
                .decide_trust(trusted)
                .map(|()| true)
                .map_err(|_| WorkspaceControlError::DecisionUnavailable)
        })
        .unwrap_or(Ok(false))
    }

    pub fn finish(&self) -> Result<bool, WorkspaceControlError> {
        use WorkspaceControlError::*;
        let owner = self.owner.upgrade().ok_or(Retired)?;
        let mut navigation = owner.lock().map_err(|_| Retired)?;
        let mut phase = self.phase.lock().map_err(|_| Retired)?;
        if !matches!(&*phase, Some(WorkspacePhase::Opening(_))) {
            return Ok(false);
        }
        let Some(WorkspacePhase::Opening(sync)) = phase.take() else {
            unreachable!("opening workspace phase");
        };
        let Some((session, _)) = sync
            .finish(&mut navigation)
            .map_err(|_| SynchronizationFailed)?
        else {
            return Ok(false);
        };
        *phase = Some(WorkspacePhase::Selected(session));
        Ok(true)
    }

    pub fn cancel(&self) -> bool {
        let Some(owner) = self.owner.upgrade() else {
            return false;
        };
        let (Ok(mut navigation), Ok(mut phase)) = (owner.lock(), self.phase.lock()) else {
            return false;
        };
        if !matches!(&*phase, Some(WorkspacePhase::Opening(_))) {
            return false;
        }
        let Some(WorkspacePhase::Opening(sync)) = phase.take() else {
            unreachable!("opening workspace phase");
        };
        sync.cancel(&mut navigation)
    }

    pub fn connection_lost(&self, attachment: Arc<WorkspaceAttachment>) -> bool {
        self.with_attachment(&attachment, |control| {
            control.connection_lost(attachment.id)
        })
        .is_some()
    }

    pub fn reattach(&self) -> Result<Option<Arc<WorkspaceAttachment>>, WorkspaceControlError> {
        use WorkspaceControlError::*;
        let owner = self.owner.upgrade().ok_or(Retired)?;
        let navigation = owner.lock().map_err(|_| Retired)?;
        let mut phase = self.phase.lock().map_err(|_| Retired)?;
        let Some(WorkspacePhase::Selected(session)) = phase.as_mut() else {
            return Ok(None);
        };
        session
            .with_control(&navigation, MobileWorkspaceControl::attach)
            .transpose()
            .map(|id| id.map(|id| self.receipt(id)))
            .map_err(|_| SynchronizationFailed)
    }
}

impl WorkspaceControl {
    fn change_observed_relation(
        &self,
        attachment: &WorkspaceAttachment,
        version: WorkspacePanelVersion,
        observed: WorkspaceRelationRow,
        replacement: impl FnOnce(&Relation) -> Option<Box<Relation>>,
    ) -> bool {
        self.with_attachment(attachment, |control| {
            if !control.ready() {
                return false;
            }
            let Some((id, projection)) = RelationId::new(observed.id.as_str())
                .ok()
                .zip(control.document().projection())
            else {
                return false;
            };
            let confirmed = projection.confirmed();
            let Some(relation) = confirmed.document.relations.get(&id) else {
                return false;
            };
            if version.epoch != confirmed.epoch.as_str()
                || version.sequence != confirmed.sequence
                || observed != WorkspaceRelationRow::from_confirmed(&id, relation)
                || projection.visible().relations.get(&id) != Some(relation)
            {
                return false;
            }
            let replacement = replacement(relation);
            if replacement.as_deref() == Some(relation) {
                return true;
            }
            let expected = Some(Box::new(relation.clone()));
            control
                .submit(Batch {
                    operations: vec![Operation::CompareRelation {
                        id,
                        expected,
                        replacement,
                    }],
                    discard: Default::default(),
                })
                .is_ok()
        })
        .unwrap_or(false)
    }

    fn send_terminal_event(
        &self,
        attachment: &WorkspaceAttachment,
        view: &WorkspaceTerminalView,
        observed: WorkspaceTerminalFrameVersion,
        event: TerminalInputEvent<'_>,
    ) -> bool {
        if !attachment.matches(&view.attachment) {
            return false;
        }
        let Some(observed) = observed.into_cursor() else {
            return false;
        };
        self.with_attachment(attachment, |control| {
            control.submit_terminal_input(view.id, &observed, event)
        })
        .unwrap_or(false)
    }

    fn receipt(&self, id: DocumentConnectionId) -> Arc<WorkspaceAttachment> {
        Arc::new(WorkspaceAttachment {
            id,
            scope: Arc::downgrade(&self.scope),
        })
    }

    fn with_control<T>(
        &self,
        operation: impl FnOnce(&mut MobileWorkspaceControl) -> T,
    ) -> Option<T> {
        let owner = self.owner.upgrade()?;
        let navigation = owner.lock().ok()?;
        let mut phase = self.phase.lock().ok()?;
        match phase.as_mut()? {
            WorkspacePhase::Opening(sync) => sync.with_control(operation),
            WorkspacePhase::Selected(session) => session.with_control(&navigation, operation),
        }
    }

    pub(super) fn with_attachment<T>(
        &self,
        attachment: &WorkspaceAttachment,
        operation: impl FnOnce(&mut MobileWorkspaceControl) -> T,
    ) -> Option<T> {
        if !Weak::ptr_eq(&attachment.scope, &Arc::downgrade(&self.scope)) {
            return None;
        }
        self.with_control(|control| {
            (control.attachment() == Some(attachment.id)).then(|| operation(control))
        })
        .flatten()
    }
}

impl Drop for WorkspaceControl {
    fn drop(&mut self) {
        if let Ok(phase) = self.phase.get_mut()
            && let Some(WorkspacePhase::Opening(sync)) = phase.take()
            && let Some(owner) = self.owner.upgrade()
            && let Ok(mut navigation) = owner.lock()
        {
            sync.cancel(&mut navigation);
        }
    }
}
