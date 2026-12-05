use super::agent_spawn::{AgentSpawn, AgentSpawnScreen};
use super::notifications;
use super::remote_picker::{MACHINE_TIMEOUT, PickerAction, PickerScreen, RemoteMachine};
use super::saved_passwords::{SavedPasswordsIntent, SavedPasswordsOwner, SavedPasswordsScreen};
use super::settings;
use super::skill_catalog::{SkillCatalog, SkillCatalogIntent, SkillCatalogScreen};
use super::skill_sources::{SkillSources, SkillSourcesIntent, SkillSourcesScreen};
use super::ssh_prompt;
use super::workspace_power::{PowerIntent, PowerScreen, WorkspacePower};
use super::workspace_settings::{
    WorkspaceSettingsIntent, WorkspaceSettingsOwner, WorkspaceSettingsScreen,
};
use super::workspace_share::{ShareIntent, ShareScreen, WorkspaceShare};
use super::workspace_usage::{UsageIntent, UsageScreen, WorkspaceUsage};
use super::{
    browser_library::{BrowserLibraryAction, LibraryRow, Section},
    browser_session::{AddressSuggestion, BrowserBookmarkTarget, BrowserScreen, BrowserSession},
    canvas::CanvasDocument,
    editor::{EditorAction, EditorDraftInput, MarkdownWebLink},
    file_drop::DEFAULT_DROP_PARENT,
    files::FilesAction,
    files_session::{FileClipboard, FilesScreen, FilesSession},
    layout_session::{
        CanvasArrangementRequest, CanvasGeometryChange, CanvasSharedResize, LayoutEdits,
        LayoutWrites, arrange_canvas, change_canvas_geometry, change_shared_border,
        create_related_panel, edit_dock,
    },
    relation_session::{RelationChange, RelationReply, RelationWrites},
    repository::RepositoryAction,
    repository_session::{RepositoryScreen, RepositorySession, WorktreeTerminal},
    review_session::{ReviewAction, ReviewScreens, ReviewSessions},
    terminal_caption_session::{
        TerminalCaptionChange, TerminalCaptionReply, TerminalCaptionWrites,
    },
    terminal_keys::TerminalInput,
    terminal_session::{
        ConversationAction, PromptQueueAction, ShellContinuation, TerminalCopyScope, TerminalPanes,
        TerminalScroll, TerminalSearchAction, TerminalViews, UsageAction,
    },
};
use cate_client::{
    DocumentConnectionState, LayoutHistoryDirection, NotificationSettings, PresenceView, TrustState,
};
use cate_desktop::{
    DesktopNavigation, DesktopSshReleaseConfig, DesktopWorkspace, DesktopWorkspaceConnection,
    DesktopWorkspaces, EngineRecoveryPrompt, IdleUpdateProgress, IdleUpdateResult,
    LocalReconnectProgress, LocalReconnectSession, NotificationPreferenceChange,
    SelectedWorkspaceProgress,
};
use cate_foundation::WorkspaceStopped;
use cate_model::{EpochId, PanelId, PanelKind};
use cate_protocol::{
    DocumentWarning, PersistenceProblem,
    browser_host::{PageHistoryDirection, PageKey},
    file_rpc::{FileHandoff, FilePath},
    presence_rpc::{Attention, PresenceEntry},
    repository_rpc::ExternalFileRequest,
    terminal_rpc::LaunchPalette,
};
use std::{
    collections::BTreeMap, ffi::OsString, io, num::NonZeroU64, os::unix::ffi::OsStringExt,
    path::PathBuf, sync::Arc, thread::JoinHandle,
};
use tokio::sync::{mpsc, watch};

mod browser_history;
mod browser_page;
mod browser_tabs;
#[cfg(test)]
mod canvas_editor_test;
pub(super) use browser_page::{
    BrowserCanvasDemand, BrowserFrameImport, BrowserKeyboardFocus, BrowserUpdate,
};
#[cfg(test)]
mod canvas_drop_test;
#[cfg(test)]
mod directory_creation_test;
#[cfg(test)]
mod file_copy_test;
#[cfg(test)]
mod file_drop_test;
#[cfg(test)]
mod file_export_test;
#[cfg(test)]
mod image_preview_test;
#[cfg(test)]
mod lifecycle_test;
mod presence;
#[cfg(test)]
mod presence_test;
mod remote;
#[cfg(test)]
mod remote_test;
#[cfg(test)]
mod repository_index_test;
#[cfg(test)]
mod runtime_update_test;
#[cfg(test)]
mod share_test;
#[cfg(test)]
mod skill_catalog_test;
mod terminal_startup_probe;
mod windows;
#[cfg(test)]
use cate_desktop::DesktopDevice;
pub(super) use windows::{WindowOpener, WindowPorts};

const WINDOW: NonZeroU64 = NonZeroU64::MIN;

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct CanvasDemand {
    pub folder: Option<DesktopWorkspace>,
    pub terminals: Vec<PanelId>,
    pub review: Vec<PanelId>,
    pub browser: Vec<BrowserCanvasDemand>,
    pub preferred_browser: Option<PanelId>,
    pub pdf: Option<BrowserCanvasDemand>,
}

impl CanvasDemand {
    fn browser_inputs<'a>(
        &'a self,
        folder: &DesktopWorkspace,
        attachment: Option<u64>,
    ) -> impl Iterator<Item = &'a BrowserCanvasDemand> {
        let matches_folder = self.folder.as_ref() == Some(folder);
        let preferred = self.preferred_browser.as_ref();
        let first = self
            .browser
            .iter()
            .find(|page| Some(&page.panel) == preferred);
        first
            .into_iter()
            .chain(
                self.browser
                    .iter()
                    .filter(move |page| Some(&page.panel) != preferred),
            )
            .filter(move |page| matches_folder && Some(page.attachment) == attachment)
    }

    fn pdf_input(
        &self,
        folder: &DesktopWorkspace,
        attachment: Option<u64>,
        files: &FilesSession,
    ) -> Option<&BrowserCanvasDemand> {
        let preview = files.pdf()?;
        self.pdf.as_ref().filter(|page| {
            self.folder.as_ref() == Some(folder)
                && Some(page.attachment) == attachment
                && preview.matches_demand(page)
        })
    }

    fn active_browser_input(
        &self,
        folder: &DesktopWorkspace,
        attachment: Option<u64>,
        files: &FilesSession,
        target: &BrowserCanvasDemand,
    ) -> Option<&BrowserCanvasDemand> {
        if files.pdf().is_some() {
            self.pdf_input(folder, attachment, files)
                .filter(|page| *page == target)
        } else {
            self.browser_inputs(folder, attachment)
                .find(|page| *page == target)
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct PresenceInput {
    pub attachment: u64,
    pub view: PresenceView,
    pub interaction: u64,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct PresenceScreen {
    pub attachment: u64,
    pub collaborators: Vec<PresenceEntry>,
}

pub(super) enum Request {
    Open(PathBuf),
    /// Reopen the last opened workspace still in the sidebar (the launch
    /// window, legacy `restoreLastWorkspace`); Welcome stays otherwise.
    OpenLastWorkspace,
    ToggleCanvasSnapping,
    ToggleCanvasPlacementPicker,
    ToggleWarnBeforeQuit,
    ChangeNotificationPreference(NotificationPreferenceChange),
    /// Persist this device's theme choice (the view already shows it).
    SaveAppearance(cate_desktop::AppearancePreferences),
    SaveShortcuts(cate_desktop::ShortcutPreferences),
    /// Persist this device's terminal settings.
    SaveTerminalPreferences(cate_desktop::TerminalPreferences),
    /// Persist this device's editor settings (the view already shows them).
    SaveEditorPreferences(cate_desktop::EditorPreferences),
    /// Persist this device's sidebar settings (the view already shows them).
    SaveSidebarPreferences(cate_desktop::SidebarPreferences),
    /// Persist this device's shell state (sidebar width, What's New seen).
    SaveUiState(cate_desktop::DesktopUiState),
    /// Persist how this device shows diffs in every Review panel.
    SaveReviewPreferences(cate_desktop::ReviewPreferences),
    ShowJoin,
    JoinWorkspace(zeroize::Zeroizing<String>),
    RemotePicker,
    Picker(u64, PickerAction),
    CancelSshPrompt(Arc<ssh_prompt::Prompt>),
    StartRuntime(DesktopWorkspace, WorkspaceStopped),
    /// Open the workspace shown by `Screen::OpeningFailed` again.
    RetryOpen(DesktopWorkspace),
    /// Reconnect a shown workspace whose connection stopped retrying.
    RetryConnection(DesktopWorkspace),
    /// Reconnect the shown workspace now, even while connected (legacy
    /// `reconnectWorkspace`): the document and sessions load again.
    ReconnectWorkspace(DesktopWorkspace),
    AskRuntimeStop(DesktopWorkspace),
    AnswerRuntimeStop {
        folder: DesktopWorkspace,
        request: u64,
        approved: bool,
    },
    AnswerRuntimeUpdate {
        folder: DesktopWorkspace,
        request: u64,
        approved: bool,
    },
    SavedWorkspace(DesktopWorkspace, SavedWorkspaceAction),
    /// The sidebar's workspaces in a new order (a row dragged elsewhere).
    ReorderWorkspaces(Vec<DesktopWorkspace>),
    /// Gives a workspace a name; a blank one restores its folder name.
    RenameWorkspace(DesktopWorkspace, String),
    ReviewLayout {
        folder: DesktopWorkspace,
        operation: Box<cate_model::Operation>,
    },
    BrowserPanel {
        folder: DesktopWorkspace,
        epoch: EpochId,
        operation: Box<cate_model::Operation>,
        source: Option<BrowserPageSource>,
        focus: Option<u64>,
    },
    BrowserPageScroll {
        folder: DesktopWorkspace,
        demand: BrowserCanvasDemand,
        x: u16,
        y: u16,
        delta_x: i32,
        delta_y: i32,
    },
    BrowserPageClick {
        folder: DesktopWorkspace,
        demand: BrowserCanvasDemand,
        x: u16,
        y: u16,
    },
    BrowserPageKey {
        folder: DesktopWorkspace,
        demand: BrowserCanvasDemand,
        key: PageKey,
        focus: Arc<BrowserKeyboardFocus>,
    },
    BrowserPageReload {
        folder: DesktopWorkspace,
        demand: BrowserCanvasDemand,
        traversal: Option<PageHistoryDirection>,
        /// Reload after the host drops its HTTP cache.
        force: bool,
    },
    PdfInteraction {
        folder: DesktopWorkspace,
        demand: BrowserCanvasDemand,
        action: cate_desktop::PdfPageAction,
    },
    Relation {
        folder: DesktopWorkspace,
        change: Box<RelationChange>,
        reply: RelationReply,
    },
    RenameTerminalCaption {
        folder: DesktopWorkspace,
        change: Box<TerminalCaptionChange>,
        reply: TerminalCaptionReply,
    },
    LayoutHistory {
        folder: DesktopWorkspace,
        epoch: EpochId,
        direction: LayoutHistoryDirection,
    },
    EditCanvasGeometry {
        folder: DesktopWorkspace,
        change: Box<CanvasGeometryChange>,
    },
    ResizeSharedBorder {
        folder: DesktopWorkspace,
        change: Box<CanvasSharedResize>,
    },
    ArrangeCanvas {
        folder: DesktopWorkspace,
        request: Box<CanvasArrangementRequest>,
    },
    /// A dock drop, divider move or tab close.
    DockLayout {
        folder: DesktopWorkspace,
        epoch: EpochId,
        operation: Box<cate_model::Operation>,
    },
    /// A relation grip dropped on empty canvas: the picked panel and the
    /// relation to it.
    CreateRelatedPanel {
        folder: DesktopWorkspace,
        epoch: EpochId,
        create: Box<cate_model::Operation>,
        relation: Box<(cate_model::RelationId, cate_model::Relation)>,
    },
    Review {
        folder: DesktopWorkspace,
        panel: PanelId,
        action: ReviewAction,
    },
    TerminalSearch {
        folder: DesktopWorkspace,
        action: TerminalSearchAction,
    },
    TerminalConversation {
        folder: DesktopWorkspace,
        target: cate_protocol::external_api::TerminalResource,
        action: ConversationAction,
    },
    /// Watch the conversations of these visible running agent threads.
    ThreadActivity {
        folder: DesktopWorkspace,
        targets: Vec<cate_protocol::external_api::TerminalResource>,
    },
    TerminalUsage {
        folder: DesktopWorkspace,
        target: cate_protocol::external_api::TerminalResource,
        action: UsageAction,
    },
    TerminalPromptQueue {
        folder: DesktopWorkspace,
        target: cate_protocol::external_api::TerminalResource,
        action: PromptQueueAction,
    },
    AnswerTrust {
        request: u64,
        trusted: bool,
    },
    Back,
    Power {
        folder: DesktopWorkspace,
        intent: PowerIntent,
    },
    WorkspaceSettings {
        folder: DesktopWorkspace,
        intent: WorkspaceSettingsIntent,
    },
    SavedPasswords {
        folder: DesktopWorkspace,
        intent: SavedPasswordsIntent,
    },
    Share {
        folder: DesktopWorkspace,
        intent: ShareIntent,
    },
    SkillCatalog {
        folder: DesktopWorkspace,
        intent: SkillCatalogIntent,
    },
    HistoricalUsage {
        folder: DesktopWorkspace,
        intent: UsageIntent,
    },
    SkillSources {
        folder: DesktopWorkspace,
        intent: SkillSourcesIntent,
    },
    /// Search the shown workspace's file names for the palette.
    PaletteFiles {
        folder: DesktopWorkspace,
        query: String,
    },
    RecoverEngine {
        folder: DesktopWorkspace,
        prompt: Box<EngineRecoveryPrompt>,
    },
    Repository {
        folder: DesktopWorkspace,
        intent: RepositoryIntent,
    },
    Files {
        folder: DesktopWorkspace,
        intent: FilesIntent,
    },
    MountCanvasFiles {
        folder: DesktopWorkspace,
        epoch: EpochId,
        panel: PanelId,
        path: Option<FilePath>,
    },
    CanvasFiles {
        folder: DesktopWorkspace,
        mount: CanvasFilesMount,
        intent: FilesIntent,
    },
    CreateCanvasEditor {
        folder: DesktopWorkspace,
        epoch: EpochId,
        operation: Box<cate_model::Operation>,
    },
    /// Creates a Files panel for a file and mounts it at `line` once the
    /// runtime confirms the panel (a terminal file link).
    OpenCanvasFile {
        folder: DesktopWorkspace,
        epoch: EpochId,
        operation: Box<cate_model::Operation>,
        line: Option<u32>,
    },
    /// Removes a live terminal's panel; `discard` is the person's answer
    /// to closing the program it runs.
    RemoveTerminal {
        folder: DesktopWorkspace,
        epoch: EpochId,
        panel: cate_model::PanelId,
        discard: bool,
    },
    /// Closes a canvas panel after moving `moves` to another canvas, in one
    /// undoable batch; the terminals still on it are discarded.
    CloseCanvas {
        folder: DesktopWorkspace,
        epoch: EpochId,
        panel: cate_model::PanelId,
        moves: Vec<(cate_model::PanelId, cate_model::PlacementTarget)>,
    },
    /// Files dropped on a remote workspace's terminal: copied into its
    /// `.cate/tmp`, then their paths pasted at the prompt.
    DropOnTerminal {
        folder: DesktopWorkspace,
        panel: cate_model::PanelId,
        cursor: cate_protocol::terminal_screen::Cursor,
        paths: Vec<std::path::PathBuf>,
    },
    /// Mounts the Files panel already showing a terminal link's file at its
    /// line.
    RevealCanvasFile {
        folder: DesktopWorkspace,
        panel: cate_model::PanelId,
        path: FilePath,
        line: Option<u32>,
    },
    /// The workspace file a terminal's link path names.
    ResolveTerminalLink {
        folder: DesktopWorkspace,
        request: cate_protocol::terminal_rpc::TerminalLinkRequest,
        /// The file, and the document worktree holding it.
        reply: tokio::sync::oneshot::Sender<Option<(FilePath, Option<cate_model::WorktreeId>)>>,
    },
    Browser {
        folder: DesktopWorkspace,
        intent: BrowserIntent,
    },
    StartTerminal(cate_protocol::terminal_rpc::SessionId),
    /// Ask the runtime again which agent CLIs it can start.
    RefreshAgents {
        folder: DesktopWorkspace,
    },
    /// Stop the running turn of the agent in a terminal.
    InterruptAgent {
        folder: DesktopWorkspace,
        target: cate_protocol::external_api::TerminalResource,
    },
    /// Save whether Cate installs its hooks for one agent CLI.
    AgentHookMode {
        folder: DesktopWorkspace,
        provider: cate_model::AgentProvider,
        mode: cate_model::AgentHookMode,
    },
    /// Create a terminal panel and start the picked agent CLI in it, or
    /// its install or sign-in command.
    SpawnAgent {
        folder: DesktopWorkspace,
        epoch: EpochId,
        provider: cate_model::AgentProvider,
        setup: Option<cate_protocol::terminal_rpc::AgentSetupAction>,
        operation: Box<cate_model::Operation>,
    },
    /// Settings › Providers opened or closed: keep agent setup current.
    WatchAgentSetup {
        folder: DesktopWorkspace,
        watched: bool,
    },
    /// Settings › Providers Cancel: stop the running setup terminal.
    CancelAgentSetup {
        folder: DesktopWorkspace,
    },
    ResumeAgent {
        folder: DesktopWorkspace,
        request: Box<cate_protocol::terminal_rpc::ResumeAgentRequest>,
    },
    ContinueShell {
        folder: DesktopWorkspace,
        observed: Box<ShellContinuation>,
    },
    ReviewTerminalContinuation {
        folder: DesktopWorkspace,
        action: cate_client::SessionActionId,
        dismiss: bool,
    },
    TerminalInput {
        panel: cate_model::PanelId,
        cursor: cate_protocol::terminal_screen::Cursor,
        input: TerminalInput,
    },
    /// Arrow keys an Option-click sends to move the caret on `cursor`'s frame.
    TerminalCursorMove {
        panel: cate_model::PanelId,
        cursor: cate_protocol::terminal_screen::Cursor,
        bytes: Vec<u8>,
    },
    CopyTerminal {
        folder: DesktopWorkspace,
        scope: TerminalCopyScope,
        reply: tokio::sync::oneshot::Sender<Option<String>>,
    },
    ScrollTerminal {
        folder: DesktopWorkspace,
        session: cate_protocol::terminal_rpc::SessionId,
        cursor: cate_protocol::terminal_screen::Cursor,
        action: TerminalScroll,
    },
    FitTerminal {
        panel: cate_model::PanelId,
        cursor: cate_protocol::terminal_screen::Cursor,
        size: cate_protocol::terminal_screen::Size,
    },
}

#[derive(Clone, Copy)]
pub(super) enum SavedWorkspaceAction {
    Open,
    Close,
    Forget,
}

pub(super) enum RepositoryIntent {
    Open,
    Close,
    Action(RepositoryAction),
}

pub(super) enum FilesIntent {
    Open,
    Close,
    Browse,
    Action(FilesAction),
    Editor(u64, EditorAction),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CanvasFilesMount {
    pub panel: PanelId,
    pub generation: u64,
}

pub(super) enum BrowserIntent {
    Open,
    OpenSection(Section),
    SuggestAddress {
        epoch: cate_model::EpochId,
        query: String,
        reply: tokio::sync::oneshot::Sender<Vec<AddressSuggestion>>,
    },
    BookmarkPage(BrowserBookmarkTarget),
    Close,
    Action(BrowserLibraryAction),
}

pub(super) enum BrowserPageSource {
    Library(LibraryRow),
    Markdown { editor: u64, link: MarkdownWebLink },
    Traversal(super::browser_traversal::Direction),
}

pub(super) struct EditorDraft {
    pub folder: DesktopWorkspace,
    pub editor: u64,
    pub input: EditorDraftInput,
}

/// The header status of a trusted, connected workspace. Legacy shows
/// nothing for it; the header keeps it as the status's accessible value.
pub(super) const TRUSTED_STATUS: &str = "Trusted workspace";

#[derive(Clone)]
pub(super) struct Snapshot {
    pub history: WorkspaceHistory,
    pub direct_device_key: Option<Arc<str>>,
    pub screen: Screen,
    pub notice: Option<String>,
    pub ssh_prompt: Option<Arc<ssh_prompt::Prompt>>,
    pub canvas_snapping: bool,
    /// Settings › Canvas's "Recommend where new panels go".
    pub canvas_placement_picker: bool,
    /// Settings › General's "Warn before quit".
    pub warn_before_quit: bool,
    pub notification_settings: Option<NotificationSettings>,
    /// This device's saved theme choice, once read.
    pub appearance: Option<cate_desktop::AppearancePreferences>,
    pub shortcuts: Option<cate_desktop::ShortcutPreferences>,
    /// This device's terminal settings, once read.
    pub terminal_preferences: Option<cate_desktop::TerminalPreferences>,
    /// This device's editor settings, once read.
    pub editor_preferences: Option<cate_desktop::EditorPreferences>,
    /// This device's sidebar settings, once read.
    pub sidebar_preferences: Option<cate_desktop::SidebarPreferences>,
    /// This device's shell state, once read.
    pub ui_state: Option<cate_desktop::DesktopUiState>,
    /// How this device shows Review diffs (legacy defaults until read).
    pub review_preferences: cate_desktop::ReviewPreferences,
    pub notification_feed: Option<notifications::Feed>,
    pub historical_usage: Arc<UsageScreen>,
    pub agents: Arc<AgentSpawnScreen>,
    /// The latest agent activity of the shown workspace, for panel decorations.
    pub agent_activity: Option<Arc<cate_desktop::AgentNotificationSnapshot>>,
    /// One line of what each watched running agent thread does now.
    pub thread_activity: Arc<BTreeMap<PanelId, String>>,
    /// The palette's latest file name search in the shown workspace.
    pub palette_files: Option<Arc<super::palette::FileHits>>,
}

impl Snapshot {
    fn starting() -> Self {
        Self {
            history: WorkspaceHistory::default(),
            direct_device_key: None,
            screen: Screen::Starting,
            notice: None,
            ssh_prompt: None,
            canvas_snapping: false,
            canvas_placement_picker: true,
            warn_before_quit: false,
            notification_settings: None,
            appearance: None,
            shortcuts: None,
            terminal_preferences: None,
            editor_preferences: None,
            sidebar_preferences: None,
            ui_state: None,
            review_preferences: Default::default(),
            notification_feed: None,
            historical_usage: Arc::default(),
            agents: Arc::default(),
            agent_activity: None,
            thread_activity: Arc::default(),
            palette_files: None,
        }
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct WorkspaceHistory {
    pub listed: Vec<DesktopWorkspace>,
    pub recent: Vec<DesktopWorkspace>,
    /// Names a person gave workspaces (Rename Workspace).
    pub names: Vec<(DesktopWorkspace, String)>,
}

impl WorkspaceHistory {
    /// The name a workspace row shows: the one given, else its folder's.
    pub fn name(&self, workspace: &DesktopWorkspace) -> String {
        self.names
            .iter()
            .find(|(named, _)| named == workspace)
            .map_or_else(
                || super::workspace_name(workspace),
                |(_, name)| name.clone(),
            )
    }
}

#[derive(Clone, PartialEq)]
pub(super) enum Screen {
    Starting,
    Welcome,
    Join,
    Opening,
    OpeningRuntimeUpdate {
        folder: DesktopWorkspace,
        control: Box<RuntimeUpdateControl>,
    },
    /// The open ended in a connection problem; Retry opens it again.
    OpeningFailed {
        folder: DesktopWorkspace,
        problem: Box<cate_desktop::ConnectionProblem>,
    },
    RemotePicker(Arc<PickerScreen>),
    RuntimeStopped {
        folder: DesktopWorkspace,
        stopped: WorkspaceStopped,
    },
    Trust {
        request: u64,
        folder: DesktopWorkspace,
    },
    Workspace {
        folder: DesktopWorkspace,
        status: &'static str,
        engine_recovery: Option<Box<EngineRecoveryPrompt>>,
        /// A connection that stopped retrying; Retry reconnects.
        connection_problem: Option<Box<cate_desktop::ConnectionProblem>>,
        document: Option<Arc<CanvasDocument>>,
        terminals: TerminalPanes,
        review: Arc<ReviewScreens>,
        repository: RepositoryScreen,
        files: FilesScreen,
        browser: BrowserScreen,
        power: Arc<PowerScreen>,
        workspace_settings: Arc<WorkspaceSettingsScreen>,
        saved_passwords: Arc<SavedPasswordsScreen>,
        share: Arc<ShareScreen>,
        skills: Arc<SkillsScreen>,
        continuation_recovery: Option<(cate_client::SessionActionId, ContinuationKind)>,
        runtime_stop: Option<Arc<RuntimeStopControl>>,
        runtime_update: Option<Arc<RuntimeUpdateControl>>,
        warnings: WorkspaceWarnings,
        presence: Option<Arc<PresenceScreen>>,
    },
    Unavailable,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ContinuationKind {
    Agent,
    Shell,
}

impl ContinuationKind {
    fn action_label(self) -> &'static str {
        match self {
            Self::Agent => "resume the agent",
            Self::Shell => "continue in a shell",
        }
    }

    fn unconfirmed(self) -> &'static str {
        match self {
            Self::Agent => "The runtime did not confirm whether the agent resumed.",
            Self::Shell => "The runtime did not confirm whether the shell started.",
        }
    }

    pub(super) fn retry_label(self) -> &'static str {
        match self {
            Self::Agent => "Retry Resume",
            Self::Shell => "Retry Shell Continuation",
        }
    }

    fn outcome(
        self,
        outcome: cate_protocol::terminal_rpc::LaunchOutcome,
        uncertain: bool,
    ) -> Option<String> {
        use cate_protocol::terminal_rpc::LaunchOutcome;
        match outcome {
            LaunchOutcome::Started { .. } => None,
            LaunchOutcome::Rejected { .. } if uncertain => Some(self.unconfirmed().into()),
            LaunchOutcome::Rejected { reason } => {
                Some(format!("Could not {} ({reason:?}).", self.action_label()))
            }
        }
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct SkillsScreen {
    pub catalog: SkillCatalogScreen,
    pub sources: SkillSourcesScreen,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) enum RuntimeStopControl {
    Ready,
    Confirm {
        request: u64,
        clients: u32,
        busy: bool,
    },
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct RuntimeUpdateControl {
    pub request: u64,
    pub target: cate_protocol::VersionInfo,
}

impl RuntimeUpdateControl {
    fn new(next_prompt: &mut u64, target: &cate_protocol::VersionInfo) -> io::Result<Self> {
        *next_prompt = next_prompt
            .checked_add(1)
            .ok_or_else(|| io::Error::other("workspace request IDs exhausted"))?;
        Ok(Self {
            request: *next_prompt,
            target: target.clone(),
        })
    }
}

/// The runtime epoch of a live, admitted workspace connection.
pub(super) fn admitted_epoch(client: &LocalReconnectSession) -> Option<&EpochId> {
    let core = client.session().core();
    if !matches!(client.state(), cate_client::ReconnectState::Live { .. })
        || core.state() != DocumentConnectionState::Live
    {
        return None;
    }
    core.projection()
        .map(|projection| &projection.confirmed().epoch)
}

fn update_progress(stage: IdleUpdateProgress) -> String {
    match stage {
        IdleUpdateProgress::Checking => "Checking engine update…",
        IdleUpdateProgress::Verifying => "Verifying engine update…",
        IdleUpdateProgress::Stopping => "Stopping previous engine…",
        IdleUpdateProgress::Launching => "Starting replacement engine…",
        IdleUpdateProgress::Synchronizing => "Synchronizing workspace…",
    }
    .into()
}

fn update_outcome(result: io::Result<Option<IdleUpdateResult>>) -> Option<String> {
    match result {
        Ok(Some(IdleUpdateResult::Updated)) => Some("Workspace engine updated.".into()),
        Ok(Some(IdleUpdateResult::Shared)) => {
            Some("Other connected clients are using this workspace runtime.".into())
        }
        Ok(Some(IdleUpdateResult::RepairUnsupported)) => {
            Some("The workspace runtime could not be repaired from this device.".into())
        }
        Err(error) => Some(format!("The workspace engine update failed. {error}")),
        _ => None,
    }
}

/// An open that ended in a connection problem, with any update notice.
#[derive(Debug)]
struct OpenFailure {
    problem: cate_desktop::ConnectionProblem,
    notice: Option<String>,
}

impl std::fmt::Display for OpenFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.problem.fmt(f)
    }
}

impl std::error::Error for OpenFailure {}

/// Every window recovery slot of the workspace is held by other main
/// windows or other Cate processes on this device.
fn recovery_held_elsewhere(error: &io::Error) -> bool {
    let mut cause = error
        .get_ref()
        .map(|cause| cause as &(dyn std::error::Error + 'static));
    while let Some(current) = cause {
        if let Some(cate_desktop::DocumentTransportError::Recovery(
            cate_desktop::DocumentRecoveryError::Io(io),
        )) = current.downcast_ref()
        {
            return io.kind() == io::ErrorKind::WouldBlock;
        }
        cause = current.source();
    }
    false
}

fn open_failure(problem: cate_desktop::ConnectionProblem, notice: Option<String>) -> io::Error {
    io::Error::other(OpenFailure { problem, notice })
}

enum WorkspaceOpen {
    Folder(Option<FileHandoff>),
    Saved,
    Join(cate_protocol::pairing::DirectInvitation),
    Start(WorkspaceStopped),
}

type StoppedWorkspace = (DesktopWorkspace, WorkspaceStopped);

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct WorkspaceWarnings {
    pub quarantined: bool,
    pub persistence: Option<PersistenceProblem>,
}

impl WorkspaceWarnings {
    fn allows_layout_edits(self) -> bool {
        !self.quarantined && self.persistence.is_none()
    }
}

pub(super) struct Worker {
    /// The first main window's channels.
    pub window: WindowPorts,
    /// Opens further main windows on the same device.
    pub windows: WindowOpener,
    pub shutdown: watch::Sender<bool>,
    pub finished: watch::Receiver<bool>,
    pub terminal_palette: watch::Sender<LaunchPalette>,
    /// Client-local work every window holds while quitting would cut it off.
    pub quit_blockers: super::quit_blockers::QuitBlockers,
    pub thread: JoinHandle<io::Result<()>>,
}

impl Worker {
    pub fn start() -> io::Result<Self> {
        let (shutdown, closing) = watch::channel(false);
        let quit_blockers = super::quit_blockers::QuitBlockers::default();
        let shared = windows::DriverShared {
            ssh_launcher: settings::ssh_launcher()?,
            ssh_helper: std::env::current_exe()?,
            ssh_prompt_root: settings::ssh_prompt_root()?,
            closing,
            quit_blockers: quit_blockers.clone(),
        };
        let (opener, mut opened) = mpsc::unbounded_channel();
        let windows = WindowOpener(opener);
        let window = windows
            .open()
            .ok_or_else(|| io::Error::other("the device worker closed"))?;
        let (done, finished) = watch::channel(false);
        let (terminal_palette, themed) = watch::channel(super::terminal_session::default_palette());
        let thread = std::thread::Builder::new()
            .name("cate-desktop-device".into())
            .spawn(move || {
                let result = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .and_then(|runtime| {
                        runtime.block_on(windows::run_device(&shared, &mut opened, themed))
                    });
                if let Err(error) = &result {
                    eprintln!("cate-desktop device: {error}");
                    windows::show_device_error(&shared, &mut opened, error);
                }
                done.send_replace(true);
                result
            })?;
        Ok(Self {
            window,
            windows,
            shutdown,
            finished,
            terminal_palette,
            quit_blockers,
            thread,
        })
    }
}

#[derive(Default)]
struct DriveState {
    next_prompt: u64,
    file_clipboard: FileClipboard,
    presence_attachment: u64,
    browser_updates: Option<mpsc::Sender<BrowserUpdate>>,
    handoff: Option<(DesktopWorkspace, FileHandoff)>,
    /// A folder Open requested while a workspace was shown: it opens once
    /// that workspace has left.
    next_open: Option<PathBuf>,
    /// The app theme's terminal colors for new shells.
    terminal_palette: Option<watch::Receiver<LaunchPalette>>,
}

/// Publishes outside edits of the device settings the worker shows, once per
/// change. A failed read keeps the shown value; startup reports read errors.
async fn observe_device_settings(
    workspaces: &DesktopWorkspaces,
    updates: watch::Sender<Snapshot>,
) -> std::convert::Infallible {
    fn publish<T: PartialEq>(
        updates: &watch::Sender<Snapshot>,
        read: io::Result<T>,
        field: impl FnOnce(&mut Snapshot) -> &mut T,
    ) {
        if let Ok(value) = read {
            updates.send_if_modified(|snapshot| {
                let shown = field(snapshot);
                let changed = *shown != value;
                if changed {
                    *shown = value;
                }
                changed
            });
        }
    }
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        publish(&updates, workspaces.canvas_snapping().await, |s| {
            &mut s.canvas_snapping
        });
        publish(&updates, workspaces.canvas_placement_picker().await, |s| {
            &mut s.canvas_placement_picker
        });
        publish(&updates, workspaces.warn_before_quit().await, |s| {
            &mut s.warn_before_quit
        });
        publish(
            &updates,
            workspaces.notification_settings().await.map(Some),
            |s| &mut s.notification_settings,
        );
        publish(
            &updates,
            workspaces.appearance_preferences().await.map(Some),
            |s| &mut s.appearance,
        );
        publish(
            &updates,
            workspaces.shortcut_preferences().await.map(Some),
            |s| &mut s.shortcuts,
        );
        publish(&updates, workspaces.review_preferences().await, |s| {
            &mut s.review_preferences
        });
        publish(
            &updates,
            workspaces.editor_preferences().await.map(Some),
            |s| &mut s.editor_preferences,
        );
        publish(
            &updates,
            workspaces.sidebar_preferences().await.map(Some),
            |s| &mut s.sidebar_preferences,
        );
    }
}

struct Owner {
    incoming: mpsc::Receiver<Request>,
    demanded_canvas: watch::Receiver<CanvasDemand>,
    presence_input: watch::Receiver<Option<PresenceInput>>,
    drafts: watch::Receiver<Option<EditorDraft>>,
    editor_generation: u64,
    ssh_launcher: PathBuf,
    ssh_helper: PathBuf,
    ssh_prompt_root: PathBuf,
    ssh_scope: Option<ssh_prompt::Scope>,
    ssh_releases: Option<Arc<DesktopSshReleaseConfig>>,
    exports: Option<super::file_export::FileExports>,
    updates: watch::Sender<Snapshot>,
    closing: watch::Receiver<bool>,
    quit_blockers: super::quit_blockers::QuitBlockers,
}

impl Owner {
    #[cfg(test)]
    async fn drive(&mut self, workspaces: &DesktopWorkspaces) -> io::Result<()> {
        self.drive_with_browser_updates(workspaces, None, None)
            .await
    }

    async fn drive_with_browser_updates(
        &mut self,
        workspaces: &DesktopWorkspaces,
        browser_updates: Option<mpsc::Sender<BrowserUpdate>>,
        terminal_palette: Option<watch::Receiver<LaunchPalette>>,
    ) -> io::Result<()> {
        let observe = observe_device_settings(workspaces, self.updates.clone());
        tokio::select! {
            result = self.drive_screens(workspaces, browser_updates, terminal_palette) => result,
            never = observe => match never {},
        }
    }

    async fn drive_screens(
        &mut self,
        workspaces: &DesktopWorkspaces,
        browser_updates: Option<mpsc::Sender<BrowserUpdate>>,
        terminal_palette: Option<watch::Receiver<LaunchPalette>>,
    ) -> io::Result<()> {
        let key =
            cate_protocol::pairing::format_direct_device_key(workspaces.identity().public_key())
                .ok_or_else(|| io::Error::other("Invalid desktop Direct public key"))?;
        self.updates
            .send_modify(|snapshot| snapshot.direct_device_key = Some(key.into()));
        let mut preference_error = match workspaces.canvas_snapping().await {
            Ok(enabled) => {
                self.updates
                    .send_modify(|snapshot| snapshot.canvas_snapping = enabled);
                None
            }
            Err(error) => Some(format!("Could not read canvas settings. {error}")),
        };
        if let Ok(enabled) = workspaces.canvas_placement_picker().await {
            self.updates
                .send_modify(|snapshot| snapshot.canvas_placement_picker = enabled);
        }
        match workspaces.warn_before_quit().await {
            Ok(enabled) => self
                .updates
                .send_modify(|snapshot| snapshot.warn_before_quit = enabled),
            Err(error) => {
                preference_error
                    .get_or_insert_with(|| format!("Could not read general settings. {error}"));
            }
        }
        match workspaces.notification_settings().await {
            Ok(settings) => self
                .updates
                .send_modify(|snapshot| snapshot.notification_settings = Some(settings)),
            Err(error) => {
                preference_error.get_or_insert_with(|| {
                    format!("Could not read notification settings. {error}")
                });
            }
        }
        match workspaces.appearance_preferences().await {
            Ok(appearance) => self
                .updates
                .send_modify(|snapshot| snapshot.appearance = Some(appearance)),
            Err(error) => {
                preference_error
                    .get_or_insert_with(|| format!("Could not read appearance settings. {error}"));
            }
        }
        match workspaces.shortcut_preferences().await {
            Ok(shortcuts) => self
                .updates
                .send_modify(|snapshot| snapshot.shortcuts = Some(shortcuts)),
            Err(error) => {
                preference_error
                    .get_or_insert_with(|| format!("Could not read shortcut settings. {error}"));
            }
        }
        match workspaces.ui_state().await {
            Ok(state) => self
                .updates
                .send_modify(|snapshot| snapshot.ui_state = Some(state)),
            Err(error) => {
                preference_error
                    .get_or_insert_with(|| format!("Could not read the sidebar state. {error}"));
            }
        }
        match workspaces.review_preferences().await {
            Ok(review) => self
                .updates
                .send_modify(|snapshot| snapshot.review_preferences = review),
            Err(error) => {
                preference_error
                    .get_or_insert_with(|| format!("Could not read review settings. {error}"));
            }
        }
        match workspaces.editor_preferences().await {
            Ok(editor) => self
                .updates
                .send_modify(|snapshot| snapshot.editor_preferences = Some(editor)),
            Err(error) => {
                preference_error
                    .get_or_insert_with(|| format!("Could not read editor settings. {error}"));
            }
        }
        match workspaces.sidebar_preferences().await {
            Ok(sidebar) => self
                .updates
                .send_modify(|snapshot| snapshot.sidebar_preferences = Some(sidebar)),
            Err(error) => {
                preference_error
                    .get_or_insert_with(|| format!("Could not read sidebar settings. {error}"));
            }
        }
        match workspaces.terminal_preferences().await {
            Ok(terminal) => {
                self.install_terminal_preferences(workspaces, terminal)
                    .await
            }
            Err(error) => {
                preference_error
                    .get_or_insert_with(|| format!("Could not read terminal settings. {error}"));
            }
        }
        let mut navigation = workspaces.observe_navigation()?;
        if let Err(error) = self.refresh_history(workspaces).await {
            let message = format!("Could not read workspace history. {error}");
            preference_error = Some(match preference_error {
                Some(previous) => format!("{previous}\n{message}"),
                None => message,
            });
        }
        navigation.open_window(WINDOW, None)?;
        self.show(Screen::Welcome, preference_error);
        let mut drive_state = DriveState {
            browser_updates,
            terminal_palette,
            ..DriveState::default()
        };
        let mut stopped_workspace: Option<StoppedWorkspace> = None;
        let mut failed_open: Option<DesktopWorkspace> = None;
        loop {
            let mut machine = None;
            let (folder, intent) = if let Some((folder, proof)) = drive_state.handoff.take() {
                if *self.closing.borrow() {
                    break;
                }
                (folder, WorkspaceOpen::Folder(Some(proof)))
            } else if let Some(folder) = drive_state.next_open.take() {
                if *self.closing.borrow() {
                    break;
                }
                (DesktopWorkspace::Local(folder), WorkspaceOpen::Folder(None))
            } else {
                let incoming = tokio::select! {
                    biased;
                    _ = self.closing.wait_for(|closing| *closing) => break,
                    incoming = self.incoming.recv() => incoming,
                    _ = Self::wait_for_export(&mut self.exports) => continue,
                    result = workspaces.host().step() => {
                        result?;
                        continue;
                    }
                };
                let Some(incoming) = incoming else {
                    break;
                };
                match incoming {
                    Request::Open(folder) => {
                        (DesktopWorkspace::Local(folder), WorkspaceOpen::Folder(None))
                    }
                    Request::OpenLastWorkspace
                        if matches!(self.updates.borrow().screen, Screen::Welcome) =>
                    {
                        match workspaces.history().list().await {
                            Ok(history) => match history.launch_workspace() {
                                Some(folder) => (folder.clone(), WorkspaceOpen::Saved),
                                None => continue,
                            },
                            Err(error) => {
                                let notice = format!("Could not read workspace history. {error}");
                                self.show(Screen::Welcome, Some(notice));
                                continue;
                            }
                        }
                    }
                    Request::ToggleCanvasSnapping => {
                        let notice = self.toggle_canvas_snapping(workspaces).await;
                        self.updates
                            .send_modify(|snapshot| snapshot.notice = notice);
                        continue;
                    }
                    Request::ToggleCanvasPlacementPicker => {
                        let notice = self.toggle_canvas_placement_picker(workspaces).await;
                        self.updates
                            .send_modify(|snapshot| snapshot.notice = notice);
                        continue;
                    }
                    Request::ToggleWarnBeforeQuit => {
                        let notice = self.toggle_warn_before_quit(workspaces).await;
                        self.updates
                            .send_modify(|snapshot| snapshot.notice = notice);
                        continue;
                    }
                    Request::SaveAppearance(appearance) => {
                        if let Some(notice) = self.save_appearance(workspaces, appearance).await {
                            self.updates
                                .send_modify(|snapshot| snapshot.notice = Some(notice));
                        }
                        continue;
                    }
                    Request::SaveShortcuts(shortcuts) => {
                        if let Some(notice) = self.save_shortcuts(workspaces, shortcuts).await {
                            self.updates
                                .send_modify(|snapshot| snapshot.notice = Some(notice));
                        }
                        continue;
                    }
                    Request::SaveUiState(state) => {
                        if let Some(notice) = self.save_ui_state(workspaces, state).await {
                            self.updates
                                .send_modify(|snapshot| snapshot.notice = Some(notice));
                        }
                        continue;
                    }
                    Request::SaveReviewPreferences(review) => {
                        if let Some(notice) = self.save_review_preferences(workspaces, review).await
                        {
                            self.updates
                                .send_modify(|snapshot| snapshot.notice = Some(notice));
                        }
                        continue;
                    }
                    Request::SaveTerminalPreferences(terminal) => {
                        if let Some(notice) =
                            self.save_terminal_preferences(workspaces, terminal).await
                        {
                            self.updates
                                .send_modify(|snapshot| snapshot.notice = Some(notice));
                        }
                        continue;
                    }
                    Request::SaveEditorPreferences(editor) => {
                        if let Some(notice) = self.save_editor_preferences(workspaces, editor).await
                        {
                            self.updates
                                .send_modify(|snapshot| snapshot.notice = Some(notice));
                        }
                        continue;
                    }
                    Request::SaveSidebarPreferences(sidebar) => {
                        if let Some(notice) =
                            self.save_sidebar_preferences(workspaces, sidebar).await
                        {
                            self.updates
                                .send_modify(|snapshot| snapshot.notice = Some(notice));
                        }
                        continue;
                    }
                    Request::ShowJoin
                        if matches!(self.updates.borrow().screen, Screen::Welcome) =>
                    {
                        self.show(Screen::Join, None);
                        continue;
                    }
                    Request::JoinWorkspace(code)
                        if matches!(self.updates.borrow().screen, Screen::Join) =>
                    {
                        let invitation = match cate_desktop::parse_direct_invitation(code.trim()) {
                            Ok(invitation) => invitation,
                            Err(error) => {
                                self.show(Screen::Join, Some(error.to_string()));
                                continue;
                            }
                        };
                        (
                            DesktopWorkspace::Direct {
                                scope: invitation.workspace,
                            },
                            WorkspaceOpen::Join(invitation),
                        )
                    }
                    Request::Back if matches!(self.updates.borrow().screen, Screen::Join) => {
                        self.show(Screen::Welcome, None);
                        continue;
                    }
                    Request::RemotePicker => match self
                        .pick_remote(workspaces, &mut drive_state.next_prompt)
                        .await
                    {
                        Ok(Some((folder, prepared))) => {
                            machine = Some(prepared);
                            (folder, WorkspaceOpen::Folder(None))
                        }
                        Ok(None) => {
                            self.close_ssh_scope().await;
                            self.show(Screen::Welcome, None);
                            continue;
                        }
                        Err(error) => {
                            self.close_ssh_scope().await;
                            self.show(Screen::Welcome, Some(error.to_string()));
                            continue;
                        }
                    },
                    Request::SavedWorkspace(folder, SavedWorkspaceAction::Open) => {
                        (folder, WorkspaceOpen::Saved)
                    }
                    Request::StartRuntime(folder, stopped)
                        if stopped_workspace.as_ref().is_some_and(|(shown, epoch)| {
                            shown == &folder && epoch == &stopped
                        }) =>
                    {
                        (folder, WorkspaceOpen::Start(stopped))
                    }
                    Request::Back if stopped_workspace.take().is_some() => {
                        self.show(Screen::Welcome, None);
                        continue;
                    }
                    Request::RetryOpen(folder) if failed_open.as_ref() == Some(&folder) => {
                        let intent = match &folder {
                            DesktopWorkspace::Local(_) => WorkspaceOpen::Folder(None),
                            DesktopWorkspace::Remote { .. } | DesktopWorkspace::Direct { .. } => {
                                WorkspaceOpen::Saved
                            }
                        };
                        (folder, intent)
                    }
                    Request::Back if failed_open.take().is_some() => {
                        self.show(Screen::Welcome, None);
                        continue;
                    }
                    Request::RenameWorkspace(workspace, name) => {
                        let notice = workspaces
                            .history()
                            .rename(&workspace, &name)
                            .await
                            .and(self.refresh_history(workspaces).await)
                            .err()
                            .map(|error| error.to_string());
                        if notice.is_some() {
                            self.updates
                                .send_modify(|snapshot| snapshot.notice = notice);
                        }
                        continue;
                    }
                    Request::ReorderWorkspaces(order) => {
                        let notice = Self::reorder_history(workspaces, &order)
                            .await
                            .err()
                            .map(|error| error.to_string());
                        let refreshed = self.refresh_history(workspaces).await;
                        self.updates.send_modify(|snapshot| {
                            snapshot.notice =
                                notice.or_else(|| refreshed.err().map(|error| error.to_string()))
                        });
                        continue;
                    }
                    Request::SavedWorkspace(workspace, action) => {
                        // Legacy `closeWorkspaces`: closing the shown (failed)
                        // workspace shows its nearest listed neighbour.
                        let successor = (matches!(action, SavedWorkspaceAction::Close)
                            && failed_open.as_ref() == Some(&workspace))
                        .then(|| {
                            super::sidebar_menu::next_after_close(
                                &self.updates.borrow().history.listed,
                                &workspace,
                            )
                        })
                        .flatten();
                        let history = workspaces.history();
                        let result = match action {
                            SavedWorkspaceAction::Close => history.close(&workspace).await,
                            SavedWorkspaceAction::Forget => {
                                workspaces.forget_closed(&workspace).await
                            }
                            SavedWorkspaceAction::Open => unreachable!(),
                        };
                        let refreshed = self.refresh_history(workspaces).await;
                        let notice = match (result, refreshed) {
                            (Ok(true), Ok(())) => None,
                            (Ok(false), Ok(())) => Some("The saved workspace list changed.".into()),
                            (Err(error), _) | (_, Err(error)) => Some(error.to_string()),
                        };
                        match successor {
                            Some(next) if notice.is_none() => (next, WorkspaceOpen::Saved),
                            _ => {
                                self.show(Screen::Welcome, notice);
                                continue;
                            }
                        }
                    }
                    _ => continue,
                }
            };
            if !matches!(intent, WorkspaceOpen::Start(_)) {
                stopped_workspace = None;
            }
            failed_open = None;
            let opened = folder.clone();
            if let DesktopWorkspace::Remote { target, .. } = &folder
                && machine.is_none()
            {
                self.show(Screen::Opening, None);
                let result = match self.remote_startup(workspaces, target.clone()) {
                    Ok(startup) => self.await_remote(workspaces, startup).await,
                    Err(error) => Err(error),
                };
                match result {
                    Ok(Some(prepared)) => machine = Some(prepared),
                    Ok(None) => {
                        self.close_ssh_scope().await;
                        self.show(Screen::Welcome, None);
                        continue;
                    }
                    Err(error) => {
                        self.close_ssh_scope().await;
                        self.show(Screen::Welcome, Some(error.to_string()));
                        continue;
                    }
                }
            }
            let prepared = match &folder {
                DesktopWorkspace::Remote { .. } => machine.as_ref(),
                DesktopWorkspace::Local(_) | DesktopWorkspace::Direct { .. } => None,
            };
            let joining = matches!(&intent, WorkspaceOpen::Join(_));
            let refresh_direct_history = matches!(&folder, DesktopWorkspace::Direct { .. });
            let result = Box::pin(self.open_workspace(
                workspaces,
                &mut navigation,
                folder,
                intent,
                prepared,
                &mut drive_state,
            ))
            .await;
            let direct_history_notice = if refresh_direct_history {
                self.refresh_history(workspaces)
                    .await
                    .err()
                    .map(|error| format!("Reading workspace history: {error}"))
            } else {
                None
            };
            self.close_ssh_scope().await;
            navigation.cancel_workspace_open(WINDOW);
            stopped_workspace = match result {
                Ok(Some((folder, stopped))) => match navigation.select_workspace(WINDOW, &folder) {
                    Ok(()) => {
                        self.show(
                            Screen::RuntimeStopped {
                                folder: folder.clone(),
                                stopped: stopped.clone(),
                            },
                            None,
                        );
                        Some((folder, stopped))
                    }
                    Err(_) => {
                        self.show(Screen::Welcome, Some("The workspace runtime is stopped. Start it from a device with this workspace open.".into()));
                        None
                    }
                },
                Err(error) => {
                    drive_state.handoff = None;
                    drive_state.next_open = None;
                    if let Some((folder, stopped)) = &stopped_workspace {
                        self.show(
                            Screen::RuntimeStopped {
                                folder: folder.clone(),
                                stopped: stopped.clone(),
                            },
                            Some(error.to_string()),
                        );
                    } else if joining {
                        self.show(Screen::Join, Some(error.to_string()));
                    } else if let Some(failure) = error
                        .get_ref()
                        .and_then(|cause| cause.downcast_ref::<OpenFailure>())
                    {
                        // Legacy: an opened folder is listed before it
                        // connects, so a refused nested folder keeps its row
                        // (and its card) until it is closed.
                        let list_notice = if matches!(
                            failure.problem,
                            cate_desktop::ConnectionProblem::Overlap { .. }
                        ) {
                            workspaces
                                .history()
                                .remember_refused(opened.clone())
                                .await
                                .and(self.refresh_history(workspaces).await)
                                .err()
                                .map(|error| format!("Reading workspace history: {error}"))
                        } else {
                            None
                        };
                        self.show(
                            Screen::OpeningFailed {
                                folder: opened.clone(),
                                problem: Box::new(failure.problem.clone()),
                            },
                            failure.notice.clone().or(list_notice),
                        );
                        failed_open = Some(opened);
                    } else if recovery_held_elsewhere(&error) {
                        self.show(
                            Screen::Welcome,
                            Some("This workspace is open in too many Cate windows.".into()),
                        );
                    } else {
                        self.show(Screen::Welcome, Some(error.to_string()));
                    }
                    stopped_workspace
                }
                Ok(None) => {
                    if drive_state.handoff.is_none() && drive_state.next_open.is_none() {
                        self.show(Screen::Welcome, direct_history_notice);
                    }
                    None
                }
            };
        }
        navigation.close_window(WINDOW);
        Ok(())
    }

    async fn open_workspace(
        &mut self,
        workspaces: &DesktopWorkspaces,
        navigation: &mut DesktopNavigation,
        folder: DesktopWorkspace,
        intent: WorkspaceOpen,
        machine: Option<&RemoteMachine>,
        state: &mut DriveState,
    ) -> io::Result<Option<StoppedWorkspace>> {
        let next_prompt = &mut state.next_prompt;
        let handoff = match &intent {
            WorkspaceOpen::Folder(proof) => proof.clone(),
            _ => None,
        };
        self.show(Screen::Opening, None);
        let mut pending = Box::pin(async {
            let deadline = tokio::time::Instant::now()
                + machine.map_or(std::time::Duration::from_secs(15), |_| MACHINE_TIMEOUT);
            match intent {
                WorkspaceOpen::Folder(_) => {
                    let open = navigation.begin_workspace_open(WINDOW)?;
                    match &folder {
                        DesktopWorkspace::Local(path) => {
                            Box::pin(open.open_local(workspaces, path)).await
                        }
                        DesktopWorkspace::Remote { folder, .. } => {
                            let prepared = machine
                                .ok_or_else(|| io::Error::other("SSH machine is unavailable"))?
                                .prepared();
                            Box::pin(open.open_selected_machine_folder(
                                workspaces, folder, prepared, deadline,
                            ))
                            .await
                        }
                        DesktopWorkspace::Direct { .. } => Err(io::Error::other(
                            "Direct workspace requires a pairing or saved entry",
                        )
                        .into()),
                    }
                }
                WorkspaceOpen::Join(invitation) => {
                    let open = navigation.begin_workspace_open(WINDOW)?;
                    Box::pin(open.join_direct(workspaces, invitation, deadline)).await
                }
                WorkspaceOpen::Saved => {
                    let open = navigation.begin_workspace_open(WINDOW)?;
                    Box::pin(open.open_saved(
                        workspaces,
                        &folder,
                        machine.map(RemoteMachine::prepared),
                        deadline,
                    ))
                    .await
                }
                WorkspaceOpen::Start(stopped) => {
                    navigation.select_workspace(WINDOW, &folder)?;
                    let start = navigation.begin_workspace_start(WINDOW, stopped)?;
                    Box::pin(start.start(
                        workspaces,
                        machine.map(RemoteMachine::prepared),
                        deadline,
                    ))
                    .await
                }
            }
        });
        let mut opening = loop {
            tokio::select! {
                biased;
                _ = self.closing.wait_for(|closing| *closing) => return Ok(None),
                incoming = self.incoming.recv() => {
                    if Self::withdraws_open(&self.updates, incoming.as_ref()) {
                        return Ok(None);
                    }
                }
                result = workspaces.host().step() => {
                    result?;
                }
                result = &mut pending => match result {
                    Ok(opening) => break opening,
                    Err(cate_desktop::DocumentTransportError::WorkspaceStopped(stopped)) => {
                        return Ok(Some((folder.clone(), stopped)));
                    }
                    Err(error) => {
                        return Err(match cate_desktop::ConnectionProblem::from_open_error(&error) {
                            Some(problem) => open_failure(problem, None),
                            None => io::Error::other(error),
                        });
                    }
                },
            }
        };
        drop(pending);
        let mut displayed = None;
        let mut update: Option<(RuntimeUpdateControl, cate_desktop::BusyUpdatePrompt)> = None;
        let mut update_notice = None;
        let history_notice = loop {
            opening.enable_presence().map_err(io::Error::other)?;
            // A connection that stopped retrying would otherwise wait here
            // forever; show the problem with Retry instead.
            if let Some(problem) = opening.connection_problem() {
                return Err(open_failure(problem, update_notice));
            }
            if let Some(prompt) = opening.busy_update_prompt() {
                if update.as_ref().is_none_or(|(_, seen)| seen != prompt) {
                    update = Some((
                        RuntimeUpdateControl::new(next_prompt, prompt.target())?,
                        prompt.clone(),
                    ));
                }
                displayed = None;
                if let Some((control, _)) = &update {
                    self.show(
                        Screen::OpeningRuntimeUpdate {
                            folder: folder.clone(),
                            control: Box::new(control.clone()),
                        },
                        update_notice.clone(),
                    );
                }
            } else if let Some(prompt) = opening.trust_prompt() {
                update = None;
                if displayed.is_none() {
                    let folder = prompt.workspace();
                    *next_prompt = next_prompt
                        .checked_add(1)
                        .ok_or_else(|| io::Error::other("workspace trust request IDs exhausted"))?;
                    self.show(
                        Screen::Trust {
                            request: *next_prompt,
                            folder: folder.clone(),
                        },
                        update_notice.clone(),
                    );
                    displayed = Some((*next_prompt, prompt));
                }
            } else {
                update = None;
                displayed = None;
                self.show(Screen::Opening, update_notice.clone());
            }

            tokio::select! {
                biased;
                _ = self.closing.wait_for(|closing| *closing) => return Ok(None),
                incoming = self.incoming.recv() => match incoming {
                    Some(Request::AnswerTrust { request, trusted }) => {
                        if displayed.as_ref().is_some_and(|(id, _)| *id == request)
                            && let Some((_, prompt)) = displayed.take()
                        {
                            opening.answer_trust(prompt, trusted)?;
                        }
                    }
                    Some(Request::AnswerRuntimeUpdate { folder: requested, request, approved })
                        if requested == folder
                            && update.as_ref().is_some_and(|(control, _)| control.request == request) =>
                    {
                        let (_, prompt) = update.take().expect("displayed runtime update");
                        match opening.answer_busy_update(workspaces.host(), &prompt, approved) {
                            Ok(()) if approved => {
                                update_notice = Some(update_progress(IdleUpdateProgress::Checking));
                            }
                            Ok(()) => return Err(io::Error::other(
                                "Update the workspace runtime to open this workspace.",
                            )),
                            Err(error) => {
                                update_notice = Some(format!("Could not confirm the engine update. {error}"));
                            }
                        }
                    }
                    request if Self::withdraws_open(&self.updates, request.as_ref()) => return Ok(None),
                    _ => {}
                },
                result = workspaces.host().step() => {
                    result?;
                },
                result = Box::pin(opening.step(workspaces.host())) => match result.map_err(io::Error::other)? {
                    Some(SelectedWorkspaceProgress::HistoryRecorded(result)) => {
                        break result.err().map(|error| format!("Saving workspace history: {error}")).or(update_notice);
                    }
                    Some(SelectedWorkspaceProgress::Updating(stage)) => {
                        update_notice = Some(update_progress(stage));
                    }
                    Some(SelectedWorkspaceProgress::UpdateFinished(result)) if !matches!(result, Ok(None)) => {
                        update_notice = update_outcome(result);
                    }
                    Some(SelectedWorkspaceProgress::Connection(
                        LocalReconnectProgress::RuntimeStopped,
                    )) => return Ok(opening.stopped_workspace()),
                    Some(SelectedWorkspaceProgress::Connection(
                        LocalReconnectProgress::ConnectionFailed,
                    )) => {
                        // A blocked or exhausted connection is reported above
                        // once no automatic repair is handling it.
                        if let Some(problem) = opening.retrying_problem() {
                            return Err(open_failure(problem, update_notice));
                        }
                    }
                    None => return Ok(None),
                    _ => {}
                }
            }
        };
        let mut connection = opening.take_connection().ok_or_else(|| {
            io::Error::other(
                history_notice
                    .clone()
                    .unwrap_or_else(|| "Workspace open was withdrawn".into()),
            )
        })?;
        let active = connection.location();
        workspaces.attach_browser_host(&connection)?;
        let machine_notice = match &connection {
            DesktopWorkspaceConnection::Machine(machine) => async {
                machine
                    .remember_opened_folder(&workspaces.ssh_machines().await?)
                    .await
            }
            .await
            .err()
            .map(|error| format!("Saving SSH machine history: {error}")),
            _ => None,
        };
        let history_notice = history_notice.or(machine_notice).or(self
            .refresh_history(workspaces)
            .await
            .err()
            .map(|error| format!("Reading workspace history: {error}")));
        let _ = navigation.select_workspace(WINDOW, &active);
        let result = self
            .watch_workspace(
                workspaces,
                navigation,
                &mut connection,
                history_notice,
                state,
                handoff,
            )
            .await;
        self.updates
            .send_if_modified(|snapshot| match &mut snapshot.screen {
                Screen::Workspace { presence, .. } => presence.take().is_some(),
                _ => false,
            });
        let closed_browser = workspaces.close_browser_host(&connection).await;
        if let Some(client) = connection.client_mut() {
            client.stop();
            client.persist().await.map_err(io::Error::other)?;
        }
        let stopped = result?;
        closed_browser?;
        Ok(stopped.map(|stopped| (active, stopped)))
    }

    async fn watch_workspace(
        &mut self,
        workspaces: &DesktopWorkspaces,
        navigation: &mut DesktopNavigation,
        connection: &mut DesktopWorkspaceConnection,
        notice: Option<String>,
        state: &mut DriveState,
        mut incoming_handoff: Option<FileHandoff>,
    ) -> io::Result<Option<WorkspaceStopped>> {
        let DriveState {
            next_prompt,
            file_clipboard,
            presence_attachment,
            browser_updates,
            handoff,
            next_open,
            terminal_palette,
        } = state;
        let folder = connection.location();
        let mut document = None;
        let mut published_document: Option<Arc<CanvasDocument>> = None;
        let mut browser_traversal = super::browser_traversal::BrowserTraversal::default();
        let mut layout_writes = LayoutWrites::default();
        let mut layout_edits = LayoutEdits::default();
        let mut relation_writes = RelationWrites::default();
        let mut terminal_caption_writes = TerminalCaptionWrites::default();
        let mut published_status = None;
        let mut published_terminals = TerminalPanes::default();
        let mut terminals = TerminalViews::default();
        let mut terminal_startup_probe = terminal_startup_probe::TerminalStartupProbe::enabled();
        let mut continuation: Option<(cate_client::SessionActionId, ContinuationKind)> = None;
        let mut published_continuation_recovery = None;
        let mut stop_prompt: Option<(u64, cate_desktop::DesktopRuntimeStop)> = None;
        let mut published_runtime_stop: Option<Arc<RuntimeStopControl>> = None;
        let mut update_prompt: Option<(
            Arc<RuntimeUpdateControl>,
            cate_desktop::DesktopBusyUpdate,
        )> = None;
        let mut published_runtime_update = None;
        let mut repository = RepositorySession::default();
        let mut worktree_terminal: Option<WorktreeTerminal> = None;
        let mut agent_spawn = AgentSpawn::default();
        let mut reveal_terminal = None;
        let mut files = FilesSession::default();
        files.set_pdf_preview_available(workspaces.supports_native_pdf());
        let mut canvas_files: Option<(CanvasFilesMount, Option<FilePath>)> = None;
        let mut pending_file_mount: Option<super::terminal_file_link::PendingMount> = None;
        // A Files mount for a panel the user just picked waits for the
        // runtime to confirm that panel's edit.
        let mut deferred_canvas_mount: Option<(Request, tokio::time::Instant)> = None;
        let mut pending_pdf = None;
        let mut published_files = FilesScreen::default();
        let mut browser = BrowserSession::default();
        let mut opened_browser_tabs = browser_tabs::BrowserOpenFocus::default();
        let mut published_browser = BrowserScreen::default();
        let mut browser_pages = browser_page::BrowserPages::default();
        let mut power = WorkspacePower::default();
        let mut published_power = Arc::new(PowerScreen::default());
        let mut workspace_settings = WorkspaceSettingsOwner::default();
        let mut published_workspace_settings = Arc::new(WorkspaceSettingsScreen::default());
        let mut saved_passwords = SavedPasswordsOwner::default();
        let mut published_saved_passwords = Arc::new(SavedPasswordsScreen::default());
        let mut share = WorkspaceShare::default();
        let mut published_share = Arc::new(ShareScreen::default());
        let mut skill_catalog = SkillCatalog::default();
        let mut historical_usage = WorkspaceUsage::default();
        let mut skill_sources = SkillSources::default();
        let mut published_skills = Arc::new(SkillsScreen::default());
        let mut published_warnings = WorkspaceWarnings::default();
        let mut presence = presence::WorkspacePresence::default();
        let mut published_presence = None;
        let mut review = ReviewSessions::default();
        let mut published_review = Arc::new(ReviewScreens::default());
        let mut published_repository = RepositoryScreen::default();
        let mut review_watch_due = false;
        let mut notice = notice;
        let mut published_notice = None;
        let mut published_recovery = None;
        let mut published_connection_problem: Option<Box<cate_desktop::ConnectionProblem>> = None;
        let mut refresh = tokio::time::interval(std::time::Duration::from_secs(1));
        refresh.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            if let Some(stopped) = connection
                .client()
                .and_then(|client| client.stopped_runtime())
            {
                return Ok(Some(stopped.clone()));
            }
            presence.reconcile(
                connection.client_mut(),
                self.presence_input.borrow_and_update().as_ref(),
                presence_attachment,
            )?;
            files.observe_pdf_attachment(presence.screen().map(|screen| screen.attachment));
            if let Some(pending) = pending_file_mount.take()
                && let Some(client) = connection.client_mut()
            {
                match pending.ready(client) {
                    None => pending_file_mount = Some(pending),
                    Some(false) => {}
                    Some(true) => {
                        if !matches!(repository.screen(), RepositoryScreen::Open(_))
                            && !matches!(browser.screen(), BrowserScreen::Open(_))
                            && (canvas_files.is_some()
                                || matches!(files.screen(), FilesScreen::Closed))
                            && let Ok(checkout) = super::terminal_file_link::canvas_file_source(
                                client,
                                &pending.panel,
                            )
                            .await
                            && let Some(generation) = self.editor_generation.checked_add(1)
                            && files.close(client)
                        {
                            self.editor_generation = generation;
                            files.open_canvas_at(
                                client,
                                pending.path.clone(),
                                pending.line,
                                checkout,
                                &mut self.editor_generation,
                            );
                            canvas_files = Some((
                                CanvasFilesMount {
                                    panel: pending.panel,
                                    generation,
                                },
                                Some(pending.path),
                            ));
                        }
                    }
                }
            }
            if !browser_pages.is_busy() {
                if files.pdf().is_none()
                    && browser_pages.has_pdf()
                    && let Err(error) = browser_pages.close_pdf(workspaces, connection).await
                {
                    notice = Some(format!("Could not close the PDF preview. {error}"));
                }
                if let Some((page, path)) = pending_pdf.take()
                    && let Some(attachment) = presence.screen().map(|screen| screen.attachment)
                    && let Some(observed) = connection
                        .client()
                        .and_then(|client| files.admit_listed_pdf(client, &page, &path))
                {
                    let generation = self
                        .editor_generation
                        .checked_add(1)
                        .ok_or_else(|| io::Error::other("PDF preview sequence exhausted"))?;
                    match Box::pin(browser_pages.open_pdf(
                        workspaces,
                        connection,
                        path.clone(),
                        observed,
                    ))
                    .await
                    {
                        Ok(()) => {
                            self.editor_generation = generation;
                            files.show_pdf(generation, attachment, path);
                            notice = None;
                        }
                        Err(error) => notice = Some(format!("Could not preview the PDF. {error}")),
                    }
                }
            }
            let stop_available = !matches!(connection, DesktopWorkspaceConnection::Direct(_))
                && connection.client().is_some_and(|client| {
                    matches!(client.state(), cate_client::ReconnectState::Live { .. })
                });
            if !stop_available {
                stop_prompt = None;
            }
            let runtime_stop = stop_available.then(|| match &stop_prompt {
                Some((request, displayed)) => RuntimeStopControl::Confirm {
                    request: *request,
                    clients: displayed.clients(),
                    busy: displayed.busy(),
                },
                None => RuntimeStopControl::Ready,
            });
            if update_prompt
                .as_ref()
                .is_some_and(|(_, shown)| !connection.busy_update_is_current(shown))
            {
                update_prompt = None;
            }
            if update_prompt.is_none()
                && let Some(prompt) = connection.request_busy_update(navigation, WINDOW)
            {
                let control = Arc::new(RuntimeUpdateControl::new(next_prompt, prompt.target())?);
                update_prompt = Some((control, prompt));
            }
            let runtime_update = update_prompt.as_ref().map(|(control, _)| control);
            relation_writes.reconcile(connection.client_mut());
            terminal_caption_writes.reconcile(connection.client_mut());
            if let Some(message) = layout_writes.reconcile(connection.client_mut()) {
                notice = Some(message.into());
            }
            if let Some(message) = layout_edits.reconcile(connection.client_mut()) {
                notice = Some(message.into());
            }
            let layout = connection
                .client()
                .and_then(|client| layout_writes.controls(client));
            let (status, projection, warnings) = connection
                .client()
                .map(|client| {
                    let session = client.session();
                    let status = match session.trust().map(|trust| trust.state()) {
                        Some(TrustState::Trusted) => TRUSTED_STATUS,
                        Some(TrustState::Untrusted) => "Restricted workspace",
                        Some(TrustState::Blocked) => "Workspace access blocked",
                        Some(TrustState::Stopped) => "Workspace runtime stopped",
                        _ => "Connecting to workspace",
                    };
                    let core = session.core();
                    let projection = core.projection();
                    let warnings = projection
                        .filter(|_| core.state() == DocumentConnectionState::Live)
                        .map(|projection| {
                            let confirmed = projection.confirmed();
                            WorkspaceWarnings {
                                quarantined: confirmed
                                    .warnings
                                    .contains(&DocumentWarning::QuarantinedState),
                                persistence: confirmed.persistence_problem,
                            }
                        })
                        .unwrap_or_default();
                    (
                        status,
                        projection.map(|projection| projection.visible()),
                        warnings,
                    )
                })
                .unwrap_or((
                    "Connecting to workspace",
                    None,
                    WorkspaceWarnings::default(),
                ));
            let changed = document.as_deref() != projection;
            if changed {
                document = projection.cloned().map(Arc::new);
            }
            repository.reconcile(connection.client());
            if let Some(client) = connection.client_mut() {
                match repository.reconcile_open_terminal(client) {
                    Ok(Some(terminal)) => {
                        reveal_terminal = Some(terminal.panel.clone());
                        worktree_terminal = Some(terminal);
                        notice = None;
                    }
                    Ok(None) => {}
                    Err(message) => notice = Some(message.into()),
                }
            }
            power.reconcile(connection.client_mut());
            workspace_settings.reconcile(connection.client_mut());
            saved_passwords.reconcile(connection.client_mut());
            historical_usage.observe_prices(workspace_settings.screen(), connection.client_mut());
            share.reconcile(connection.client_mut());
            skill_catalog.reconcile(connection.client_mut());
            historical_usage.reconcile(connection.client_mut());
            let activity = self.updates.borrow().agent_activity.clone();
            if let Some(message) =
                agent_spawn.reconcile(connection.client_mut(), &terminals, activity.as_deref())
            {
                notice = Some(message);
            }
            self.updates.send_if_modified(|snapshot| {
                if snapshot.agents.as_ref() == agent_spawn.screen()
                    || !matches!(&snapshot.screen, Screen::Workspace { folder: shown, .. } if shown == &folder)
                {
                    return false;
                }
                snapshot.agents = Arc::new(agent_spawn.screen().clone());
                true
            });
            self.updates.send_if_modified(|snapshot| {
                if snapshot.historical_usage.as_ref() == historical_usage.screen()
                    || !matches!(&snapshot.screen, Screen::Workspace { folder: shown, .. } if shown == &folder)
                {
                    return false;
                }
                snapshot.historical_usage = Arc::new(historical_usage.screen().clone());
                true
            });
            skill_sources.reconcile(connection.client_mut());
            self.reconcile_notification_feed(&folder, connection.client_mut());
            self.reconcile_thread_activity(&folder, connection.client_mut());
            if let Some(draft) = self.drafts.borrow_and_update().as_ref()
                && draft.folder == folder
            {
                files.draft(draft.editor, &draft.input);
            }
            review_watch_due &= repository.active();
            if worktree_terminal.is_some()
                && (repository.active()
                    || matches!(
                        files.screen(),
                        FilesScreen::Browse(_)
                            | FilesScreen::Editor(..)
                            | FilesScreen::Image(_)
                            | FilesScreen::Pdf(_)
                    )
                    || matches!(browser.screen(), BrowserScreen::Open(_)))
            {
                worktree_terminal = None;
            }
            let (wanted, wanted_review, wanted_page, wanted_pdf) = {
                let demand = self.demanded_canvas.borrow_and_update();
                if demand.folder.as_ref() == Some(&folder) {
                    let attachment = presence.screen().map(|screen| screen.attachment);
                    (
                        demand.terminals.clone(),
                        demand.review.clone(),
                        demand
                            .browser_inputs(&folder, attachment)
                            .filter(|_| files.pdf().is_none())
                            .cloned()
                            .collect::<Vec<_>>(),
                        demand.pdf_input(&folder, attachment, &files).cloned(),
                    )
                } else {
                    (Vec::new(), Vec::new(), Vec::new(), None)
                }
            };
            let browser_focus = presence.screen().and_then(|screen| {
                self.presence_input
                    .borrow()
                    .as_ref()
                    .filter(|input| {
                        input.attachment == screen.attachment
                            && input.view.attention == Attention::Active
                    })
                    .map(|input| browser_page::NavigationFocus {
                        attachment: input.attachment,
                        panel: input.view.focused.clone(),
                        viewed: input.view.viewed.clone(),
                    })
            });
            browser_pages
                .reconcile(
                    workspaces,
                    connection,
                    &wanted_page,
                    wanted_pdf.as_ref(),
                    browser_updates.as_ref(),
                    !repository.mutating_worktree()
                        && !repository.mutating_repository_file()
                        && !repository.pending()
                        && !review_watch_due,
                    browser_focus,
                )
                .await;
            review.reconcile(
                connection.client_mut(),
                &wanted_review,
                warnings.allows_layout_edits(),
            );
            if let Some(client) = connection.client_mut() {
                if canvas_files.as_ref().is_some_and(|(mount, path)| {
                    admitted_epoch(client).is_some()
                        && !matches_canvas_editor(client, &mount.panel, path.as_ref())
                }) {
                    // A retained draft still needs its editor even if the peer
                    // removed or retargeted its Canvas record.
                    files.close(client);
                    canvas_files = None;
                }
                files.reconcile(client);
                repository.reconcile_images(client);
                if matches!(files.screen(), FilesScreen::Closed)
                    && client.session().files().attachment().is_some()
                    && let Some(proof) = incoming_handoff.take()
                {
                    files.open_handoff(client, proof, &mut self.editor_generation);
                }
                files.show_clipboard(&folder, file_clipboard);
                files.show_root(&folder);
                if let Some(export) = files.take_export(client) {
                    let started = self
                        .exports
                        .as_mut()
                        .ok_or_else(|| io::Error::other("document export directory unavailable"))
                        .and_then(|exports| exports.start(folder.clone(), export));
                    notice = started
                        .err()
                        .map(|error| format!("Could not open the local copy. {error}"));
                }
                if let Some(result) = browser.reconcile(client) {
                    notice = Some(result);
                }
                if let Some(result) = client.take_terminal_action_result() {
                    if let Some(probe) = &mut terminal_startup_probe {
                        probe.receive(&result);
                    }
                    let kind = continuation
                        .filter(|(action, _)| *action == result.action)
                        .map(|(_, kind)| kind);
                    if kind.is_some()
                        && client.session().terminal_sessions().recovery() != Some(result.action)
                    {
                        continuation = None;
                    }
                    let launch_failed = kind.is_none() && terminals.launch_failed(client, &result);
                    match result.result {
                        Ok(cate_client::SessionActionOutcome::ResumeAgent(reply)) => {
                            notice =
                                ContinuationKind::Agent.outcome(reply.outcome, result.uncertain);
                        }
                        Ok(cate_client::SessionActionOutcome::ContinueShell(reply)) => {
                            notice =
                                ContinuationKind::Shell.outcome(reply.outcome, result.uncertain);
                        }
                        Ok(cate_client::SessionActionOutcome::Shell {
                            outcome: cate_protocol::terminal_rpc::LaunchOutcome::Rejected { reason },
                            ..
                        }) => notice = Some(format!("The terminal could not start ({reason:?}).")),
                        Err(failure) if let Some(kind) = kind => {
                            notice = Some(if result.uncertain {
                                kind.unconfirmed().into()
                            } else {
                                format!("Could not {} ({failure:?}).", kind.action_label())
                            });
                        }
                        Err(failure) => {
                            notice = Some(if launch_failed {
                                "The terminal could not start.".into()
                            } else {
                                format!("Starting the terminal failed ({failure:?}).")
                            });
                        }
                        _ => {}
                    }
                }
                while let Some(result) = client.take_terminal_result() {
                    if result.result.is_err() {
                        notice = match result.kind {
                            cate_client::TerminalIntentKind::Input => {
                                Some("Terminal input did not reach the runtime.".into())
                            }
                            cate_client::TerminalIntentKind::Resize => {
                                Some("The runtime did not confirm the terminal resize.".into())
                            }
                            // A shell that exits while its colors change has
                            // nothing to report; a live one is retried on the
                            // next theme change.
                            cate_client::TerminalIntentKind::Palette => notice,
                        };
                    }
                }
                if let Some(palette) = terminal_palette {
                    terminals.set_launch_palette(palette.borrow().clone());
                }
                terminals.reconcile(client, &wanted);
                if let Some(opening) = worktree_terminal.as_ref() {
                    if !opening.matches(client) {
                        worktree_terminal = None;
                        notice = Some("The worktree changed before the shell could start.".into());
                    } else if wanted.contains(&opening.panel)
                        && let Some(pane) = terminals.panes().get(&opening.panel)
                    {
                        if pane.can_start() {
                            notice = terminals
                                .start(client, &wanted, pane.session.id.clone())
                                .err();
                        }
                        worktree_terminal = None;
                    }
                }
                let skip: Vec<_> = worktree_terminal
                    .as_ref()
                    .map(|opening| &opening.panel)
                    .into_iter()
                    .chain(agent_spawn.opening_panel())
                    .collect();
                if let Some(error) = terminals.auto_start(client, &wanted, &skip) {
                    notice = Some(error);
                }
            } else {
                terminals = TerminalViews::default();
                continuation = None;
                browser = BrowserSession::default();
                worktree_terminal = None;
            }
            if let Some(probe) = &mut terminal_startup_probe {
                probe.observe(connection.client(), &wanted, terminals.panes());
            }
            let file_screen = files.screen();
            let browser_screen = browser.screen();
            opened_browser_tabs.reconcile(
                connection
                    .client()
                    .and_then(|client| client.session().core().projection()),
            );
            let continuation_recovery = continuation.filter(|(action, _)| {
                connection
                    .client()
                    .and_then(|client| client.session().terminal_sessions().recovery())
                    == Some(*action)
            });
            let file_attachment = connection.client().and_then(|client| {
                admitted_epoch(client)?;
                client.session().files().attachment()
            });
            let files_mount = canvas_files.as_ref().map(|(mount, _)| mount);
            let connection_problem = connection.connection_problem();
            if let Some(projection) = connection
                .client()
                .and_then(|client| client.session().core().projection())
            {
                browser_traversal.reconcile(projection);
            }
            let engine_recovery = match connection {
                DesktopWorkspaceConnection::Local(local) => local.engine_recovery_prompt(),
                DesktopWorkspaceConnection::Machine(_) | DesktopWorkspaceConnection::Direct(_) => {
                    None
                }
            };
            let canvas_changed = changed
                || (document.is_some()
                    && published_document.as_ref().is_some_and(|published| {
                        !Arc::ptr_eq(&published.browser_traversal, browser_traversal.controls())
                    }))
                || (document.is_some()
                    && published_document.as_ref().is_some_and(|document| {
                        !Arc::ptr_eq(&document.browser_opened, opened_browser_tabs.settled())
                    }))
                || published_document
                    .as_deref()
                    .and_then(|document| document.layout.as_ref())
                    != layout.as_ref()
                || (document.is_some()
                    && published_document
                        .as_ref()
                        .and_then(|document| document.reveal_terminal.as_ref())
                        != reveal_terminal.as_ref())
                || (document.is_some()
                    && published_document
                        .as_ref()
                        .and_then(|document| document.file_attachment)
                        != file_attachment)
                || published_document
                    .as_ref()
                    .and_then(|document| document.files_mount.as_ref())
                    != files_mount;
            let skills_changed = &published_skills.catalog != skill_catalog.screen()
                || &published_skills.sources != skill_sources.screen();
            if canvas_changed
                || published_status != Some(status)
                || !Arc::ptr_eq(&published_terminals, terminals.panes())
                || &published_repository != repository.screen()
                || published_files != file_screen
                || published_browser != browser_screen
                || published_power.as_ref() != power.screen()
                || published_workspace_settings.as_ref() != workspace_settings.screen()
                || published_saved_passwords.as_ref() != saved_passwords.screen()
                || published_share.as_ref() != share.screen()
                || skills_changed
                || published_continuation_recovery != continuation_recovery
                || published_runtime_stop.as_deref() != runtime_stop.as_ref()
                || published_runtime_update.as_ref() != runtime_update
                || published_warnings != warnings
                || published_presence.as_ref() != presence.screen()
                || published_review.as_ref() != review.screen()
                || published_notice != notice
                || published_recovery.as_deref() != engine_recovery
                || published_connection_problem.as_deref() != connection_problem.as_ref()
            {
                published_status = Some(status);
                if canvas_changed {
                    published_document = document.as_ref().map(|document| {
                        Arc::new(CanvasDocument {
                            document: Arc::clone(document),
                            layout,
                            reveal_terminal: reveal_terminal.clone(),
                            file_attachment,
                            files_mount: files_mount.cloned(),
                            browser_opened: Arc::clone(opened_browser_tabs.settled()),
                            browser_traversal: Arc::clone(browser_traversal.controls()),
                        })
                    });
                }
                published_notice.clone_from(&notice);
                published_recovery = engine_recovery.cloned().map(Box::new);
                published_connection_problem = connection_problem.map(Box::new);
                published_terminals = Arc::clone(terminals.panes());
                published_repository = repository.screen().clone();
                published_files = file_screen;
                published_browser = browser_screen;
                if published_power.as_ref() != power.screen() {
                    published_power = Arc::new(power.screen().clone());
                }
                if published_workspace_settings.as_ref() != workspace_settings.screen() {
                    published_workspace_settings = Arc::new(workspace_settings.screen().clone());
                }
                if published_saved_passwords.as_ref() != saved_passwords.screen() {
                    published_saved_passwords = Arc::new(saved_passwords.screen().clone());
                }
                if published_share.as_ref() != share.screen() {
                    published_share = Arc::new(share.screen().clone());
                }
                if skills_changed {
                    published_skills = Arc::new(SkillsScreen {
                        catalog: skill_catalog.screen().clone(),
                        sources: skill_sources.screen().clone(),
                    });
                }
                published_warnings = warnings;
                published_presence = presence.screen().cloned();
                published_continuation_recovery = continuation_recovery;
                if published_runtime_stop.as_deref() != runtime_stop.as_ref() {
                    published_runtime_stop = runtime_stop.map(Arc::new);
                }
                published_runtime_update = runtime_update.cloned();
                if published_review.as_ref() != review.screen() {
                    published_review = Arc::new(review.screen().clone());
                }
                self.show(
                    Screen::Workspace {
                        folder: folder.clone(),
                        status,
                        engine_recovery: published_recovery.clone(),
                        connection_problem: published_connection_problem.clone(),
                        document: published_document.clone(),
                        terminals: Arc::clone(&published_terminals),
                        review: Arc::clone(&published_review),
                        repository: published_repository.clone(),
                        files: published_files.clone(),
                        browser: published_browser.clone(),
                        power: Arc::clone(&published_power),
                        workspace_settings: Arc::clone(&published_workspace_settings),
                        saved_passwords: Arc::clone(&published_saved_passwords),
                        share: Arc::clone(&published_share),
                        skills: Arc::clone(&published_skills),
                        continuation_recovery,
                        runtime_stop: published_runtime_stop.clone(),
                        runtime_update: published_runtime_update.clone(),
                        warnings: published_warnings,
                        presence: published_presence.clone(),
                    },
                    notice.clone(),
                );
            }
            let deferred = deferred_canvas_mount
                .take()
                .and_then(|(request, deadline)| {
                    let Request::MountCanvasFiles { panel, path, .. } = &request else {
                        return None;
                    };
                    let confirmed = connection
                        .client()
                        .is_some_and(|client| matches_canvas_editor(client, panel, path.as_ref()));
                    if confirmed || tokio::time::Instant::now() >= deadline {
                        Some(request)
                    } else {
                        deferred_canvas_mount = Some((request, deadline));
                        None
                    }
                });
            let incoming = if let Some(request) = deferred {
                Some(request)
            } else if (repository.mutating_worktree() || repository.mutating_repository_file())
                && let Some(client) = connection.client_mut()
            {
                tokio::select! {
                    biased;
                    _ = self.closing.wait_for(|closing| *closing) => return Ok(None),
                    _ = repository.step(client) => continue,
                }
            } else if (repository.pending() || review_watch_due)
                && let Some(client) = connection.client_mut()
            {
                let watch = !repository.pending();
                tokio::select! {
                    biased;
                    _ = self.closing.wait_for(|closing| *closing) => return Ok(None),
                    incoming = self.incoming.recv() => {
                        if !watch {
                            repository.retry_interrupted_step();
                        }
                        incoming
                    },
                    _ = async {
                        if watch {
                            repository.watch(client).await;
                        } else {
                            repository.step(client).await;
                        }
                    } => {
                        review_watch_due &= !watch;
                        continue;
                    },
                }
            } else {
                let editor_retry = files.retry_deadline();
                let power_retry = power
                    .retry_deadline()
                    .into_iter()
                    .chain(workspace_settings.retry_deadline())
                    .min();
                let address_suggestion_deadline = browser.address_suggestion_deadline();
                let terminal_find_retry = terminals.find_retry_deadline();
                let agent_providers_retry = agent_spawn.retry_deadline();
                tokio::select! {
                    biased;
                    _ = self.closing.wait_for(|closing| *closing) => return Ok(None),
                    incoming = self.incoming.recv() => incoming,
                    () = async {
                        if let Some((_, prompt)) = &mut update_prompt {
                            prompt.withdrawn().await;
                        } else {
                            std::future::pending::<()>().await;
                        }
                    } => continue,
                    _ = self.demanded_canvas.changed() => continue,
                    event = browser_pages.wait() => {
                        let (current, current_pdf) = {
                            let demand = self.demanded_canvas.borrow();
                            let attachment = presence.screen().map(|screen| screen.attachment);
                            (demand.browser_inputs(&folder, attachment).filter(|_| files.pdf().is_none())
                                .cloned().collect::<Vec<_>>(), demand.pdf_input(&folder, attachment, &files).cloned())
                        };
                        browser_pages.service(event, connection, browser_updates.as_ref(), &current, current_pdf.as_ref()).await;
                        continue;
                    }
                    Ok(()) = self.presence_input.changed() => continue,
                    _ = self.drafts.changed() => continue,
                    (workspace, result) = Self::wait_for_export(&mut self.exports) => {
                        if workspace == folder
                            && let Err(error) = result
                        {
                            notice = Some(format!("Could not open the local copy. {error}"));
                        }
                        continue;
                    }
                    () = files.wait_for_preview_job() => continue,
                    () = repository.wait_for_image_job() => continue,
                    _ = tokio::time::sleep_until(address_suggestion_deadline.unwrap_or_else(tokio::time::Instant::now)),
                        if address_suggestion_deadline.is_some() => continue,
                    _ = tokio::time::sleep_until(editor_retry.unwrap_or_else(tokio::time::Instant::now)),
                        if editor_retry.is_some() => continue,
                    _ = tokio::time::sleep_until(power_retry.unwrap_or_else(tokio::time::Instant::now)),
                        if power_retry.is_some() => continue,
                    _ = tokio::time::sleep_until(terminal_find_retry.unwrap_or_else(tokio::time::Instant::now)),
                        if terminal_find_retry.is_some() => continue,
                    _ = tokio::time::sleep_until(agent_providers_retry.unwrap_or_else(tokio::time::Instant::now)),
                        if agent_providers_retry.is_some() => continue,
                    _ = refresh.tick(), if !wanted.is_empty() || !wanted_review.is_empty() || repository.active() || browser.download_save_active() || share.screen().open => {
                        share.refresh();
                        if !wanted.is_empty()
                            && let Some(client) = connection.client_mut()
                        {
                            TerminalViews::refresh(client);
                        } else if !wanted_review.is_empty()
                            && let Some(client) = connection.client_mut()
                        {
                            let _ = client.refresh_terminal_sessions();
                        }
                        if !wanted_review.is_empty()
                            && let Some(client) = connection.client_mut()
                        {
                            review.observe(client);
                        }
                        review_watch_due = repository.active();
                        continue;
                    }
                    result = workspaces.host().step() => {
                        result?;
                        continue;
                    }
                    result = Box::pin(connection.step(workspaces.host())) => {
                        match result.map_err(io::Error::other)? {
                            SelectedWorkspaceProgress::Updating(stage) => {
                                notice = Some(update_progress(stage));
                            }
                            SelectedWorkspaceProgress::UpdateFinished(result) if !matches!(result, Ok(None)) => {
                                notice = update_outcome(result);
                            }
                            _ => {}
                        }
                        continue;
                    }
                }
            };
            let demand = self.demanded_canvas.borrow();
            let wanted = if demand.folder.as_ref() == Some(&folder) {
                demand.terminals.as_slice()
            } else {
                &[]
            };
            if let Some(draft) = self.drafts.borrow_and_update().as_ref()
                && draft.folder == folder
            {
                files.draft(draft.editor, &draft.input);
            }
            let (incoming, mounted_action) = match incoming {
                Some(Request::CanvasFiles {
                    folder,
                    mount,
                    intent,
                }) => {
                    if !canvas_files
                        .as_ref()
                        .is_some_and(|(current, _)| *current == mount)
                    {
                        continue;
                    }
                    (Some(Request::Files { folder, intent }), true)
                }
                incoming => (incoming, false),
            };
            match incoming {
                None => return Ok(None),
                Some(request) if Self::withdraws_open(&self.updates, Some(&request)) => {
                    if let Some(client) = connection.client_mut() {
                        if !files.leave_workspace(client).await {
                            if let Request::CancelSshPrompt(prompt) = request {
                                prompt.cancel();
                            }
                            continue;
                        }
                        browser.close(client);
                    }
                    return Ok(None);
                }
                Some(Request::AskRuntimeStop(requested))
                    if requested == folder && stop_available && stop_prompt.is_none() =>
                {
                    match Box::pin(connection.request_runtime_stop(navigation, WINDOW)).await {
                        Ok(displayed) => {
                            *next_prompt = next_prompt.checked_add(1).ok_or_else(|| {
                                io::Error::other("workspace request IDs exhausted")
                            })?;
                            stop_prompt = Some((*next_prompt, displayed));
                            notice = None;
                        }
                        Err(error) => {
                            notice = Some(format!("Could not check runtime stop. {error}"))
                        }
                    }
                }
                Some(Request::AnswerRuntimeStop {
                    folder: requested,
                    request,
                    approved,
                }) if requested == folder
                    && stop_prompt
                        .as_ref()
                        .is_some_and(|(shown, _)| *shown == request) =>
                {
                    if approved && !files.can_leave_editor() {
                        notice = Some(
                            "Finish the open editor action before stopping the runtime.".into(),
                        );
                        continue;
                    }
                    let Some((_, displayed)) = stop_prompt.take() else {
                        continue;
                    };
                    notice =
                        match Box::pin(connection.answer_runtime_stop(displayed, approved)).await {
                            Ok(
                                None | Some(cate_protocol::runtime_rpc::UpdateOutcome::Committed),
                            ) => None,
                            Ok(Some(_)) => {
                                Some("The runtime changed. Check its stop status again.".into())
                            }
                            Err(error) => Some(format!("Could not confirm runtime stop. {error}")),
                        };
                }
                Some(Request::AnswerRuntimeUpdate {
                    folder: requested,
                    request,
                    approved,
                }) if requested == folder
                    && update_prompt
                        .as_ref()
                        .is_some_and(|(control, _)| control.request == request) =>
                {
                    if approved && !files.can_leave_editor() {
                        notice = Some(
                            "Finish the open editor action before updating the runtime.".into(),
                        );
                        continue;
                    }
                    let (_, displayed) = update_prompt.take().expect("displayed runtime update");
                    notice =
                        match connection.answer_busy_update(workspaces.host(), displayed, approved)
                        {
                            Ok(()) => {
                                approved.then(|| update_progress(IdleUpdateProgress::Checking))
                            }
                            Err(error) => {
                                Some(format!("Could not confirm the engine update. {error}"))
                            }
                        };
                }
                Some(Request::Power {
                    folder: requested,
                    intent,
                }) if requested == folder => {
                    power.act(connection.client_mut(), intent);
                }
                Some(Request::WorkspaceSettings {
                    folder: requested,
                    intent,
                }) if requested == folder => {
                    workspace_settings.act(connection.client_mut(), intent);
                }
                Some(Request::SavedPasswords {
                    folder: requested,
                    intent,
                }) if requested == folder => {
                    saved_passwords.act(connection.client_mut(), intent);
                }
                Some(Request::Share {
                    folder: requested,
                    intent,
                }) if requested == folder => {
                    share.act(connection.client_mut(), intent);
                }
                Some(Request::SkillCatalog {
                    folder: requested,
                    intent,
                }) if requested == folder => {
                    skill_catalog.act(intent);
                }
                Some(Request::HistoricalUsage {
                    folder: requested,
                    intent,
                }) if requested == folder => {
                    if let Some(intent) = historical_usage.act(connection.client_mut(), intent) {
                        workspace_settings.act(connection.client_mut(), intent);
                    }
                }
                Some(Request::PaletteFiles {
                    folder: requested,
                    query,
                }) if requested == folder => {
                    let paths = match connection.client_mut() {
                        Some(client) => super::palette::search_files(client, &query).await,
                        None => Vec::new(),
                    };
                    self.updates.send_modify(|snapshot| {
                        snapshot.palette_files =
                            Some(Arc::new(super::palette::FileHits { query, paths }));
                    });
                }
                Some(Request::RefreshAgents { folder: requested }) if requested == folder => {
                    if let Some(client) = connection.client_mut() {
                        agent_spawn.refresh(client);
                    }
                }
                Some(Request::InterruptAgent {
                    folder: requested,
                    target,
                }) if requested == folder => {
                    if let Some(client) = connection.client_mut() {
                        notice = agent_spawn.interrupt(client, target).err();
                    }
                }
                Some(Request::AgentHookMode {
                    folder: requested,
                    provider,
                    mode,
                }) if requested == folder => {
                    if let Some(client) = connection.client_mut() {
                        notice = agent_spawn.set_hook_mode(client, provider, mode).err();
                    }
                }
                Some(Request::SpawnAgent {
                    folder: requested,
                    epoch,
                    provider,
                    setup,
                    operation,
                }) if requested == folder => {
                    if let Some(client) = connection.client_mut() {
                        notice = agent_spawn
                            .pick(client, epoch, provider, setup, *operation)
                            .err();
                    }
                }
                Some(Request::WatchAgentSetup {
                    folder: requested,
                    watched,
                }) if requested == folder => {
                    agent_spawn.watch_setup(connection.client_mut(), watched);
                }
                Some(Request::CancelAgentSetup { folder: requested }) if requested == folder => {
                    if let Some(client) = connection.client_mut() {
                        notice = agent_spawn.cancel_setup(client, &terminals).err();
                    }
                }
                Some(Request::SkillSources {
                    folder: requested,
                    intent,
                }) if requested == folder => {
                    skill_sources.act(connection.client_mut(), intent);
                }
                Some(Request::Review {
                    folder: requested,
                    panel,
                    action,
                }) if requested == folder && demand.review.contains(&panel) => {
                    if let Some(client) = connection.client_mut() {
                        review.act(client, &panel, action);
                    }
                }
                Some(Request::Relation {
                    folder: requested,
                    change,
                    reply,
                }) if requested == folder => {
                    relation_writes.submit(connection.client_mut(), *change, reply);
                }
                Some(Request::RenameTerminalCaption {
                    folder: requested,
                    change,
                    reply,
                }) if requested == folder => {
                    terminal_caption_writes.submit(connection.client_mut(), *change, reply);
                }
                Some(Request::ToggleCanvasSnapping) => {
                    notice = self.toggle_canvas_snapping(workspaces).await;
                }
                Some(Request::ToggleCanvasPlacementPicker) => {
                    notice = self.toggle_canvas_placement_picker(workspaces).await;
                }
                Some(Request::ToggleWarnBeforeQuit) => {
                    notice = self.toggle_warn_before_quit(workspaces).await;
                }
                Some(Request::SaveAppearance(appearance)) => {
                    notice = self.save_appearance(workspaces, appearance).await;
                }
                Some(Request::SaveShortcuts(shortcuts)) => {
                    notice = self.save_shortcuts(workspaces, shortcuts).await;
                }
                Some(Request::SaveTerminalPreferences(terminal)) => {
                    notice = self.save_terminal_preferences(workspaces, terminal).await;
                }
                Some(Request::SaveEditorPreferences(editor)) => {
                    notice = self.save_editor_preferences(workspaces, editor).await;
                }
                Some(Request::SaveSidebarPreferences(sidebar)) => {
                    notice = self.save_sidebar_preferences(workspaces, sidebar).await;
                }
                Some(Request::SaveUiState(state)) => {
                    notice = self.save_ui_state(workspaces, state).await;
                }
                Some(Request::SaveReviewPreferences(review)) => {
                    notice = self.save_review_preferences(workspaces, review).await;
                }
                Some(Request::ChangeNotificationPreference(change)) => {
                    notice = match workspaces.change_notification_preference(change).await {
                        Ok(settings) => {
                            self.updates.send_modify(|snapshot| {
                                snapshot.notification_settings = Some(settings)
                            });
                            None
                        }
                        Err(error) => {
                            Some(format!("Could not save notification settings. {error}"))
                        }
                    };
                }
                Some(Request::LayoutHistory {
                    folder: requested,
                    epoch,
                    direction,
                }) if requested == folder => {
                    notice = layout_writes
                        .submit(connection.client_mut(), epoch, direction)
                        .err()
                        .map(str::to_owned);
                }
                Some(Request::EditCanvasGeometry {
                    folder: requested,
                    change,
                }) if requested == folder => {
                    notice = layout_edits.track(
                        change_canvas_geometry(connection.client_mut(), *change),
                        "The node could not be moved or resized.",
                    );
                }
                Some(Request::ResizeSharedBorder {
                    folder: requested,
                    change,
                }) if requested == folder => {
                    notice = layout_edits.track(
                        change_shared_border(connection.client_mut(), *change),
                        "The shared border could not be resized.",
                    );
                }
                Some(Request::RemoveTerminal {
                    folder: requested,
                    epoch,
                    panel,
                    discard,
                }) if requested == folder => {
                    notice = layout_edits.track(
                        super::layout_session::remove_terminal(
                            connection.client_mut(),
                            &epoch,
                            &panel,
                            discard,
                        ),
                        "The terminal could not be closed.",
                    );
                }
                Some(Request::CloseCanvas {
                    folder: requested,
                    epoch,
                    panel,
                    moves,
                }) if requested == folder => {
                    notice = layout_edits.track(
                        super::layout_session::close_canvas(
                            connection.client_mut(),
                            &epoch,
                            &panel,
                            moves,
                        ),
                        "The canvas could not be closed.",
                    );
                }
                Some(Request::DockLayout {
                    folder: requested,
                    epoch,
                    operation,
                }) if requested == folder => {
                    notice = layout_edits.track(
                        edit_dock(connection.client_mut(), &epoch, *operation),
                        "The panel layout could not be changed.",
                    );
                }
                Some(Request::CreateRelatedPanel {
                    folder: requested,
                    epoch,
                    create,
                    relation,
                }) if requested == folder => {
                    notice = layout_edits.track(
                        create_related_panel(connection.client_mut(), &epoch, *create, *relation),
                        "The panel could not be created.",
                    );
                }
                Some(Request::ArrangeCanvas {
                    folder: requested,
                    request,
                }) if requested == folder => {
                    notice = layout_edits.track(
                        arrange_canvas(connection.client_mut(), *request),
                        "The canvas could not be arranged.",
                    );
                }
                Some(Request::ReviewLayout {
                    folder: requested,
                    operation,
                }) if requested == folder => {
                    if review.screen().layout_editable
                        && let Some(client) = connection.client_mut()
                    {
                        let operation = *operation;
                        let valid = match &operation {
                            cate_model::Operation::CreatePanel { panel, .. } => {
                                panel.kind == PanelKind::Review
                            }
                            cate_model::Operation::RemovePanel { id } => client
                                .session()
                                .core()
                                .projection()
                                .and_then(|projection| {
                                    projection.confirmed().document.panels.get(id)
                                })
                                .is_some_and(|panel| panel.kind == PanelKind::Review),
                            _ => false,
                        };
                        if valid {
                            notice = layout_edits.track(
                                client
                                    .submit(cate_model::Batch {
                                        operations: vec![operation],
                                        discard: Default::default(),
                                    })
                                    .map_err(|_| "The Review panel change could not be queued."),
                                "The Review panel could not change.",
                            );
                        }
                    }
                }
                Some(Request::ResolveTerminalLink {
                    folder: requested,
                    request,
                    reply,
                }) if requested == folder => {
                    let resolved = match connection.client_mut() {
                        Some(client) => {
                            let answer = client
                                .resolve_terminal_link(&request)
                                .await
                                .ok()
                                .filter(|answer| answer.matches(&request));
                            match answer.and_then(|answer| Some((answer.file?, answer.checkout))) {
                                Some((file, None)) => Some((file, None)),
                                Some((file, Some(checkout))) => {
                                    let inventory = client.repository_worktrees().await.ok();
                                    inventory
                                        .zip(client.session().core().projection())
                                        .and_then(|(inventory, projection)| {
                                            super::terminal_file_link::document_worktree(
                                                &projection.confirmed().document,
                                                &inventory,
                                                &checkout.registration,
                                            )
                                        })
                                        .map(|worktree| (file, Some(worktree)))
                                }
                                None => None,
                            }
                        }
                        None => None,
                    };
                    let _ = reply.send(resolved);
                }
                Some(Request::OpenCanvasFile {
                    folder: requested,
                    epoch,
                    operation,
                    line,
                }) if requested == folder => {
                    if let Some(client) = connection.client_mut().filter(|client| {
                        super::layout_session::editable_epoch(client) == Some(&epoch)
                    }) && let Some(pending) =
                        super::terminal_file_link::PendingMount::new(&operation, line)
                    {
                        match client.submit(cate_model::Batch {
                            operations: vec![*operation],
                            discard: Default::default(),
                        }) {
                            Ok(_) => pending_file_mount = Some(pending),
                            Err(error) => {
                                notice = Some(format!("Files panel could not be created. {error}"));
                            }
                        }
                    }
                }
                Some(Request::RevealCanvasFile {
                    folder: requested,
                    panel,
                    path,
                    line,
                }) if requested == folder => {
                    pending_file_mount = Some(super::terminal_file_link::PendingMount::existing(
                        panel, path, line,
                    ));
                }
                Some(Request::CreateCanvasEditor {
                    folder: requested,
                    epoch,
                    operation,
                }) if requested == folder => {
                    if let Some(client) = connection.client_mut().filter(|client| {
                        super::layout_session::editable_epoch(client) == Some(&epoch)
                    }) && matches!(&*operation, cate_model::Operation::CreatePanel { panel, .. }
                            if panel.kind == PanelKind::Editor)
                    {
                        notice = client
                            .submit(cate_model::Batch {
                                operations: vec![*operation],
                                discard: Default::default(),
                            })
                            .err()
                            .map(|error| format!("Files panel could not be created. {error}"));
                    }
                }
                Some(Request::BrowserPanel {
                    folder: requested,
                    epoch,
                    operation,
                    source,
                    focus,
                }) if requested == folder => {
                    let target = match (focus, operation.as_ref()) {
                        (
                            Some(intent),
                            cate_model::Operation::EditBrowser {
                                id,
                                operation: cate_model::BrowserTabOperation::Open { .. },
                            },
                        ) => Some((id.clone(), intent)),
                        _ => None,
                    };
                    let client = connection.client_mut();
                    let visit = match (
                        source.as_ref(),
                        operation.as_ref(),
                        client.as_deref(),
                        presence.screen(),
                    ) {
                        (
                            None | Some(BrowserPageSource::Traversal(_)),
                            cate_model::Operation::EditBrowser {
                                id,
                                operation:
                                    cate_model::BrowserTabOperation::Navigate {
                                        tab,
                                        expected_navigation,
                                        url,
                                    },
                            },
                            Some(client),
                            Some(screen),
                        ) => client.repository_connection().map(|owner| {
                            (
                                owner,
                                screen.attachment,
                                id.clone(),
                                *tab,
                                *expected_navigation,
                                url.clone(),
                            )
                        }),
                        _ => None,
                    };
                    // The Library handles its own rejected opens to keep its view visible.
                    let library_open = matches!(&source, Some(BrowserPageSource::Library(_)));
                    let result = match source {
                        Some(BrowserPageSource::Library(page)) => browser
                            .open_page(client, epoch.clone(), page, *operation)
                            .map(Some),
                        Some(BrowserPageSource::Markdown { editor, link }) => {
                            open_markdown_in_browser(
                                &mut files,
                                client,
                                &epoch,
                                editor,
                                &link,
                                *operation,
                                canvas_files.is_some(),
                            )
                        }
                        Some(BrowserPageSource::Traversal(direction)) => match operation.as_ref() {
                            cate_model::Operation::EditBrowser {
                                id,
                                operation:
                                    cate_model::BrowserTabOperation::Navigate {
                                        tab,
                                        expected_navigation,
                                        url,
                                    },
                            } if browser_traversal.allows(
                                id,
                                *tab,
                                *expected_navigation,
                                url,
                                direction,
                            ) =>
                            {
                                let result = super::layout_session::edit_browser_panel(
                                    client,
                                    &epoch,
                                    (*operation).clone(),
                                );
                                if let Ok(edit) = result {
                                    browser_traversal.submitted(id, *tab, direction, edit);
                                }
                                result.map(Some)
                            }
                            _ => Err("The Browser navigation changed.".into()),
                        },
                        None => {
                            super::layout_session::edit_browser_panel(client, &epoch, *operation)
                                .map(Some)
                        }
                    };
                    if let (Some((panel, intent)), Ok(Some(edit))) = (target, &result) {
                        opened_browser_tabs.track(panel, epoch, *edit, intent);
                    }
                    if let (
                        Some((owner, attachment, panel, tab, previous_navigation, url)),
                        Ok(Some(edit)),
                    ) = (visit, &result)
                    {
                        browser_pages.track_history(browser_history::HistoryNavigation {
                            owner,
                            attachment,
                            panel,
                            tab,
                            previous_navigation,
                            url,
                            edit: *edit,
                        });
                    }
                    notice = match result {
                        Ok(Some(edit)) if !library_open => {
                            layout_edits.track(Ok(edit), "The Browser panel could not change.")
                        }
                        Ok(_) => None,
                        Err(error) => Some(error),
                    };
                }
                Some(Request::BrowserPageScroll {
                    folder: requested,
                    demand,
                    x,
                    y,
                    delta_x,
                    delta_y,
                }) if requested == folder => {
                    let latest = self.demanded_canvas.borrow();
                    let current = latest.active_browser_input(
                        &folder,
                        presence.screen().map(|screen| screen.attachment),
                        &files,
                        &demand,
                    );
                    browser_pages.scroll(connection, current, demand, x, y, delta_x, delta_y);
                }
                Some(Request::BrowserPageClick {
                    folder: requested,
                    demand,
                    x,
                    y,
                }) if requested == folder => {
                    let latest = self.demanded_canvas.borrow();
                    let current = latest.active_browser_input(
                        &folder,
                        presence.screen().map(|screen| screen.attachment),
                        &files,
                        &demand,
                    );
                    browser_pages.click(connection, current, demand, x, y);
                }
                Some(Request::BrowserPageKey {
                    folder: requested,
                    demand,
                    key,
                    focus,
                }) if requested == folder => {
                    let latest = self.demanded_canvas.borrow();
                    let current = latest.active_browser_input(
                        &folder,
                        presence.screen().map(|screen| screen.attachment),
                        &files,
                        &demand,
                    );
                    browser_pages.key(connection, current, demand, key, focus);
                }
                Some(Request::BrowserPageReload {
                    folder: requested,
                    demand,
                    traversal,
                    force,
                }) if requested == folder => {
                    let latest = self.demanded_canvas.borrow();
                    let current = latest.active_browser_input(
                        &folder,
                        presence.screen().map(|screen| screen.attachment),
                        &files,
                        &demand,
                    );
                    if files.pdf().is_none() {
                        browser_pages.reload(connection, current, demand, traversal, force);
                    }
                }
                Some(Request::PdfInteraction {
                    folder: requested,
                    demand,
                    action,
                }) if requested == folder => {
                    let latest = self.demanded_canvas.borrow();
                    let current = latest.active_browser_input(
                        &folder,
                        presence.screen().map(|screen| screen.attachment),
                        &files,
                        &demand,
                    );
                    browser_pages.pdf_action(current, demand, action);
                }
                // Another folder opened while this one shows: this one
                // leaves, then the folder opens in the window.
                Some(Request::Open(path)) => {
                    if DesktopWorkspace::Local(path.clone()) == folder {
                        continue;
                    }
                    if let Some(client) = connection.client_mut() {
                        if !files.leave_workspace(client).await {
                            continue;
                        }
                        browser.close(client);
                    }
                    *next_open = Some(path);
                    return Ok(None);
                }
                Some(Request::RetryConnection(requested)) if requested == folder => {
                    if let Some(client) = connection.client_mut()
                        && client.connection_problem().is_some()
                    {
                        client.retry().map_err(io::Error::other)?;
                    }
                }
                // The sidebar edits the list while a workspace is shown: another
                // workspace closes or is forgotten, or the rows move.
                Some(Request::SavedWorkspace(
                    workspace,
                    action @ (SavedWorkspaceAction::Close | SavedWorkspaceAction::Forget),
                )) if workspace != folder => {
                    let result = match action {
                        SavedWorkspaceAction::Forget => workspaces.forget_closed(&workspace).await,
                        _ => workspaces.history().close(&workspace).await,
                    };
                    if let Err(error) =
                        result.and(self.refresh_history(workspaces).await.map(|()| true))
                    {
                        notice = Some(error.to_string());
                    }
                }
                Some(Request::RenameWorkspace(workspace, name)) => {
                    if let Err(error) = workspaces
                        .history()
                        .rename(&workspace, &name)
                        .await
                        .and(self.refresh_history(workspaces).await)
                    {
                        notice = Some(error.to_string());
                    }
                }
                Some(Request::ReorderWorkspaces(order)) => {
                    if let Err(error) = Self::reorder_history(workspaces, &order)
                        .await
                        .and(self.refresh_history(workspaces).await)
                    {
                        notice = Some(error.to_string());
                    } else if !self.updates.borrow().history.listed.contains(&folder) {
                        // Another owner closed the shown workspace: one
                        // missing from the committed sidebar returns the
                        // window to Welcome (legacy windowContent).
                        if let Some(client) = connection.client_mut() {
                            if !files.leave_workspace(client).await {
                                continue;
                            }
                            browser.close(client);
                        }
                        return Ok(None);
                    }
                }
                Some(Request::ReconnectWorkspace(requested)) if requested == folder => {
                    if let Some(client) = connection.client_mut() {
                        client.retry().map_err(io::Error::other)?;
                    }
                }
                Some(Request::RecoverEngine {
                    folder: requested,
                    prompt,
                }) if requested == folder => {
                    if let DesktopWorkspaceConnection::Local(workspace) = connection {
                        published_recovery = None;
                        self.updates.send_modify(|snapshot| {
                            if let Screen::Workspace {
                                engine_recovery, ..
                            } = &mut snapshot.screen
                            {
                                *engine_recovery = None;
                            }
                            snapshot.notice = Some("Restoring previous engine…".into());
                        });
                        match Box::pin(workspace.recover_engine(workspaces.host(), &prompt)).await {
                            Ok(()) => notice = Some("Previous engine restored.".into()),
                            Err(error) => {
                                notice = Some(format!(
                                    "Engine recovery could not reopen the workspace. {error}"
                                ))
                            }
                        }
                    }
                }
                Some(Request::TerminalSearch {
                    folder: requested,
                    action,
                }) if requested == folder => {
                    if let Some(client) = connection.client_mut() {
                        terminals.search(client, wanted, action);
                    }
                }
                Some(Request::TerminalConversation {
                    folder: requested,
                    target,
                    action,
                }) if requested == folder => {
                    if let Some(client) = connection.client_mut() {
                        terminals.conversation(client, wanted, target, action);
                    }
                }
                Some(Request::ThreadActivity {
                    folder: requested,
                    targets,
                }) if requested == folder => {
                    if let Some(client) = connection.client_mut() {
                        client.agent_thread_watches().select(&targets);
                    }
                }
                Some(Request::TerminalPromptQueue {
                    folder: requested,
                    target,
                    action,
                }) if requested == folder => {
                    if let Some(client) = connection.client_mut() {
                        terminals.prompts(client, wanted, target, action);
                    }
                }
                Some(Request::TerminalUsage {
                    folder: requested,
                    target,
                    action,
                }) if requested == folder => {
                    if let Some(client) = connection.client_mut() {
                        terminals.usage(client, wanted, target, action);
                    }
                }
                Some(Request::StartTerminal(session)) => {
                    let traced_session = terminal_startup_probe.as_ref().map(|_| session.clone());
                    let queued = if let Some(client) = connection.client_mut() {
                        notice = terminals.start(client, wanted, session).err();
                        notice.is_none()
                    } else {
                        false
                    };
                    if let (Some(probe), Some(session)) =
                        (&mut terminal_startup_probe, traced_session)
                    {
                        probe.start(&session, wanted.contains(&session.panel), queued);
                    }
                }
                Some(Request::ResumeAgent {
                    folder: requested,
                    request,
                }) if requested == folder && continuation.is_none() => {
                    if let Some(client) = connection.client_mut() {
                        match terminals.resume_agent(client, wanted, *request) {
                            Ok(action) => {
                                continuation = Some((action, ContinuationKind::Agent));
                                notice = Some("Resuming agent…".into());
                            }
                            Err(error) => notice = Some(error),
                        }
                    }
                }
                Some(Request::ContinueShell {
                    folder: requested,
                    observed,
                }) if requested == folder && continuation.is_none() => {
                    if let Some(client) = connection.client_mut() {
                        match terminals.continue_shell(client, wanted, *observed) {
                            Ok(action) => {
                                continuation = Some((action, ContinuationKind::Shell));
                                notice = Some("Continuing in shell…".into());
                            }
                            Err(error) => notice = Some(error),
                        }
                    }
                }
                Some(Request::ReviewTerminalContinuation {
                    folder: requested,
                    action,
                    dismiss,
                }) if requested == folder
                    && let Some((current, kind)) = continuation_recovery
                    && current == action =>
                {
                    if let Some(client) = connection.client_mut() {
                        if dismiss {
                            if client.forget_terminal_recovery(action) {
                                continuation = None;
                                notice = None;
                            }
                        } else {
                            notice = Some(match client.recover_terminal_action(action) {
                                Ok(()) => format!("Trying to {} again…", kind.action_label()),
                                Err(error) => {
                                    format!("Could not {} again. {error}", kind.action_label())
                                }
                            });
                        }
                    }
                }
                Some(Request::DropOnTerminal {
                    folder: requested,
                    panel,
                    cursor,
                    paths,
                }) if requested == folder => {
                    if let Some(client) = connection.client_mut() {
                        let root = match &folder {
                            DesktopWorkspace::Remote { folder, .. } => Some(folder.clone()),
                            _ => None,
                        };
                        match Box::pin(super::terminal_paths::import_for_paste(
                            client,
                            root.as_deref(),
                            paths,
                        ))
                        .await
                        .map(|text| {
                            TerminalInput::paste_text(text).ok_or_else(|| {
                                "The dropped paths are too long to paste.".to_owned()
                            })
                        }) {
                            Ok(Ok(input)) => {
                                terminals.input(client, wanted, &panel, &cursor, &input)
                            }
                            Ok(Err(error)) | Err(error) => notice = Some(error),
                        }
                    }
                }
                Some(Request::TerminalInput {
                    panel,
                    cursor,
                    input,
                }) => {
                    if let Some(client) = connection.client_mut() {
                        terminals.input(client, wanted, &panel, &cursor, &input);
                    }
                }
                Some(Request::TerminalCursorMove {
                    panel,
                    cursor,
                    bytes,
                }) => {
                    if let Some(client) = connection.client_mut() {
                        terminals.move_cursor(client, wanted, &panel, &cursor, bytes);
                    }
                }
                Some(Request::CopyTerminal {
                    folder: requested,
                    scope,
                    reply,
                }) if requested == folder => {
                    if let Some(client) = connection.client_mut() {
                        terminals.copy(client, wanted, scope, reply);
                    }
                }
                Some(Request::ScrollTerminal {
                    folder: requested,
                    session,
                    cursor,
                    action,
                }) if requested == folder => {
                    if let Some(client) = connection.client_mut() {
                        terminals.scroll(client, wanted, &session, &cursor, action);
                    }
                }
                Some(Request::FitTerminal {
                    panel,
                    cursor,
                    size,
                }) => {
                    if let Some(client) = connection.client_mut() {
                        notice = terminals
                            .resize(client, wanted, &panel, &cursor, size)
                            .err();
                    }
                }
                Some(Request::Repository {
                    folder: requested,
                    intent,
                }) if folder == requested => match intent {
                    RepositoryIntent::Open => {
                        if let Some(client) = connection.client_mut()
                            && files.close(client)
                        {
                            canvas_files = None;
                            browser.close(client);
                            repository.open();
                        }
                    }
                    RepositoryIntent::Close => repository.close(),
                    RepositoryIntent::Action(RepositoryAction::OpenWorkingFile(action)) => {
                        let Some(client) = connection.client_mut() else {
                            continue;
                        };
                        if !repository.admits_working_file(client, &action) {
                            continue;
                        }
                        let checkout = action
                            .worktree_cursor
                            .as_ref()
                            .map(|cursor| cursor.checkout.clone());
                        if let Some(checkout) = &checkout {
                            let request = ExternalFileRequest {
                                checkout: checkout.clone(),
                                path: action.path.clone(),
                            };
                            match Box::pin(client.resolve_external_file(&request)).await {
                                Ok(_) if !repository.admits_working_file(client, &action) => {
                                    continue;
                                }
                                Ok(Some(target)) => {
                                    match handoff_workspace(&folder, target.workspace) {
                                        Ok(destination) => {
                                            if !files.leave_workspace(client).await {
                                                continue;
                                            }
                                            browser.close(client);
                                            *handoff = Some((destination, target.proof));
                                            return Ok(None);
                                        }
                                        Err(error) => notice = Some(error.into()),
                                    }
                                    continue;
                                }
                                Ok(None) => {}
                                Err(error) => {
                                    notice = Some(format!(
                                        "Could not resolve the worktree file. {error}"
                                    ));
                                    continue;
                                }
                            }
                        }
                        if files.open_from_repository(
                            client,
                            action.path,
                            checkout,
                            &mut self.editor_generation,
                        ) {
                            repository.close();
                        }
                    }
                    RepositoryIntent::Action(action) => repository.act(action),
                },
                Some(Request::MountCanvasFiles {
                    folder: requested,
                    epoch,
                    panel,
                    path,
                }) if requested == folder => {
                    if let Some(client) = connection
                        .client()
                        .filter(|client| admitted_epoch(client) == Some(&epoch))
                        && !matches_canvas_editor(client, &panel, path.as_ref())
                        && shows_canvas_editor(client, &panel, path.as_ref())
                    {
                        deferred_canvas_mount = Some((
                            Request::MountCanvasFiles {
                                folder: requested,
                                epoch,
                                panel,
                                path,
                            },
                            tokio::time::Instant::now() + std::time::Duration::from_secs(5),
                        ));
                    } else if let Some(client) = connection
                        .client_mut()
                        .filter(|client| admitted_epoch(client) == Some(&epoch))
                        && matches_canvas_editor(client, &panel, path.as_ref())
                        && !matches!(repository.screen(), RepositoryScreen::Open(_))
                        && !matches!(browser.screen(), BrowserScreen::Open(_))
                        && (canvas_files.is_some() || matches!(files.screen(), FilesScreen::Closed))
                        && !canvas_files
                            .as_ref()
                            .is_some_and(|(mount, _)| mount.panel == panel)
                        && let Some(generation) = self.editor_generation.checked_add(1)
                        && files.close(client)
                    {
                        self.editor_generation = generation;
                        // A worktree panel whose checkout is unavailable shows
                        // Files without the workspace file of the same name.
                        let checkout =
                            super::terminal_file_link::canvas_file_source(client, &panel).await;
                        files.open_canvas(
                            client,
                            path.clone().filter(|_| checkout.is_ok()),
                            checkout.ok().flatten(),
                            &mut self.editor_generation,
                        );
                        canvas_files = Some((CanvasFilesMount { panel, generation }, path));
                    }
                }
                Some(Request::Files {
                    folder: requested,
                    intent: FilesIntent::Open,
                }) if folder == requested && !mounted_action && canvas_files.is_some() => {
                    // The sidebar takes Files back from a canvas panel.
                    if let Some(client) = connection.client_mut()
                        && files.close(client)
                    {
                        canvas_files = None;
                        browser.close(client);
                        repository.close();
                        files.open(client);
                    }
                }
                Some(Request::Files {
                    folder: requested,
                    intent: FilesIntent::Action(FilesAction::PreviewListedPdf { page, path }),
                }) if folder == requested && (mounted_action || canvas_files.is_none()) => {
                    pending_pdf = Some((page, path));
                }
                Some(Request::Files {
                    folder: requested,
                    intent: FilesIntent::Editor(id, EditorAction::RenderDiagram { scope, block }),
                }) if folder == requested => {
                    Box::pin(
                        files.render_markdown_diagram(workspaces, connection, id, &scope, block),
                    )
                    .await;
                }
                Some(Request::Files {
                    folder: requested,
                    intent,
                }) if folder == requested
                    && (mounted_action
                        || canvas_files.is_none()
                        || matches!(intent, FilesIntent::Editor(..))) =>
                {
                    if let Some(client) = connection.client_mut() {
                        match intent {
                            FilesIntent::Open => {
                                browser.close(client);
                                repository.close();
                                files.open(client);
                            }
                            FilesIntent::Close => {
                                if files.close(client) {
                                    canvas_files = None;
                                }
                            }
                            FilesIntent::Browse => {
                                files.leave_editor(client);
                            }
                            FilesIntent::Action(FilesAction::ReviewFile { page, path }) => {
                                if files.admits_repository_file(client, &page, &path)
                                    && files.close(client)
                                {
                                    canvas_files = None;
                                    browser.close(client);
                                    repository.open_focused(path);
                                }
                            }
                            FilesIntent::Action(FilesAction::CreateEntry {
                                kind,
                                request,
                                page,
                            }) => {
                                Box::pin(files.create_entry(client, kind, request, &page)).await;
                            }
                            FilesIntent::Action(FilesAction::RenameEntry {
                                kind,
                                request,
                                page,
                            }) => {
                                Box::pin(files.rename_entry(client, kind, request, &page)).await;
                            }
                            FilesIntent::Action(FilesAction::MoveEntry {
                                kind,
                                request,
                                page,
                            }) => {
                                Box::pin(files.move_entry(client, kind, request, &page)).await;
                            }
                            FilesIntent::Action(FilesAction::RemoveEntry {
                                kind,
                                request,
                                page,
                            }) => {
                                Box::pin(files.remove_entry(client, kind, request, &page)).await;
                            }
                            FilesIntent::Action(FilesAction::CopyFiles {
                                parent,
                                names,
                                page,
                            }) => {
                                notice = match Box::pin(files.copy_files(
                                    client,
                                    &folder,
                                    &parent,
                                    names,
                                    &page,
                                    file_clipboard,
                                ))
                                .await
                                {
                                    Some(1) => Some(
                                        "File copied. Open another workspace to paste it.".into(),
                                    ),
                                    Some(count) => Some(format!(
                                        "{count} files copied. Open another workspace to paste them."
                                    )),
                                    None => notice,
                                };
                            }
                            FilesIntent::Action(FilesAction::PasteFile {
                                parent,
                                page,
                                revision,
                            }) => {
                                notice = match Box::pin(files.paste_files(
                                    client,
                                    &folder,
                                    parent,
                                    &page,
                                    revision,
                                    file_clipboard,
                                ))
                                .await
                                {
                                    0 => notice,
                                    1 => Some("File pasted.".into()),
                                    count => Some(format!("{count} files pasted.")),
                                };
                            }
                            FilesIntent::Action(FilesAction::ImportDropped {
                                parent,
                                page,
                                canvas,
                                mut paths,
                                opened,
                            }) => {
                                // Quitting would cut the copy off: ask first.
                                let _copying = self.quit_blockers.hold("Copying dropped files");
                                let targets_current_canvas = page.is_none()
                                    && matches!(&parent, FilePath::Utf8(path) if path == DEFAULT_DROP_PARENT)
                                    && matches!(files.screen(), FilesScreen::Closed)
                                    && !matches!(browser.screen(), BrowserScreen::Open(_))
                                    && !matches!(repository.screen(), RepositoryScreen::Open(_))
                                    && canvas
                                        .as_ref()
                                        .zip(published_document.as_ref())
                                        .is_some_and(|(requested, shown)| {
                                            Arc::ptr_eq(requested, shown)
                                                && requested.file_attachment.is_some()
                                                && requested.file_attachment
                                                    == client.session().files().attachment()
                                        });
                                // Like legacy, the workspace's own files open on the
                                // canvas as they are; others are copied first.
                                let mut open = Vec::new();
                                if targets_current_canvas
                                    && opened.is_some()
                                    && let DesktopWorkspace::Local(root) = &folder
                                    && paths.len() <= super::file_drop::MAX_DROP_FILES
                                {
                                    let mut copy = Vec::new();
                                    for path in paths {
                                        match super::file_drop::workspace_file(
                                            root.clone(),
                                            path.clone(),
                                        )
                                        .await
                                        {
                                            Some(own) => open.push(own),
                                            None => copy.push(path),
                                        }
                                    }
                                    paths = copy;
                                }
                                if (targets_current_canvas || (page.is_some() && canvas.is_none()))
                                    && let Some((result, imported)) =
                                        Box::pin(files.import_dropped_files(
                                            client,
                                            parent,
                                            page.as_ref(),
                                            paths,
                                        ))
                                        .await
                                {
                                    notice = Some(result);
                                    open.extend(imported);
                                }
                                if targets_current_canvas && let Some(opened) = opened {
                                    let _ = opened.send(open);
                                }
                            }
                            FilesIntent::Action(action) => {
                                files.browse_action(client, action, &mut self.editor_generation)
                            }
                            FilesIntent::Editor(id, action) => {
                                files.editor_action(client, id, action, &mut self.editor_generation)
                            }
                        }
                    }
                }
                Some(Request::Browser {
                    folder: requested,
                    intent,
                }) if folder == requested => {
                    if let Some(client) = connection.client_mut() {
                        match intent {
                            BrowserIntent::Open | BrowserIntent::OpenSection(_)
                                if files.close(client) =>
                            {
                                canvas_files = None;
                                repository.close();
                                let section = if let BrowserIntent::OpenSection(section) = intent {
                                    section
                                } else {
                                    Section::Bookmarks
                                };
                                browser.open(client, section);
                            }
                            BrowserIntent::Close => browser.close(client),
                            BrowserIntent::SuggestAddress {
                                epoch,
                                query,
                                reply,
                            } => {
                                browser.suggest_address(client, epoch, query, reply);
                            }
                            BrowserIntent::BookmarkPage(target) => {
                                notice = browser.bookmark_page(client, target).err();
                            }
                            BrowserIntent::Action(action) => browser.act(client, action),
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
    }

    async fn wait_for_export(
        exports: &mut Option<super::file_export::FileExports>,
    ) -> (DesktopWorkspace, io::Result<()>) {
        match exports {
            Some(exports) => exports.wait().await,
            None => std::future::pending().await,
        }
    }

    async fn finish_exports(&mut self) {
        if let Some(exports) = self.exports.take() {
            exports.finish().await;
        }
    }

    /// Stores a new sidebar order; a list that changed meanwhile keeps its
    /// own order.
    async fn reorder_history(
        workspaces: &DesktopWorkspaces,
        order: &[DesktopWorkspace],
    ) -> io::Result<()> {
        workspaces.history().reorder(order).await.map(|_| ())
    }

    async fn refresh_history(&self, workspaces: &DesktopWorkspaces) -> io::Result<()> {
        let history = workspaces.history().list().await?;
        let listed = history.sidebar;
        let recent = history
            .recent
            .into_iter()
            .filter(|entry| !listed.contains(entry))
            .collect();
        let names = workspaces.history().names().await?;
        let history = WorkspaceHistory {
            listed,
            recent,
            names,
        };
        self.updates.send_if_modified(|snapshot| {
            if snapshot.history == history {
                return false;
            }
            snapshot.history = history;
            true
        });
        Ok(())
    }

    async fn toggle_canvas_snapping(&self, workspaces: &DesktopWorkspaces) -> Option<String> {
        match workspaces.toggle_canvas_snapping().await {
            Ok(enabled) => {
                self.updates.send_if_modified(|snapshot| {
                    if snapshot.canvas_snapping == enabled {
                        return false;
                    }
                    snapshot.canvas_snapping = enabled;
                    true
                });
                None
            }
            Err(error) => Some(format!("Could not save canvas settings. {error}")),
        }
    }

    async fn toggle_canvas_placement_picker(
        &self,
        workspaces: &DesktopWorkspaces,
    ) -> Option<String> {
        match workspaces.toggle_canvas_placement_picker().await {
            Ok(enabled) => {
                self.updates.send_if_modified(|snapshot| {
                    let changed = snapshot.canvas_placement_picker != enabled;
                    snapshot.canvas_placement_picker = enabled;
                    changed
                });
                None
            }
            Err(error) => Some(format!("Could not save canvas settings. {error}")),
        }
    }

    async fn toggle_warn_before_quit(&self, workspaces: &DesktopWorkspaces) -> Option<String> {
        match workspaces.toggle_warn_before_quit().await {
            Ok(enabled) => {
                self.updates.send_if_modified(|snapshot| {
                    let changed = snapshot.warn_before_quit != enabled;
                    snapshot.warn_before_quit = enabled;
                    changed
                });
                None
            }
            Err(error) => Some(format!("Could not save general settings. {error}")),
        }
    }

    async fn save_ui_state(
        &self,
        workspaces: &DesktopWorkspaces,
        state: cate_desktop::DesktopUiState,
    ) -> Option<String> {
        match workspaces.save_ui_state(state.clone()).await {
            Ok(()) => {
                self.updates
                    .send_modify(|snapshot| snapshot.ui_state = Some(state));
                None
            }
            Err(error) => Some(format!("Could not save the sidebar state. {error}")),
        }
    }

    async fn save_review_preferences(
        &self,
        workspaces: &DesktopWorkspaces,
        review: cate_desktop::ReviewPreferences,
    ) -> Option<String> {
        match workspaces.save_review_preferences(review).await {
            Ok(()) => {
                self.updates
                    .send_modify(|snapshot| snapshot.review_preferences = review);
                None
            }
            Err(error) => Some(format!("Could not save review settings. {error}")),
        }
    }

    async fn save_shortcuts(
        &self,
        workspaces: &DesktopWorkspaces,
        shortcuts: cate_desktop::ShortcutPreferences,
    ) -> Option<String> {
        match workspaces
            .save_shortcut_preferences(shortcuts.clone())
            .await
        {
            Ok(()) => {
                self.updates
                    .send_modify(|snapshot| snapshot.shortcuts = Some(shortcuts));
                None
            }
            Err(error) => Some(format!("Could not save shortcut settings. {error}")),
        }
    }

    async fn save_appearance(
        &self,
        workspaces: &DesktopWorkspaces,
        appearance: cate_desktop::AppearancePreferences,
    ) -> Option<String> {
        match workspaces
            .save_appearance_preferences(appearance.clone())
            .await
        {
            Ok(()) => {
                self.updates
                    .send_modify(|snapshot| snapshot.appearance = Some(appearance));
                None
            }
            Err(error) => Some(format!("Could not save appearance settings. {error}")),
        }
    }

    async fn save_editor_preferences(
        &self,
        workspaces: &DesktopWorkspaces,
        editor: cate_desktop::EditorPreferences,
    ) -> Option<String> {
        match workspaces.save_editor_preferences(editor.clone()).await {
            Ok(()) => {
                self.updates
                    .send_modify(|snapshot| snapshot.editor_preferences = Some(editor));
                None
            }
            Err(error) => Some(format!("Could not save editor settings. {error}")),
        }
    }

    async fn save_sidebar_preferences(
        &self,
        workspaces: &DesktopWorkspaces,
        sidebar: cate_desktop::SidebarPreferences,
    ) -> Option<String> {
        match workspaces.save_sidebar_preferences(sidebar.clone()).await {
            Ok(()) => {
                self.updates
                    .send_modify(|snapshot| snapshot.sidebar_preferences = Some(sidebar));
                None
            }
            Err(error) => Some(format!("Could not save sidebar settings. {error}")),
        }
    }

    async fn save_terminal_preferences(
        &self,
        workspaces: &DesktopWorkspaces,
        terminal: cate_desktop::TerminalPreferences,
    ) -> Option<String> {
        match workspaces.save_terminal_preferences(terminal.clone()).await {
            Ok(()) => {
                self.install_terminal_preferences(workspaces, terminal)
                    .await;
                None
            }
            Err(error) => Some(format!("Could not save terminal settings. {error}")),
        }
    }

    /// Shows `terminal` and gives local runtimes started from now on its
    /// default shell.
    async fn install_terminal_preferences(
        &self,
        workspaces: &DesktopWorkspaces,
        terminal: cate_desktop::TerminalPreferences,
    ) {
        let shell_changed = self
            .updates
            .borrow()
            .terminal_preferences
            .as_ref()
            .map_or(String::new(), |current| current.default_shell.clone())
            != terminal.default_shell;
        if shell_changed {
            let preferred = terminal.default_shell.trim().to_owned();
            if let Ok(shell) = tokio::task::spawn_blocking(move || {
                cate_desktop::RuntimeShell::discover_preferring(
                    (!preferred.is_empty()).then(|| std::path::Path::new(&preferred)),
                )
            })
            .await
            {
                workspaces.set_runtime_shell(shell);
            }
        }
        self.updates
            .send_modify(|snapshot| snapshot.terminal_preferences = Some(terminal));
    }

    fn reconcile_notification_feed(
        &self,
        folder: &DesktopWorkspace,
        client: Option<&mut LocalReconnectSession>,
    ) {
        let enabled = self
            .updates
            .borrow()
            .notification_settings
            .is_some_and(|settings| settings.enabled);
        let current = client.map(|client| {
            // Panel decorations show agent activity even with alerts off.
            client.watch_agent_notifications(true);
            client.watch_workspace_warnings(enabled);
            (
                client.workspace_warning_connection(),
                client.agent_notification_connection().is_some(),
                client.take_agent_notification_snapshot().map(Arc::new),
                enabled.then(|| client.take_workspace_warnings()).flatten(),
            )
        });
        self.updates.send_if_modified(|snapshot| {
            let mut activity_changed = false;
            match &current {
                Some((_, true, Some(observation), _)) => {
                    snapshot.agent_activity = Some(Arc::clone(observation));
                    activity_changed = true;
                }
                Some((_, true, None, _)) => {}
                _ => activity_changed = snapshot.agent_activity.take().is_some(),
            }
            let Some((Some(scope), agent_ready, observation, warnings)) =
                current.filter(|_| enabled)
            else {
                return snapshot.notification_feed.take().is_some() || activity_changed;
            };
            if let Some(feed) = &mut snapshot.notification_feed
                && feed.folder == *folder
                && *feed.connection == scope
            {
                let mut changed = activity_changed;
                if !agent_ready {
                    changed |= feed.observation.take().is_some();
                } else if let Some(observation) = observation {
                    feed.observation = Some(observation);
                    changed = true;
                }
                if let Some(warnings) = warnings {
                    feed.warnings = Some(Arc::new(warnings));
                    changed = true;
                }
                return changed;
            }
            snapshot.notification_feed = Some(notifications::Feed {
                folder: folder.clone(),
                connection: Arc::new(scope),
                observation: observation.or_else(|| {
                    agent_ready
                        .then(|| snapshot.agent_activity.clone())
                        .flatten()
                }),
                warnings: warnings.map(Arc::new),
            });
            true
        });
    }

    fn reconcile_thread_activity(
        &self,
        folder: &DesktopWorkspace,
        client: Option<&mut LocalReconnectSession>,
    ) {
        let Some(watches) = client.map(LocalReconnectSession::agent_thread_watches) else {
            return;
        };
        if !watches.take_changed() {
            return;
        }
        let lines: BTreeMap<PanelId, String> = watches
            .feeds()
            .filter_map(|feed| {
                let line = super::agent_threads::activity_text(feed)?;
                Some((feed.request().terminal.session.panel, line))
            })
            .collect();
        self.updates.send_if_modified(|snapshot| {
            if *snapshot.thread_activity == lines
                || !matches!(&snapshot.screen, Screen::Workspace { folder: shown, .. } if shown == folder)
            {
                return false;
            }
            snapshot.thread_activity = Arc::new(lines);
            true
        });
    }

    fn show(&self, screen: Screen, notice: Option<String>) {
        self.updates.send_if_modified(|snapshot| {
            if snapshot.screen == screen && snapshot.notice == notice {
                return false;
            }
            if !matches!((&snapshot.screen, &screen),
                (Screen::Workspace { folder: old, .. }, Screen::Workspace { folder, .. }) if old == folder
            ) {
                snapshot.historical_usage = Arc::default();
                snapshot.agents = Arc::default();
                snapshot.agent_activity = None;
                snapshot.thread_activity = Arc::default();
                snapshot.palette_files = None;
            }
            if snapshot.notification_feed.as_ref().is_some_and(|feed|
                !matches!(&screen, Screen::Workspace { folder, .. } if feed.folder == *folder)
            ) {
                snapshot.notification_feed = None;
            }
            snapshot.screen = screen;
            snapshot.notice = notice;
            true
        });
    }
}

fn handoff_workspace(
    source: &DesktopWorkspace,
    path: FilePath,
) -> Result<DesktopWorkspace, &'static str> {
    let path = match path {
        FilePath::Utf8(path) => PathBuf::from(path),
        FilePath::UnixBytes(path) => PathBuf::from(OsString::from_vec(path)),
        FilePath::WindowsUtf16(_) => return Err("The worktree path uses an unsupported encoding."),
    };
    if !path.is_absolute() {
        return Err("The runtime did not return an absolute worktree path.");
    }
    match source {
        DesktopWorkspace::Local(_) => Ok(DesktopWorkspace::Local(path)),
        DesktopWorkspace::Remote { target, .. } => {
            let folder = path
                .into_os_string()
                .into_string()
                .map_err(|_| "The SSH worktree path is not valid UTF-8.")?;
            Ok(DesktopWorkspace::Remote {
                target: target.clone(),
                folder,
            })
        }
        DesktopWorkspace::Direct { .. } => {
            Err("Open the linked checkout on a device with access to its workspace.")
        }
    }
}

fn matches_canvas_editor(
    client: &LocalReconnectSession,
    panel: &PanelId,
    path: Option<&FilePath>,
) -> bool {
    client
        .session()
        .core()
        .projection()
        .and_then(|projection| projection.confirmed().document.panels.get(panel))
        .is_some_and(|record| {
            record.kind == PanelKind::Editor && record.editor_file_path().as_ref() == path
        })
}

/// Whether the visible document, including unconfirmed local edits, shows
/// `panel` as this Files editor.
fn shows_canvas_editor(
    client: &LocalReconnectSession,
    panel: &PanelId,
    path: Option<&FilePath>,
) -> bool {
    client
        .session()
        .core()
        .projection()
        .and_then(|projection| projection.visible().panels.get(panel))
        .is_some_and(|record| {
            record.kind == PanelKind::Editor && record.editor_file_path().as_ref() == path
        })
}

fn open_markdown_in_browser(
    files: &mut FilesSession,
    client: Option<&mut LocalReconnectSession>,
    epoch: &EpochId,
    editor: u64,
    link: &MarkdownWebLink,
    operation: cate_model::Operation,
    mounted: bool,
) -> Result<Option<cate_client::LocalEditId>, String> {
    let Some(client) = client else {
        return Ok(None);
    };
    if !files.admits_markdown_link(client, editor, &link.scope, &link.text)
        || super::browser_tabs::web_url(link.address.as_str()).as_ref() != Some(&link.address)
        || !super::browser_session::opens_address(link.address.as_str(), &operation)
        || (!mounted && !files.can_leave_editor())
    {
        return Ok(None);
    }
    let edit = super::layout_session::edit_browser_panel(Some(client), epoch, operation)?;
    if !mounted {
        files.close(client);
    }
    Ok(Some(edit))
}
