use super::agent_spawn::{AgentSpawn, AgentSpawnScreen};
use super::notifications;
use super::saved_passwords::{SavedPasswordsIntent, SavedPasswordsOwner, SavedPasswordsScreen};
use super::settings;
use super::skills::{SkillsIntent, SkillsOwner, SkillsScreen};
use super::ssh_prompt;
use super::workspace_power::{PowerIntent, PowerScreen, WorkspacePower};
use super::workspace_settings::{
    WorkspaceSettingsIntent, WorkspaceSettingsOwner, WorkspaceSettingsScreen,
};
use super::workspace_share::{ShareIntent, ShareScreen, WorkspaceShare};
use super::workspace_usage::{UsageIntent, UsageScreen, WorkspaceUsage};
use super::workspace_list::{self, WorkspaceHistory};
use super::{
    browser_downloads::DownloadAction,
    browser_session::{AddressSuggestion, BrowserBookmarkTarget, BrowserData, BrowserSession},
    canvas::CanvasDocument,
    editor::{EditorAction, EditorDraftInput, MarkdownWebLink},
    file_drop::DEFAULT_DROP_PARENT,
    files::FilesAction,
    files_panels::{FilesPanels, FilesScreens},
    files_session::{FileClipboard, PdfFilesSnapshot},
    github_account::{GitHubAccount, GitHubAccountIntent, GitHubAccountScreen},
    layout_session::{
        CanvasArrangementRequest, CanvasGeometryChange, CanvasSharedResize, LayoutEdits,
        LayoutWrites, PageZoom, arrange_canvas, change_canvas_geometry, change_shared_border,
        connect_new_surface, edit_dock, edit_items,
    },
    machine_folder::{MachineFolderAction, MachineFolderScreen, MachineInstall},
    pull_requests::PullRequestsIntent,
    relation_session::{RelationChange, RelationReply, RelationWrites},
    repository::RepositoryAction,
    repository_session::{RepositoryScreen, RepositorySession},
    review_session::{ReviewAction, ReviewScreens, ReviewSessions},
    terminal_caption_session::{
        TerminalCaptionChange, TerminalCaptionReply, TerminalCaptionWrites,
    },
    terminal_keys::TerminalInput,
    terminal_session::{
        TerminalCopyResult, TerminalCopyScope, TerminalFit, TerminalPanes, TerminalScroll,
        TerminalSearchAction, TerminalViews,
    },
    worktree_lifecycle::{WorktreeIntent, WorktreeLifecycle, WorktreeLifecycleScreen},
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
    file_rpc::{FileHandoff, FilePath},
    presence_rpc::{Attention, PresenceEntry},
    repository_rpc::ExternalFileRequest,
    runtime_rpc::{RuntimeMachine, UpdateOutcome},
    terminal_rpc::LaunchPalette,
};
use cate_transport::machine::SshTarget;
use kept::{KeptSelection, KeptWorkspaces};
mod workspace_activity;
use remote::{MACHINE_TIMEOUT, MachineFolders, PickedMachine, RemoteMachine};
use shown_machine::ShownMachine;
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    io,
    num::NonZeroU64,
    os::unix::ffi::OsStringExt,
    path::PathBuf,
    sync::Arc,
    thread::JoinHandle,
};
use stop_question::StopQuestion;
use tokio::sync::{Notify, mpsc, watch};
pub(super) use workspace_activity::RunningIntent;

mod browser_history;
mod browser_page;
mod browser_tabs;
#[cfg(test)]
mod canvas_editor_test;
pub(super) use browser_page::{
    BrowserCanvasDemand, BrowserFrameImport, BrowserKeyboardFocus, BrowserUpdate, GivenFiles,
    PagePicked, PagePressed, PageStep, PageStroke,
};
#[cfg(test)]
mod canvas_drop_test;
mod closing;
pub(super) use closing::{CloseOutcome, Closing, Prepared};
#[cfg(test)]
mod directory_creation_test;
#[cfg(test)]
mod file_copy_test;
#[cfg(test)]
mod file_drop_test;
#[cfg(test)]
mod file_export_test;
#[cfg(test)]
mod files_panel_test;
#[cfg(test)]
mod image_preview_test;
mod kept;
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
mod shown_machine;
mod stop_question;
mod terminal_startup_probe;
mod windows;
#[cfg(test)]
mod worktree_files_test;
#[cfg(test)]
use cate_desktop::DesktopDevice;
pub(super) use windows::{WindowOpener, WindowPorts};

pub(in crate::native_ui) use browser_page::{AutofillOffer, SaveAnswer};

const WINDOW: NonZeroU64 = NonZeroU64::MIN;
const EDITOR_HOLDS_STOP: &str = "Finish the open editor action before stopping Cate.";

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct CanvasDemand {
    pub folder: Option<DesktopWorkspace>,
    pub terminals: Vec<PanelId>,
    pub review: Vec<PanelId>,
    pub browser: Vec<BrowserCanvasDemand>,
    pub browser_visible: BTreeSet<PanelId>,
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
        preview: Option<&PdfFilesSnapshot>,
    ) -> Option<&BrowserCanvasDemand> {
        let preview = preview?;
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
        preview: Option<&PdfFilesSnapshot>,
        target: &BrowserCanvasDemand,
    ) -> Option<&BrowserCanvasDemand> {
        if preview.is_some() {
            self.pdf_input(folder, attachment, preview)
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
    /// This device, as the runtime knows it.
    pub device: String,
    pub collaborators: Vec<PresenceEntry>,
}

pub(super) enum Request {
    Open(PathBuf),
    /// Which of these workspaces, or of every one this window has open, stop
    /// while work runs there once the window leaves them.
    AskLeaving {
        workspaces: Option<Vec<DesktopWorkspace>>,
        answer: tokio::sync::oneshot::Sender<Vec<super::leaving::StoppingWorkspace>>,
    },
    /// A running workspace that no window need show: one on this machine the
    /// sidebar does not list, or the one a refused folder overlaps.
    Running {
        workspace: DesktopWorkspace,
        intent: RunningIntent,
    },
    /// Leaves workspaces on purpose and drops them from the sidebar. When
    /// the shown one closes, `next` shows. With `remove` they also come off
    /// their computers' lists, for every device.
    CloseWorkspaces {
        closing: Vec<DesktopWorkspace>,
        next: Option<DesktopWorkspace>,
        remove: bool,
    },
    /// Reopen the last opened workspace still in the sidebar (the launch
    /// window, legacy `restoreLastWorkspace`); Welcome stays otherwise.
    OpenLastWorkspace,
    /// The window showed this notice; the same one can be reported again.
    NoticeSeen(String),
    ToggleCanvasSnapping,
    SetCanvasGridStyle(cate_desktop::CanvasGridStyle),
    /// Uses a copy of this image behind the canvases, or none.
    SetCanvasWallpaper(Option<cate_desktop::CanvasWallpaper>),
    ToggleWarnBeforeQuit,
    ChangeNotificationPreference(NotificationPreferenceChange),
    /// Persist this device's theme choice (the view already shows it).
    SaveAppearance(cate_desktop::AppearancePreferences),
    SaveShortcuts(cate_desktop::ShortcutPreferences),
    /// Persist this device's terminal settings.
    SaveTerminalPreferences(cate_desktop::TerminalPreferences),
    /// Persist this device's Browser settings.
    SaveBrowserPreferences(cate_desktop::BrowserPreferences),
    /// Persist this device's editor settings (the view already shows them).
    SaveEditorPreferences(cate_desktop::EditorPreferences),
    /// Persist this device's shell state (sidebar width, What's New seen).
    SaveUiState(cate_desktop::DesktopUiState),
    /// Join a shared workspace with a pairing code or link (legacy
    /// `InlineJoinForm`): a shown workspace leaves once the code reads.
    JoinWorkspace(zeroize::Zeroizing<String>),
    /// Show the machine folder dialog for an SSH machine and reach it.
    OpenMachineFolder(SshTarget),
    MachineFolder(u64, MachineFolderAction),
    CloseMachineFolder,
    /// Forget a saved SSH machine; its workspaces stay listed.
    ForgetMachine(SshTarget),
    CancelSshPrompt(Arc<ssh_prompt::Prompt>),
    StartRuntime(DesktopWorkspace, WorkspaceStopped),
    /// Open the running workspace a refused folder lies in.
    OpenRunning(DesktopWorkspace),
    /// Open the workspace shown by `Screen::OpeningFailed` again.
    RetryOpen(DesktopWorkspace),
    /// Reconnect a shown workspace whose connection stopped retrying.
    RetryConnection(DesktopWorkspace),
    /// Reconnect the shown workspace now, even while connected (legacy
    /// `reconnectWorkspace`): the document and sessions load again.
    ReconnectWorkspace(DesktopWorkspace),
    // Nothing on screen asks to stop a workspace; the two requests go with the
    // stop of a workspace connection.
    #[cfg_attr(not(test), expect(dead_code, reason = "only tests stop by request"))]
    AskRuntimeStop(DesktopWorkspace),
    #[cfg_attr(not(test), expect(dead_code, reason = "only tests stop by request"))]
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
    /// Dial a computer that is down, because the person wants it.
    WakeComputer(String),
    ShowKeptWorkspace {
        workspace: DesktopWorkspace,
        shown: tokio::sync::oneshot::Sender<bool>,
    },
    /// The sidebar's workspaces in a new order (a row dragged elsewhere).
    ReorderWorkspaces(Vec<DesktopWorkspace>),
    /// Gives a workspace a name; a blank one restores its folder name.
    RenameWorkspace(DesktopWorkspace, String),
    ReviewLayout {
        folder: DesktopWorkspace,
        operations: Vec<cate_model::Operation>,
    },
    BrowserPanel {
        folder: DesktopWorkspace,
        epoch: EpochId,
        operation: Box<cate_model::Operation>,
        source: Option<BrowserPageSource>,
        focus: Option<u64>,
    },
    BrowserZoom {
        folder: DesktopWorkspace,
        epoch: EpochId,
        panel: PanelId,
        change: PageZoom,
    },
    BrowserPageScroll {
        folder: DesktopWorkspace,
        demand: BrowserCanvasDemand,
        x: u16,
        y: u16,
        delta_x: i32,
        delta_y: i32,
    },
    BrowserPageMouse {
        folder: DesktopWorkspace,
        demand: BrowserCanvasDemand,
        event: cate_protocol::browser_host::PageMouse,
    },
    /// What the person chose for the request `id` of a page.
    BrowserPageAnswer {
        folder: DesktopWorkspace,
        demand: BrowserCanvasDemand,
        id: u64,
        picked: PagePicked,
    },
    /// A login field of the page asks which saved logins it may be offered.
    BrowserLoginField {
        folder: DesktopWorkspace,
        demand: BrowserCanvasDemand,
        field: cate_protocol::browser_host::PageLogin,
    },
    /// The page of `panel` sent off a login.
    BrowserSubmitted {
        folder: DesktopWorkspace,
        login: cate_protocol::browser_host::PageSubmitted,
    },
    /// The person's answer to the question about that login.
    BrowserSaveAnswer {
        folder: DesktopWorkspace,
        sequence: u64,
        answer: SaveAnswer,
    },
    /// The person chose a saved login for the field `asked`.
    BrowserAutofill {
        folder: DesktopWorkspace,
        demand: BrowserCanvasDemand,
        asked: u64,
        login: cate_protocol::browser_password_rpc::SavedLogin,
    },
    BrowserPageKey {
        folder: DesktopWorkspace,
        demand: BrowserCanvasDemand,
        key: PageStroke,
        focus: Arc<BrowserKeyboardFocus>,
    },
    BrowserPageReload {
        folder: DesktopWorkspace,
        demand: BrowserCanvasDemand,
        step: PageStep,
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
    /// Set how a terminal receives its relation context.
    RelationContextMode {
        folder: DesktopWorkspace,
        epoch: cate_model::EpochId,
        panel: cate_model::PanelId,
        mode: cate_model::relations::RelationContextMode,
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
    /// One edit of the areas, notes and panels on a canvas.
    EditItems {
        folder: DesktopWorkspace,
        epoch: EpochId,
        operations: Vec<cate_model::Operation>,
    },
    /// A dock drop, divider move or tab close.
    DockLayout {
        folder: DesktopWorkspace,
        epoch: EpochId,
        operation: Box<cate_model::Operation>,
    },
    /// A connection dropped on empty canvas: the surface that opens there and
    /// the relation to it.
    CreateConnectedSurface {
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
    Skills {
        folder: DesktopWorkspace,
        intent: SkillsIntent,
    },
    HistoricalUsage {
        folder: DesktopWorkspace,
        intent: UsageIntent,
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
    /// The canvas Worktrees menu's create, update, merge and discard.
    WorktreeLifecycle {
        folder: DesktopWorkspace,
        intent: WorktreeIntent,
    },
    /// Files dropped from the OS on the shown canvas: the workspace's own
    /// open as they are, others are copied into `.cate/tmp`; `opened`
    /// answers the paths to open there.
    ImportCanvasDrop {
        folder: DesktopWorkspace,
        canvas: Arc<CanvasDocument>,
        paths: Vec<PathBuf>,
        opened: tokio::sync::oneshot::Sender<Vec<FilePath>>,
    },
    /// What a canvas Files panel asks of its own session.
    CanvasFiles {
        folder: DesktopWorkspace,
        panel: PanelId,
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
    /// What removing exactly `panels` would end.
    PrepareClose {
        folder: DesktopWorkspace,
        epoch: EpochId,
        panels: Vec<cate_model::PanelId>,
        reply: tokio::sync::oneshot::Sender<Prepared>,
    },
    /// One removal with the person's answers, shown once the runtime took it.
    ClosePanels {
        folder: DesktopWorkspace,
        epoch: EpochId,
        batch: cate_model::Batch,
        reply: tokio::sync::oneshot::Sender<CloseOutcome>,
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
    /// A note's text goes to an agent as its prompt, queued while it is busy.
    SendNote {
        folder: DesktopWorkspace,
        agent: cate_protocol::external_api::TerminalResource,
        text: String,
    },
    /// A new editor with what the agent of `panel` would get as context.
    PreviewContext {
        folder: DesktopWorkspace,
        epoch: EpochId,
        panel: PanelId,
        operation: Box<cate_model::Operation>,
    },
    /// A new terminal whose agent reviews the recorded edits of `scope`.
    ReviewWithAgent {
        folder: DesktopWorkspace,
        epoch: EpochId,
        provider: cate_model::AgentProvider,
        scope: cate_protocol::agent_rpc::ReviewPromptRequest,
        operation: Box<cate_model::Operation>,
    },
    /// Settings › GitHub opened or closed, or one of its buttons.
    GitHubAccount {
        folder: DesktopWorkspace,
        intent: GitHubAccountIntent,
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
        reply: tokio::sync::oneshot::Sender<TerminalCopyResult>,
    },
    ScrollTerminal {
        folder: DesktopWorkspace,
        session: cate_protocol::terminal_rpc::SessionId,
        cursor: cate_protocol::terminal_screen::Cursor,
        action: TerminalScroll,
    },
    FitTerminal {
        panel: cate_model::PanelId,
        epoch: cate_model::EpochId,
        terminal: u64,
        size: cate_protocol::terminal_screen::Size,
    },
}

#[derive(Clone, Copy)]
pub(super) enum SavedWorkspaceAction {
    Open,
    Forget,
}

pub(super) enum RepositoryIntent {
    Open,
    Close,
    Action(RepositoryAction),
}

pub(super) enum FilesIntent {
    #[cfg(test)]
    Close,
    Browse,
    Action(FilesAction),
    Editor(u64, EditorAction),
}

/// A file Repository or a workspace handoff asks the canvas to open in a
/// Files panel; `request` tells a new ask from one already shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CanvasFileOpen {
    pub request: u64,
    pub path: FilePath,
    pub worktree: Option<cate_model::WorktreeId>,
}

pub(super) enum BrowserIntent {
    SuggestAddress {
        epoch: cate_model::EpochId,
        query: String,
        reply: tokio::sync::oneshot::Sender<Vec<AddressSuggestion>>,
    },
    /// The star: bookmark the displayed page or remove its bookmark.
    ToggleBookmark(BrowserBookmarkTarget),
    /// A shown History tab's search; `None` once none shows.
    ShowHistory(Option<String>),
    ChangeHistory(cate_client::HistoryChange),
    Download(DownloadAction),
}

pub(super) enum BrowserPageSource {
    Markdown {
        editor: u64,
        link: MarkdownWebLink,
    },
    Traversal(super::browser_traversal::Direction),
    /// The page of this number, which another one opened.
    Opened(u64),
}

pub(super) struct EditorDraft {
    pub folder: DesktopWorkspace,
    pub editor: u64,
    pub input: EditorDraftInput,
}

/// The latest unsent draft of each open Editor, by editor.
pub(super) type EditorDrafts = BTreeMap<u64, EditorDraft>;

/// The trust status of a trusted, connected workspace.
pub(super) const TRUSTED_STATUS: &str = "Trusted workspace";
/// A workspace whose connection is not there yet, or not anymore.
pub(super) const CONNECTING_STATUS: &str = "Connecting to workspace";
/// A workspace the runtime refuses this client; it shows a blocking card.
pub(super) const BLOCKED_STATUS: &str = "Workspace access blocked";
pub(super) const STOPPED_STATUS: &str = "Workspace stopped";

#[derive(Clone)]
pub(super) struct Snapshot {
    pub history: WorkspaceHistory,
    /// The folders of the workspaces running on this machine.
    pub running: Vec<PathBuf>,
    /// Concrete aliases discovered from the device's SSH config.
    pub ssh_config_hosts: Arc<[SshTarget]>,
    pub screen: Screen,
    pub notice: Option<String>,
    pub ssh_prompt: Option<Arc<ssh_prompt::Prompt>>,
    /// The machine folder dialog, while it shows.
    pub machine_folder: Option<Arc<MachineFolderScreen>>,
    /// The runtime install the opening workspace's machine waits for.
    pub machine_install: Option<MachineInstall>,
    /// The update of the opening or shown workspace's runtime.
    pub updating: Option<RuntimeUpdateStep>,
    /// The runtime of the opening workspace answers; it still loads.
    pub opening_connected: bool,
    /// Why the last Join Workspace failed, for its inline field.
    pub join_error: Option<Arc<str>>,
    /// A Join Workspace code is being tried.
    pub joining: bool,
    pub canvas_snapping: bool,
    pub canvas_grid_style: cate_desktop::CanvasGridStyle,
    /// The image file behind the canvases.
    pub canvas_wallpaper: Option<cate_desktop::CanvasWallpaper>,
    /// Settings › General's "Warn before quit".
    pub warn_before_quit: bool,
    pub notification_settings: Option<NotificationSettings>,
    /// This device's saved theme choice, once read.
    pub appearance: Option<cate_desktop::AppearancePreferences>,
    pub shortcuts: Option<cate_desktop::ShortcutPreferences>,
    /// This device's terminal settings, once read.
    pub terminal_preferences: Option<cate_desktop::TerminalPreferences>,
    /// This device's Browser settings, once read.
    pub browser_preferences: Option<cate_desktop::BrowserPreferences>,
    /// This device's editor settings, once read.
    pub editor_preferences: Option<cate_desktop::EditorPreferences>,
    /// This device's shell state, once read.
    pub ui_state: Option<cate_desktop::DesktopUiState>,
    pub notification_feed: Option<notifications::Feed>,
    pub historical_usage: Arc<UsageScreen>,
    pub agents: Arc<AgentSpawnScreen>,
    /// The latest agent activity of the shown workspace, for panel decorations.
    pub agent_activity: Option<Arc<cate_desktop::AgentNotificationSnapshot>>,
    /// The palette's latest file name search in the shown workspace.
    pub palette_files: Option<Arc<super::palette::FileHits>>,
    /// The workspaces this window has open and does not show.
    pub kept: Arc<BTreeMap<u64, cate_desktop::OpenWorkspace>>,
}

impl Snapshot {
    fn starting() -> Self {
        Self {
            history: WorkspaceHistory::default(),
            ssh_config_hosts: Arc::default(),
            running: Vec::new(),
            screen: Screen::Starting,
            notice: None,
            ssh_prompt: None,
            machine_folder: None,
            machine_install: None,
            updating: None,
            opening_connected: false,
            join_error: None,
            joining: false,
            canvas_snapping: false,
            canvas_grid_style: Default::default(),
            canvas_wallpaper: None,
            warn_before_quit: false,
            notification_settings: None,
            appearance: None,
            shortcuts: None,
            terminal_preferences: None,
            browser_preferences: None,
            editor_preferences: None,
            ui_state: None,
            notification_feed: None,
            historical_usage: Arc::default(),
            agents: Arc::default(),
            agent_activity: None,
            palette_files: None,
            kept: Arc::default(),
        }
    }
}

#[derive(Clone, PartialEq)]
pub(super) enum Screen {
    Starting,
    Welcome,
    Opening {
        folder: DesktopWorkspace,
    },
    OpeningRuntimeUpdate {
        folder: DesktopWorkspace,
        control: Box<RuntimeUpdateControl>,
    },
    /// The open ended in a connection problem; Retry opens it again.
    OpeningFailed {
        folder: DesktopWorkspace,
        problem: Box<cate_desktop::ConnectionProblem>,
    },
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
        /// The connection broke and is being made again.
        outage: Option<Box<cate_desktop::ConnectionOutage>>,
        document: Option<Arc<CanvasDocument>>,
        terminals: TerminalPanes,
        review: Arc<ReviewScreens>,
        repository: RepositoryScreen,
        worktree_lifecycle: Arc<WorktreeLifecycleScreen>,
        github: Arc<GitHubAccountScreen>,
        /// What each canvas Files panel with a session shows.
        files: FilesScreens,
        browser: Arc<BrowserData>,
        power: Arc<PowerScreen>,
        workspace_settings: Arc<WorkspaceSettingsScreen>,
        saved_passwords: Arc<SavedPasswordsScreen>,
        share: Arc<ShareScreen>,
        skills: Arc<SkillsScreen>,
        runtime_stop: Option<Arc<RuntimeStopControl>>,
        runtime_update: Option<Arc<RuntimeUpdateControl>>,
        warnings: WorkspaceWarnings,
        presence: Option<Arc<PresenceScreen>>,
    },
    Unavailable,
}

impl Screen {
    /// The workspace this screen is about, connected or not.
    pub(super) fn folder(&self) -> Option<&DesktopWorkspace> {
        match self {
            Self::Workspace { folder, .. }
            | Self::Opening { folder }
            | Self::Trust { folder, .. }
            | Self::OpeningRuntimeUpdate { folder, .. }
            | Self::OpeningFailed { folder, .. }
            | Self::RuntimeStopped { folder, .. } => Some(folder),
            Self::Starting | Self::Welcome | Self::Unavailable => None,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) enum RuntimeStopControl {
    Ready,
    Confirm {
        request: u64,
        /// What runs there and ends.
        work: Arc<[cate_protocol::runtime_rpc::RunningWork]>,
    },
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct RuntimeUpdateControl {
    pub request: u64,
    pub current: Option<cate_protocol::VersionInfo>,
    pub target: cate_protocol::VersionInfo,
    /// Why the last try did not work.
    pub failure: Option<String>,
    /// The update ends the work of every workspace of this computer.
    pub every_workspace: bool,
}

impl RuntimeUpdateControl {
    fn new(
        next_prompt: &mut u64,
        prompt: &cate_desktop::BusyUpdatePrompt,
        failure: Option<String>,
    ) -> io::Result<Self> {
        Ok(Self {
            request: next_request(next_prompt)?,
            current: prompt.current().cloned(),
            target: prompt.target().clone(),
            every_workspace: prompt.every_workspace(),
            failure,
        })
    }

    /// Both versions; two builds of one version name their build.
    pub fn versions(&self) -> String {
        let Some(current) = &self.current else {
            return self.target.product.clone();
        };
        let name = |version: &cate_protocol::VersionInfo| {
            let build = version.build.as_ref().and_then(|build| build.id.as_deref());
            match build {
                Some(build) if current.product == self.target.product => {
                    format!("{} ({build})", version.product)
                }
                _ => version.product.clone(),
            }
        };
        format!("{} \u{2192} {}", name(current), name(&self.target))
    }
}

fn next_request(last: &mut u64) -> io::Result<u64> {
    *last = last
        .checked_add(1)
        .ok_or_else(|| io::Error::other("workspace request IDs exhausted"))?;
    Ok(*last)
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

/// What a runtime update does now (Electron `UpdateProgressCard`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RuntimeUpdateStep {
    Updating,
    Reopening,
}

fn show_update(updates: &watch::Sender<Snapshot>, step: Option<RuntimeUpdateStep>) {
    updates.send_if_modified(|snapshot| {
        let changed = snapshot.updating != step;
        snapshot.updating = step;
        changed
    });
}

/// Looking for an update says nothing, one that was asked for does.
fn update_step(stage: IdleUpdateProgress, approved: bool) -> Option<RuntimeUpdateStep> {
    match stage {
        IdleUpdateProgress::Checking | IdleUpdateProgress::Verifying => {
            approved.then_some(RuntimeUpdateStep::Updating)
        }
        IdleUpdateProgress::Stopping
        | IdleUpdateProgress::Launching
        | IdleUpdateProgress::Synchronizing => Some(RuntimeUpdateStep::Reopening),
    }
}

/// Why an engine update did not happen. A finished one says nothing.
fn update_failure(result: io::Result<Option<IdleUpdateResult>>) -> Option<String> {
    match result {
        Ok(Some(IdleUpdateResult::RepairUnsupported)) => {
            Some("Cate on the computer could not be repaired from this device.".into())
        }
        Err(error) => Some(format!("The workspace engine update failed. {error}")),
        Ok(_) => None,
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

/// Any failed open, as what its card says.
fn open_failure_of(error: io::Error) -> OpenFailure {
    let held = recovery_held_elsewhere(&error);
    match error.downcast::<OpenFailure>() {
        Ok(failure) => failure,
        Err(error) => OpenFailure {
            problem: cate_desktop::ConnectionProblem::Failed {
                reason: cate_client::ConnectionFailure::Configuration,
                detail: error.to_string(),
            },
            notice: held.then(|| "This workspace is open in too many Cate windows.".into()),
        },
    }
}

/// Why pairing failed, for the inline field. The words for people come without
/// the name of the layer that carried them.
fn join_failure(error: &impl std::fmt::Display) -> Arc<str> {
    let message = error.to_string();
    message
        .strip_prefix("document transport: ")
        .unwrap_or(&message)
        .into()
}

fn open_failure(problem: cate_desktop::ConnectionProblem, notice: Option<String>) -> io::Error {
    io::Error::other(OpenFailure { problem, notice })
}

enum WorkspaceOpen {
    Folder(Option<FileHandoff>),
    Saved,
    Join(cate_protocol::pairing::DirectInvitation),
    Start(WorkspaceStopped),
    Kept(Box<KeptSelection>),
}

#[derive(Default)]
struct WorkspaceViewSeed {
    notice: Option<String>,
    /// Why an update during the open did not work.
    update_failed: Option<String>,
    handoff: Option<FileHandoff>,
    activity: Option<Arc<cate_desktop::AgentNotificationSnapshot>>,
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
    pub attention: super::app_attention::AppAttention,
    /// Client-local work every window holds while quitting would cut it off.
    pub quit_blockers: super::quit_blockers::QuitBlockers,
    pub thread: JoinHandle<io::Result<()>>,
}

impl Worker {
    pub fn start() -> io::Result<Self> {
        let (shutdown, closing) = watch::channel(false);
        let quit_blockers = super::quit_blockers::QuitBlockers::default();
        let attention = super::app_attention::AppAttention::default();
        let shared = windows::DriverShared {
            ssh_launcher: settings::ssh_launcher()?,
            ssh_helper: std::env::current_exe()?,
            ssh_prompt_root: settings::ssh_prompt_root()?,
            closing,
            in_front: attention.in_front(),
            quit_blockers: quit_blockers.clone(),
        };
        let (opener, mut opened) = mpsc::unbounded_channel();
        let windows = WindowOpener::new(opener);
        let window = windows
            .open()
            .ok_or_else(|| io::Error::other("the device worker closed"))?;
        let (done, finished) = watch::channel(false);
        let (terminal_palette, themed) = watch::channel(super::terminal_session::default_palette());
        let thread = std::thread::Builder::new()
            .name("cate-desktop-device".into())
            // Its futures open whole workspaces, which a thread's usual stack
            // does not hold in a debug build.
            .stack_size(8 * 1024 * 1024)
            .spawn(move || {
                let _abort = super::crash_recovery::AbortOnPanic;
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
            attention,
            quit_blockers,
            thread,
        })
    }
}

enum NextOpen {
    Folder(DesktopWorkspace),
    Saved(DesktopWorkspace),
    Kept(DesktopWorkspace, Box<KeptSelection>),
    Machine(Box<PickedMachine>),
    /// What the person asked for instead of the workspace that was opening.
    Asked(Box<Request>),
}

/// How often a folder that overlaps a running workspace is tried again.
const OVERLAP_RETRY: std::time::Duration = std::time::Duration::from_secs(20);
/// The same right after that workspace was stopped, which takes a moment.
const STOPPED_RETRY: (u8, std::time::Duration) = (10, std::time::Duration::from_millis(500));

/// A folder that was refused because it overlaps a running workspace. It
/// opens by itself once that one has stopped.
struct Refused {
    retry_at: tokio::time::Instant,
    /// How many more tries follow quickly.
    quick: u8,
    /// The machine it is on, so that no try asks for a password again.
    machine: Option<(Arc<RemoteMachine>, Option<ssh_prompt::Scope>)>,
    /// The person already asked to start it after it was stopped.
    start: Option<WorkspaceStopped>,
}

impl Refused {
    fn new(
        quick: u8,
        machine: Option<(Arc<RemoteMachine>, Option<ssh_prompt::Scope>)>,
        start: Option<WorkspaceStopped>,
    ) -> Self {
        let wait = if quick > 0 {
            STOPPED_RETRY.1
        } else {
            OVERLAP_RETRY
        };
        Self {
            retry_at: tokio::time::Instant::now() + wait,
            quick: quick.saturating_sub(1),
            machine,
            start,
        }
    }
}

struct DriveState<'a> {
    /// The workspaces this window has open and does not show.
    open: &'a mut KeptWorkspaces,
    /// The shown workspace leaves on purpose: the person closed it.
    closing_shown: bool,
    next_prompt: u64,
    file_clipboard: FileClipboard,
    presence_attachment: u64,
    browser_updates: Option<mpsc::Sender<BrowserUpdate>>,
    handoff: Option<(DesktopWorkspace, FileHandoff)>,
    /// A workspace asked for while another was shown: it opens once that
    /// workspace has left.
    next_open: Option<NextOpen>,
    /// The workspace opens by itself: what shows stays until that changes it.
    quiet: bool,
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
        publish(&updates, workspaces.canvas_grid_style().await, |s| {
            &mut s.canvas_grid_style
        });
        publish(&updates, workspaces.canvas_wallpaper().await, |s| {
            &mut s.canvas_wallpaper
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
        publish(
            &updates,
            workspaces.editor_preferences().await.map(Some),
            |s| &mut s.editor_preferences,
        );
    }
}

struct Owner {
    incoming: mpsc::Receiver<Request>,
    demanded_canvas: watch::Receiver<CanvasDemand>,
    presence_input: watch::Receiver<Option<PresenceInput>>,
    drafts: watch::Receiver<EditorDrafts>,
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
        self.drive_with_browser_updates(workspaces, None, None, watch::channel(true).1)
            .await
    }

    async fn drive_with_browser_updates(
        &mut self,
        workspaces: &DesktopWorkspaces,
        browser_updates: Option<mpsc::Sender<BrowserUpdate>>,
        terminal_palette: Option<watch::Receiver<LaunchPalette>>,
        in_front: watch::Receiver<bool>,
    ) -> io::Result<()> {
        let observe = observe_device_settings(workspaces, self.updates.clone());
        let mut open = KeptWorkspaces::new(workspaces.connection_hints().clone());
        let kept = kept::observe(open.subscribe(), self.updates.clone());
        let running = workspace_activity::observe_running(
            workspaces.running_here(),
            self.updates.clone(),
            in_front,
        );
        let reconnect =
            kept::reconnect_running(open.connections(), workspaces, self.updates.subscribe());
        let result = tokio::select! {
            result = self.drive_screens(workspaces, browser_updates, terminal_palette, &mut open) => result,
            never = observe => match never {},
            never = kept => match never {},
            never = running => match never {},
            never = reconnect => match never {},
        };
        result.and(open.finish(self.quit_blockers.restarting()).await)
    }

    async fn drive_screens(
        &mut self,
        workspaces: &DesktopWorkspaces,
        browser_updates: Option<mpsc::Sender<BrowserUpdate>>,
        terminal_palette: Option<watch::Receiver<LaunchPalette>>,
        open: &mut KeptWorkspaces,
    ) -> io::Result<()> {
        let mut preference_error = match workspaces.canvas_snapping().await {
            Ok(enabled) => {
                self.updates
                    .send_modify(|snapshot| snapshot.canvas_snapping = enabled);
                None
            }
            Err(error) => Some(format!("Could not read canvas settings. {error}")),
        };
        if let Ok(wallpaper) = workspaces.canvas_wallpaper().await {
            self.updates
                .send_modify(|snapshot| snapshot.canvas_wallpaper = wallpaper);
        }
        match workspaces.canvas_grid_style().await {
            Ok(style) => self
                .updates
                .send_modify(|snapshot| snapshot.canvas_grid_style = style),
            Err(error) => {
                preference_error
                    .get_or_insert_with(|| format!("Could not read Canvas grid style. {error}"));
            }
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
        match workspaces.editor_preferences().await {
            Ok(editor) => self
                .updates
                .send_modify(|snapshot| snapshot.editor_preferences = Some(editor)),
            Err(error) => {
                preference_error
                    .get_or_insert_with(|| format!("Could not read editor settings. {error}"));
            }
        }
        match workspaces.browser_preferences().await {
            Ok(browser) => self
                .updates
                .send_modify(|snapshot| snapshot.browser_preferences = Some(browser)),
            Err(error) => {
                preference_error
                    .get_or_insert_with(|| format!("Could not read Browser settings. {error}"));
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
        let _rows = workspace_list::follow(
            workspaces.computers().clone(),
            own_device(workspaces),
            self.updates.clone(),
        );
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
            open,
            closing_shown: false,
            next_prompt: 0,
            file_clipboard: FileClipboard::default(),
            presence_attachment: 0,
            browser_updates,
            handoff: None,
            next_open: None,
            quiet: false,
            terminal_palette,
        };
        let mut stopped_workspace: Option<StoppedWorkspace> = None;
        let mut failed_open: Option<DesktopWorkspace> = None;
        let mut refused: Option<Refused> = None;
        let mut machine_folders = MachineFolders::default();
        loop {
            let mut machine: Option<Arc<RemoteMachine>> = None;
            drive_state.quiet = false;
            if failed_open.is_none() {
                self.release_refused(refused.take()).await;
            }
            let mut asked = None;
            if let Some(NextOpen::Asked(_)) = &drive_state.next_open
                && let Some(NextOpen::Asked(request)) = drive_state.next_open.take()
            {
                asked = Some(*request);
            }
            let (folder, intent) = if let Some((folder, proof)) = drive_state.handoff.take() {
                if *self.closing.borrow() {
                    break;
                }
                (folder, WorkspaceOpen::Folder(Some(proof)))
            } else if let Some(next) = drive_state.next_open.take() {
                if *self.closing.borrow() {
                    break;
                }
                match next {
                    NextOpen::Folder(folder) => (folder, WorkspaceOpen::Folder(None)),
                    NextOpen::Saved(workspace) => (workspace, WorkspaceOpen::Saved),
                    NextOpen::Kept(workspace, selected) => {
                        (workspace, WorkspaceOpen::Kept(selected))
                    }
                    NextOpen::Machine(picked) => {
                        self.ssh_scope = Some(picked.scope);
                        machine = Some(Arc::new(picked.machine));
                        (picked.workspace, WorkspaceOpen::Folder(None))
                    }
                    NextOpen::Asked(_) => unreachable!("taken above"),
                }
            } else {
                let mut machine_work = None;
                let incoming = tokio::select! {
                    biased;
                    _ = self.closing.wait_for(|closing| *closing) => break,
                    incoming = async {
                        match asked.take() {
                            Some(asked) => Some(asked),
                            None => self.incoming.recv().await,
                        }
                    } => incoming,
                    () = async {
                        match &refused {
                            Some(refused) => tokio::time::sleep_until(refused.retry_at).await,
                            None => std::future::pending().await,
                        }
                    } => {
                        drive_state.quiet = true;
                        failed_open.clone().map(Request::RetryOpen)
                    }
                    _ = Self::wait_for_export(&mut self.exports) => continue,
                    work = machine_folders.finished() => {
                        machine_work = Some(work);
                        None
                    }
                    result = workspaces.host().step() => {
                        result?;
                        continue;
                    }
                };
                if let Some(work) = machine_work {
                    if let Some(picked) = self
                        .finish_machine_work(workspaces, &mut machine_folders, work)
                        .await
                    {
                        drive_state.next_open = Some(NextOpen::Machine(Box::new(picked)));
                    }
                    continue;
                }
                let Some(incoming) = incoming else {
                    break;
                };
                let mut notice = None;
                let served = Box::pin(self.serve_device(workspaces, incoming, &mut notice)).await;
                let Some(incoming) = served else {
                    if notice.is_some() {
                        self.updates
                            .send_modify(|snapshot| snapshot.notice = notice);
                    }
                    continue;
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
                    Request::JoinWorkspace(code) => match self.read_join_code(&code) {
                        Some(invitation) => (
                            DesktopWorkspace::Direct {
                                scope: invitation.workspace,
                                workspace: None,
                            },
                            WorkspaceOpen::Join(invitation),
                        ),
                        None => continue,
                    },
                    Request::OpenMachineFolder(target) => {
                        // Asked while a workspace opened, which that ended.
                        if matches!(self.updates.borrow().screen, Screen::Opening { .. }) {
                            self.show(Screen::Welcome, None);
                        }
                        self.open_machine_folder(workspaces, &mut machine_folders, target);
                        continue;
                    }
                    Request::MachineFolder(generation, action) => {
                        self.machine_folder_action(
                            workspaces,
                            &mut machine_folders,
                            generation,
                            action,
                        );
                        continue;
                    }
                    Request::CloseMachineFolder => {
                        self.close_machine_folder(&mut machine_folders);
                        continue;
                    }
                    // A prompt of the machine being reached: refusing it
                    // fails that machine in its dialog.
                    Request::CancelSshPrompt(prompt) => {
                        prompt.cancel();
                        continue;
                    }
                    Request::SavedWorkspace(folder, SavedWorkspaceAction::Open) => {
                        (folder, WorkspaceOpen::Saved)
                    }
                    Request::ShowKeptWorkspace { workspace, shown } => {
                        let Some(selected) = drive_state.open.take_live(&workspace, shown).await
                        else {
                            continue;
                        };
                        (workspace, WorkspaceOpen::Kept(selected))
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
                    Request::OpenRunning(workspace) => (workspace, WorkspaceOpen::Folder(None)),
                    Request::RetryOpen(folder) if failed_open.as_ref() == Some(&folder) => {
                        if let Some(refused) = &mut refused
                            && !drive_state.quiet
                        {
                            refused.quick = STOPPED_RETRY.0;
                            drive_state.quiet = true;
                        }
                        let start = refused.as_ref().and_then(|refused| refused.start.clone());
                        let intent = match &folder {
                            _ if let Some(stopped) = start => WorkspaceOpen::Start(stopped),
                            DesktopWorkspace::Local(_) => WorkspaceOpen::Folder(None),
                            // Not saved yet, if its first open failed.
                            DesktopWorkspace::Remote { .. }
                                if !self.updates.borrow().history.listed.contains(&folder) =>
                            {
                                WorkspaceOpen::Folder(None)
                            }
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
                    Request::AskLeaving {
                        workspaces: wanted,
                        answer,
                    } => {
                        drive_state.open.answer_leaving(None, wanted, answer).await;
                        continue;
                    }
                    Request::Running { workspace, intent } => {
                        let machine = (refused.as_ref())
                            .and_then(|refused| refused.machine.as_ref())
                            .map(|(machine, _)| machine);
                        self.serve_running(workspaces, machine, workspace, intent);
                        continue;
                    }
                    Request::CloseWorkspaces {
                        closing,
                        next,
                        remove,
                    } => {
                        let notice = self
                            .close_workspaces(workspaces, drive_state.open, &closing, remove)
                            .await;
                        let shown = failed_open
                            .as_ref()
                            .or(stopped_workspace.as_ref().map(|(folder, _)| folder));
                        if shown.is_some_and(|shown| !closing.contains(shown)) {
                            self.updates
                                .send_modify(|snapshot| snapshot.notice = notice);
                            continue;
                        }
                        match next {
                            Some(next) if notice.is_none() => (next, WorkspaceOpen::Saved),
                            _ => {
                                failed_open = None;
                                stopped_workspace = None;
                                self.show(Screen::Welcome, notice);
                                continue;
                            }
                        }
                    }
                    _ => continue,
                }
            };
            // A workspace the window still has open shows its live connection.
            let (show, _shown) = tokio::sync::oneshot::channel();
            let kept =
                if matches!(intent, WorkspaceOpen::Saved) && drive_state.open.can_show(&folder) {
                    drive_state.open.take_live(&folder, show).await
                } else {
                    None
                };
            let intent = kept.map_or(intent, WorkspaceOpen::Kept);
            self.close_machine_folder(&mut machine_folders);
            if !matches!(intent, WorkspaceOpen::Start(_)) {
                stopped_workspace = None;
            }
            failed_open = None;
            let mut quick = 0;
            if let Some(mut refused) = refused.take() {
                if drive_state.quiet {
                    quick = refused.quick;
                }
                if machine.is_none()
                    && !matches!(&intent, WorkspaceOpen::Kept(_))
                    && matches!((&folder, &refused.machine), (
                        DesktopWorkspace::Remote { target, .. },
                        Some((ready, _)),
                    ) if ready.target == *target)
                    && let Some((ready, scope)) = refused.machine.take()
                {
                    machine = Some(ready);
                    self.ssh_scope = scope;
                }
                self.release_refused(Some(refused)).await;
            }
            let opened = folder.clone();
            let start = match &intent {
                WorkspaceOpen::Start(stopped) => Some(stopped.clone()),
                _ => None,
            };
            if let DesktopWorkspace::Remote { target, .. } = &folder
                && machine.is_none()
                && !matches!(&intent, WorkspaceOpen::Kept(_))
            {
                self.show(
                    Screen::Opening {
                        folder: folder.clone(),
                    },
                    None,
                );
                let install = remote::InstallFollower::new(workspaces, target);
                let updates = self.updates.clone();
                let result = match self.remote_startup(workspaces, target.clone()) {
                    Ok(startup) => {
                        let startup = install.show(target.label(), updates, startup);
                        self.await_remote(
                            workspaces,
                            drive_state.open,
                            &mut drive_state.next_open,
                            &folder,
                            startup,
                        )
                        .await
                    }
                    Err(error) => Err(error),
                };
                match result {
                    Ok(Some(prepared)) => machine = Some(Arc::new(prepared)),
                    Ok(None) => {
                        self.close_ssh_scope().await;
                        if drive_state.next_open.is_none() {
                            self.show(Screen::Welcome, None);
                        }
                        continue;
                    }
                    Err(error) => {
                        self.close_ssh_scope().await;
                        let reason = error.to_string();
                        self.show(
                            Screen::OpeningFailed {
                                folder: opened.clone(),
                                problem: Box::new(cate_desktop::ConnectionProblem::Unreachable {
                                    detail: reason.clone(),
                                    explanation: Some(reason),
                                }),
                            },
                            None,
                        );
                        failed_open = Some(opened);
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
            // A pairing that failed says so in the picker, one that was left
            // not at all. Once paired, a workspace fails as any other.
            let joining = joining && self.updates.borrow().joining;
            let failure = match &result {
                Err(error) if joining => Some(join_failure(error)),
                _ => None,
            };
            self.updates.send_modify(|snapshot| {
                // A machine folder dialog asked over that workspace closes with it.
                snapshot.machine_folder = None;
                snapshot.updating = None;
                if std::mem::take(&mut snapshot.joining) {
                    snapshot.join_error = failure;
                }
            });
            let direct_history_notice = if refresh_direct_history {
                self.refresh_history(workspaces)
                    .await
                    .err()
                    .map(|error| format!("Reading workspace history: {error}"))
            } else {
                None
            };
            let overlaps = result.as_ref().is_err_and(|error| {
                error
                    .get_ref()
                    .and_then(|inner| inner.downcast_ref::<OpenFailure>())
                    .is_some_and(|failure| {
                        matches!(
                            failure.problem,
                            cate_desktop::ConnectionProblem::Overlap { .. }
                        )
                    })
            });
            if overlaps {
                let machine = machine.map(|machine| (machine, self.ssh_scope.take()));
                refused = Some(Refused::new(quick, machine, start));
                // The card about the other one takes over.
                stopped_workspace = None;
            }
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
                        self.show(Screen::Welcome, Some("The workspace is stopped. Start it from a device with this workspace open.".into()));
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
                        self.show(Screen::Welcome, None);
                    } else {
                        let failure = open_failure_of(error);
                        // Legacy: an opened folder is listed before it
                        // connects, so a refused nested folder keeps its row
                        // (and its card) until it is closed.
                        let list_notice = if matches!(
                            (&failure.problem, &opened),
                            (
                                cate_desktop::ConnectionProblem::Overlap { .. },
                                DesktopWorkspace::Local(_)
                            )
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
                                problem: Box::new(failure.problem),
                            },
                            failure.notice.or(list_notice),
                        );
                        failed_open = Some(opened);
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
        machine: Option<&Arc<RemoteMachine>>,
        state: &mut DriveState<'_>,
    ) -> io::Result<Option<StoppedWorkspace>> {
        if let WorkspaceOpen::Kept(selected) = intent {
            let KeptSelection {
                mut connection,
                scope,
                shown,
                activity,
            } = *selected;
            if shown.send(true).is_err() {
                state.open.keep(connection, scope).await?;
                return Ok(None);
            }
            // The kept driver already consumed its last activity snapshot.
            // The shown workspace needs its own initial observation.
            if let Some(client) = connection.client_mut() {
                client.watch_agent_notifications(false);
            }
            self.ssh_scope = scope;
            let _ = navigation.select_workspace(WINDOW, &folder);
            let seed = WorkspaceViewSeed {
                activity,
                ..WorkspaceViewSeed::default()
            };
            return self
                .watch_open_connection(workspaces, navigation, connection, seed, state)
                .await;
        }
        let handoff = match &intent {
            WorkspaceOpen::Folder(proof) => proof.clone(),
            _ => None,
        };
        // Welcome keeps its picker, with the code, until the device is paired.
        let joining = matches!(intent, WorkspaceOpen::Join(_));
        let on_welcome = joining && matches!(self.updates.borrow().screen, Screen::Welcome);
        self.set_opening_connected(false);
        if !state.quiet && !on_welcome {
            self.show(
                Screen::Opening {
                    folder: folder.clone(),
                },
                None,
            );
        }
        state.open.release(&folder).await?;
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
                                .ok_or_else(|| io::Error::other("SSH computer is unavailable"))?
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
                        machine.map(|machine| machine.prepared()),
                        deadline,
                    ))
                    .await
                }
                WorkspaceOpen::Start(stopped) => {
                    navigation.select_workspace(WINDOW, &folder)?;
                    let start = navigation.begin_workspace_start(WINDOW, stopped)?;
                    Box::pin(start.start(
                        workspaces,
                        machine.map(|machine| machine.prepared()),
                        deadline,
                    ))
                    .await
                }
                WorkspaceOpen::Kept(_) => unreachable!("a kept workspace is already connected"),
            }
        });
        let mut opening = loop {
            let incoming = tokio::select! {
                biased;
                _ = self.closing.wait_for(|closing| *closing) => return Ok(None),
                incoming = self.incoming.recv() => incoming,
                result = workspaces.host().step() => {
                    result?;
                    continue;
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
            };
            if self
                .serve_while_opening(
                    workspaces,
                    state.open,
                    &mut state.next_open,
                    machine,
                    &folder,
                    incoming,
                )
                .await
            {
                return Ok(None);
            }
        };
        drop(pending);
        if joining {
            self.updates
                .send_modify(|snapshot| snapshot.joining = false);
        }
        let mut displayed = None;
        let mut update: Option<(RuntimeUpdateControl, cate_desktop::BusyUpdatePrompt)> = None;
        let mut update_notice = None;
        let mut update_failed = None;
        let mut update_approved = false;
        let history_notice = loop {
            opening.enable_presence().map_err(io::Error::other)?;
            self.set_opening_connected(opening.connected());
            // A connection that stopped retrying would otherwise wait here
            // forever; show the problem with Retry instead.
            if let Some(problem) = opening.connection_problem() {
                return Err(open_failure(problem, update_notice));
            }
            if let Some(prompt) = opening.busy_update_prompt() {
                if update.as_ref().is_none_or(|(_, seen)| seen != prompt) {
                    update = Some((
                        RuntimeUpdateControl::new(
                            &mut state.next_prompt,
                            prompt,
                            update_failed.clone(),
                        )?,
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
                    state.next_prompt = state
                        .next_prompt
                        .checked_add(1)
                        .ok_or_else(|| io::Error::other("workspace trust request IDs exhausted"))?;
                    self.show(
                        Screen::Trust {
                            request: state.next_prompt,
                            folder: folder.clone(),
                        },
                        update_notice.clone(),
                    );
                    displayed = Some((state.next_prompt, prompt));
                }
            } else {
                update = None;
                displayed = None;
                self.show(
                    Screen::Opening {
                        folder: folder.clone(),
                    },
                    update_notice.clone(),
                );
            }

            let incoming = tokio::select! {
                biased;
                _ = self.closing.wait_for(|closing| *closing) => return Ok(None),
                incoming = self.incoming.recv() => match incoming {
                    Some(Request::AnswerTrust { request, trusted }) => {
                        if displayed.as_ref().is_some_and(|(id, _)| *id == request)
                            && let Some((_, prompt)) = displayed.take()
                        {
                            // Legacy "Don't open": declining is not
                            // remembered; the workspace just does not open.
                            if !trusted {
                                return Ok(None);
                            }
                            opening.answer_trust(prompt, true)?;
                        }
                        continue;
                    }
                    Some(Request::AnswerRuntimeUpdate { folder: requested, request, approved })
                        if requested == folder
                            && update.as_ref().is_some_and(|(control, _)| control.request == request) =>
                    {
                        let (_, prompt) = update.take().expect("displayed runtime update");
                        match opening.answer_busy_update(workspaces.host(), &prompt, approved) {
                            Ok(()) if approved => {
                                update_approved = true;
                                show_update(&self.updates, Some(RuntimeUpdateStep::Updating));
                            }
                            Ok(()) => return Err(io::Error::other(
                                "Update Cate on the computer to open this workspace.",
                            )),
                            Err(error) => {
                                update_failed = Some(format!("Could not confirm the engine update. {error}"));
                                update_notice.clone_from(&update_failed);
                            }
                        }
                        continue;
                    }
                    incoming => incoming,
                },
                result = workspaces.host().step() => {
                    result?;
                    continue;
                },
                result = Box::pin(opening.step(workspaces.host())) => {
                    match result.map_err(io::Error::other)? {
                    Some(SelectedWorkspaceProgress::HistoryRecorded(result)) => {
                        break result.err().map(|error| format!("Saving workspace history: {error}"));
                    }
                    Some(SelectedWorkspaceProgress::Updating(stage)) => {
                        show_update(&self.updates, update_step(stage, update_approved));
                    }
                    Some(SelectedWorkspaceProgress::UpdateFinished(result)) => {
                        update_approved = false;
                        show_update(&self.updates, None);
                        if matches!(result, Ok(None)) {
                            continue;
                        }
                        update_failed = update_failure(result);
                        update_notice.clone_from(&update_failed);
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
                    continue;
                }
            };
            if self
                .serve_while_opening(
                    workspaces,
                    state.open,
                    &mut state.next_open,
                    machine,
                    &folder,
                    incoming,
                )
                .await
            {
                return Ok(None);
            }
        };
        let connection = opening.take_connection().ok_or_else(|| {
            io::Error::other(
                history_notice
                    .clone()
                    .unwrap_or_else(|| "Workspace open was withdrawn".into()),
            )
        })?;
        let active = connection.location();
        let machine_notice = match &connection {
            DesktopWorkspaceConnection::Machine(machine) => async {
                machine
                    .remember_opened_folder(&workspaces.ssh_machines().await?)
                    .await
            }
            .await
            .err()
            .map(|error| format!("Saving SSH computer history: {error}")),
            _ => None,
        };
        let history_notice = history_notice.or(machine_notice).or(self
            .refresh_history(workspaces)
            .await
            .err()
            .map(|error| format!("Reading workspace history: {error}")));
        let _ = navigation.select_workspace(WINDOW, &active);
        if active != folder {
            state.open.release(&active).await?;
        }
        self.watch_open_connection(
            workspaces,
            navigation,
            connection,
            WorkspaceViewSeed {
                notice: history_notice,
                update_failed,
                handoff,
                activity: None,
            },
            state,
        )
        .await
    }

    async fn watch_open_connection(
        &mut self,
        workspaces: &DesktopWorkspaces,
        navigation: &mut DesktopNavigation,
        mut connection: DesktopWorkspaceConnection,
        seed: WorkspaceViewSeed,
        state: &mut DriveState<'_>,
    ) -> io::Result<Option<StoppedWorkspace>> {
        let active = connection.location();
        workspaces.attach_browser_host(&connection)?;
        let result = self
            .watch_workspace(workspaces, navigation, &mut connection, seed, state)
            .await;
        self.updates
            .send_if_modified(|snapshot| match &mut snapshot.screen {
                Screen::Workspace { presence, .. } => presence.take().is_some(),
                _ => false,
            });
        let closed_browser = workspaces.close_browser_host(&connection).await;
        // The app quits, or this window closed.
        let window_gone = *self.closing.borrow() || self.incoming.is_closed();
        let closed = std::mem::take(&mut state.closing_shown);
        let leaves = closed || window_gone && !self.quit_blockers.restarting();
        if matches!(result, Ok(None)) && !closed && !window_gone {
            state.open.keep(connection, self.ssh_scope.take()).await?;
        } else if let Some(client) = connection.client_mut() {
            if leaves {
                client.leave().await;
            } else {
                client.stop();
            }
            client.persist().await.map_err(io::Error::other)?;
        }
        let stopped = result?;
        closed_browser?;
        Ok(stopped.map(|stopped| (active, stopped)))
    }

    /// The device woke up or changed its network: a lost connection is dialed
    /// at once, a silent one is asked whether it still works.
    fn check_connection(connection: &mut DesktopWorkspaceConnection) -> io::Result<()> {
        if let Some(client) = connection.client_mut() {
            client.wake().map_err(io::Error::other)?;
        }
        Ok(())
    }

    async fn watch_workspace(
        &mut self,
        workspaces: &DesktopWorkspaces,
        navigation: &mut DesktopNavigation,
        connection: &mut DesktopWorkspaceConnection,
        seed: WorkspaceViewSeed,
        state: &mut DriveState<'_>,
    ) -> io::Result<Option<WorkspaceStopped>> {
        let WorkspaceViewSeed {
            mut notice,
            mut update_failed,
            handoff: mut incoming_handoff,
            activity: mut initial_activity,
        } = seed;
        let DriveState {
            open,
            closing_shown,
            next_prompt,
            file_clipboard,
            presence_attachment,
            browser_updates,
            handoff,
            next_open,
            quiet: _,
            terminal_palette,
        } = state;
        let folder = connection.location();
        let mut machine_folders = MachineFolders::default();
        let mut document = None;
        let mut published_document: Option<Arc<CanvasDocument>> = None;
        let mut browser_traversal = super::browser_traversal::BrowserTraversal::default();
        let mut layout_writes = LayoutWrites::default();
        let mut layout_edits = LayoutEdits::default();
        let mut closing = Closing::default();
        let mut relation_writes = RelationWrites::default();
        let mut terminal_caption_writes = TerminalCaptionWrites::default();
        let mut published_status = None;
        let mut published_terminals = TerminalPanes::default();
        let mut terminals = TerminalViews::default();
        let mut terminal_startup_probe = terminal_startup_probe::TerminalStartupProbe::enabled();
        let mut stop_prompt: Option<StopQuestion> = None;
        let mut published_runtime_stop: Option<Arc<RuntimeStopControl>> = None;
        let mut update_prompt: Option<(
            Arc<RuntimeUpdateControl>,
            cate_desktop::DesktopBusyUpdate,
        )> = None;
        let mut published_runtime_update = None;
        let mut update_approved = false;
        let mut repository = RepositorySession::default();
        let mut worktree_lifecycle = WorktreeLifecycle::default();
        let git_ended = Arc::new(Notify::new());
        let mut github = GitHubAccount::default();
        let mut agent_spawn = AgentSpawn::default();
        let mut files = FilesPanels::new(workspaces.supports_native_pdf());
        let mut pending_file_mount: Option<super::terminal_file_link::PendingMount> = None;
        let mut pairing = None;
        // The last file asked of the canvas, and the handoff proof its
        // Files panel opens with.
        let mut canvas_file_open: Option<CanvasFileOpen> = None;
        let mut handoff_proof: Option<FileHandoff> = None;
        // A listed PDF a Files panel asked to preview.
        let mut pending_pdf: Option<(PanelId, Arc<cate_client::ListedDirectory>, FilePath)> = None;
        let mut published_files = FilesScreens::default();
        let mut browser = BrowserSession::default();
        let mut opened_browser_tabs = browser_tabs::BrowserOpenFocus::default();
        let mut published_browser = Arc::<BrowserData>::default();
        let mut browser_pages = browser_page::BrowserPages::default();
        let mut power = WorkspacePower::default();
        let mut published_power = Arc::new(PowerScreen::default());
        let mut machine = ShownMachine::default();
        let mut workspace_settings = WorkspaceSettingsOwner::default();
        let mut published_workspace_settings = Arc::new(WorkspaceSettingsScreen::default());
        let mut saved_passwords = SavedPasswordsOwner::default();
        let mut published_saved_passwords = Arc::new(SavedPasswordsScreen::default());
        let mut share = WorkspaceShare::default();
        let mut published_share = Arc::new(ShareScreen::default());
        let mut skills = SkillsOwner::default();
        let mut historical_usage = WorkspaceUsage::default();
        let mut published_skills = Arc::new(SkillsScreen::default());
        let mut published_warnings = WorkspaceWarnings::default();
        let mut presence = presence::WorkspacePresence::default();
        let mut published_presence = None;
        let mut review = ReviewSessions::default();
        let mut published_review = Arc::new(ReviewScreens::default());
        let mut published_repository = RepositoryScreen::default();
        let mut published_worktree_lifecycle = Arc::new(WorktreeLifecycleScreen::default());
        let mut published_github = Arc::clone(github.screen());
        let mut review_watch_due = false;
        let mut published_notice = None;
        let mut published_recovery = None;
        let mut published_connection_problem: Option<Box<cate_desktop::ConnectionProblem>> = None;
        let mut published_outage: Option<Box<cate_desktop::ConnectionOutage>> = None;
        let mut hints = workspaces.connection_hints().subscribe();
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
                        Box::pin(files.open_at(
                            client,
                            pending.panel,
                            pending.path,
                            pending.line,
                            &mut handoff_proof,
                            &mut self.editor_generation,
                        ))
                        .await;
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
                if let Some((panel, page, path)) = pending_pdf.take()
                    && let Some(attachment) = presence.screen().map(|screen| screen.attachment)
                    && let Some(observed) = connection.client().and_then(|client| {
                        files
                            .get_mut(&panel)?
                            .admit_listed_pdf(client, &page, &path)
                    })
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
                            // The workspace previews one PDF: it moves here.
                            if let Some(client) = connection.client_mut() {
                                for session in files.sessions_mut() {
                                    if session.pdf().is_some() {
                                        session.leave_editor(client);
                                    }
                                }
                            }
                            if let Some(session) = files.get_mut(&panel) {
                                session.show_pdf(generation, attachment, path);
                            }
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
            if let Some(question) = &mut stop_prompt
                && question.update()
            {
                question.request = next_request(next_prompt)?;
            }
            let runtime_stop = stop_available.then(|| match &stop_prompt {
                Some(question) => RuntimeStopControl::Confirm {
                    request: question.request,
                    work: Arc::clone(question.work()),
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
                let control = Arc::new(RuntimeUpdateControl::new(
                    next_prompt,
                    prompt.prompt(),
                    update_failed.take(),
                )?);
                update_prompt = Some((control, prompt));
            }
            let runtime_update = update_prompt.as_ref().map(|(control, _)| control);
            relation_writes.reconcile(connection.client_mut());
            terminal_caption_writes.reconcile(connection.client_mut());
            // An undo the runtime refuses changes nothing and says nothing.
            let _ = layout_writes.reconcile(connection.client_mut());
            closing.reconcile(connection.client_mut());
            layout_edits.reconcile(connection.client_mut());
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
                        Some(TrustState::Blocked) => BLOCKED_STATUS,
                        Some(TrustState::Stopped) => STOPPED_STATUS,
                        _ => CONNECTING_STATUS,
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
                .unwrap_or((CONNECTING_STATUS, None, WorkspaceWarnings::default()));
            let changed = document.as_deref() != projection;
            let window_docks = connection
                .client()
                .and_then(|client| client.session().core().projection())
                .map(|projection| Arc::clone(projection.window_docks()))
                .unwrap_or_default();
            if changed {
                document = projection.cloned().map(Arc::new);
            }
            repository.reconcile(connection.client());
            power.reconcile(connection.client_mut());
            workspace_settings.reconcile(connection.client_mut());
            saved_passwords.reconcile(connection.client_mut());
            share.reconcile(connection.client_mut());
            power.set_version(connection.client());
            if machine.reconcile(connection.client(), &git_ended) {
                power.set_machine(machine.known());
                if matches!(folder, DesktopWorkspace::Direct { .. })
                    && let Some(name) = machine.known().and_then(RuntimeMachine::name)
                    && let Ok(true) = workspaces.history().remember_computer(&folder, name).await
                {
                    let _ = self.refresh_history(workspaces).await;
                }
            }
            if let Some(message) = skills.reconcile(connection.client(), &git_ended) {
                notice = Some(message);
            }
            historical_usage.reconcile(connection.client_mut());
            if let Some(message) = agent_spawn.reconcile(connection.client_mut(), &terminals) {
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
            files.stage_editor_drafts(&folder, &self.drafts.borrow_and_update());
            review_watch_due &= repository.active();
            let (wanted, wanted_review, wanted_page, visible_browsers, wanted_pdf) = {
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
                        demand.browser_visible.clone(),
                        demand.pdf_input(&folder, attachment, files.pdf()).cloned(),
                    )
                } else {
                    (Vec::new(), Vec::new(), Vec::new(), BTreeSet::new(), None)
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
                    &visible_browsers,
                    wanted_pdf.as_ref(),
                    browser_updates.as_ref(),
                    !repository.pending() && !review_watch_due,
                    browser_focus,
                )
                .await;
            review.reconcile(
                connection.client_mut(),
                &wanted_review,
                warnings.allows_layout_edits(),
            );
            if let Some(client) = connection.client_mut() {
                files.reconcile(client);
                repository.reconcile_images(client);
                // One of them asks about the sign-in at a time.
                if !github.watched() {
                    repository.reconcile_pull_requests(client);
                } else if github.reconcile(client) && repository.active() {
                    repository.act(RepositoryAction::PullRequests(PullRequestsIntent::Refresh));
                }
                worktree_lifecycle.reconcile(client);
                if worktree_lifecycle.drive(client, &git_ended) {
                    repository.refresh_after_git();
                }
                if let Some(review) = worktree_lifecycle.take_review() {
                    repository.review_branch(review);
                }
                if worktree_lifecycle.watch(client, &git_ended) {
                    repository.refresh_checkouts();
                }
                repository.drive(client, worktree_lifecycle.working(), &git_ended);
                if admitted_epoch(client).is_some()
                    && client.session().files().attachment().is_some()
                    && let Some(proof) = incoming_handoff.take()
                {
                    canvas_file_open = Some(next_file_open(
                        canvas_file_open.as_ref(),
                        proof.path.clone(),
                        None,
                    ));
                    handoff_proof = Some(proof);
                }
                Box::pin(files.follow_document(
                    client,
                    &mut handoff_proof,
                    &mut self.editor_generation,
                ))
                .await;
                files.show_clipboard(&folder, file_clipboard);
                files.show_root(&folder);
                files.show_changes(client, &git_ended);
                if let Some(export) = files
                    .sessions_mut()
                    .find_map(|session| session.take_export(client))
                {
                    let started = self
                        .exports
                        .as_mut()
                        .ok_or_else(|| io::Error::other("document export directory unavailable"))
                        .and_then(|exports| exports.start(folder.clone(), export));
                    notice = started
                        .err()
                        .map(|error| format!("Could not open the local copy. {error}"));
                }
                let finished = browser_pages.take_finished_downloads();
                browser.saved_here(browser_pages.downloads(), finished);
                browser.reconcile(client);
                if let Some(result) = client.take_terminal_action_result() {
                    if let Some(probe) = &mut terminal_startup_probe {
                        probe.receive(&result);
                    }
                    // The terminal itself says that it did not start.
                    let launch_failed = terminals.launch_failed(client, &result);
                    if !launch_failed && let Err(failure) = result.result {
                        notice = Some(format!("The terminal did not answer ({failure:?})."));
                    }
                }
                // Input that did not arrive, a size or colors of a shell that
                // ended: nothing the person has to answer.
                while client.take_terminal_result().is_some() {}
                if let Some(palette) = terminal_palette {
                    terminals.set_launch_palette(palette.borrow().clone());
                }
                terminals.reconcile(client, &wanted);
                let skip: Vec<_> = agent_spawn.opening_panel().into_iter().collect();
                if let Some(error) = terminals.auto_start(client, &wanted, &skip) {
                    notice = Some(error);
                }
            } else {
                terminals = TerminalViews::default();
                browser = BrowserSession::default();
            }
            if let Some(probe) = &mut terminal_startup_probe {
                probe.observe(connection.client(), &wanted, terminals.panes());
            }
            let file_screens = files.screens();
            let browser_screen = Arc::clone(browser.data());
            opened_browser_tabs.reconcile(
                connection
                    .client()
                    .and_then(|client| client.session().core().projection()),
            );
            let file_attachment = connection.client().and_then(|client| {
                admitted_epoch(client)?;
                client.session().files().attachment()
            });
            let connection_problem = connection.connection_problem();
            let outage = connection.client().and_then(LocalReconnectSession::outage);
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
            // The card for a failed update says it; a dialog would cover it.
            if engine_recovery.is_none() {
                notice = notice.or(update_failed.take());
            } else if let Some(failure) = update_failed.take() {
                eprintln!("cate-desktop: {failure}");
            }
            let canvas_changed = changed
                || (document.is_some()
                    && published_document
                        .as_ref()
                        .is_some_and(|published| published.windows != window_docks))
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
                        .and_then(|document| document.file_attachment)
                        != file_attachment)
                || (document.is_some()
                    && published_document
                        .as_ref()
                        .and_then(|document| document.open_file.as_ref())
                        != canvas_file_open.as_ref());
            if canvas_changed
                || published_status != Some(status)
                || !Arc::ptr_eq(&published_terminals, terminals.panes())
                || &published_repository != repository.screen()
                || published_worktree_lifecycle.as_ref() != worktree_lifecycle.screen()
                || &published_github != github.screen()
                || *published_files != file_screens
                || !Arc::ptr_eq(&published_browser, &browser_screen)
                || published_power.as_ref() != power.screen()
                || published_workspace_settings.as_ref() != workspace_settings.screen()
                || published_saved_passwords.as_ref() != saved_passwords.screen()
                || published_share.as_ref() != share.screen()
                || published_skills.as_ref() != skills.screen()
                || published_runtime_stop.as_deref() != runtime_stop.as_ref()
                || published_runtime_update.as_ref() != runtime_update
                || published_warnings != warnings
                || published_presence.as_ref() != presence.screen()
                || published_review.as_ref() != review.screen()
                || published_notice != notice
                || published_recovery.as_deref() != engine_recovery
                || published_connection_problem.as_deref() != connection_problem.as_ref()
                || published_outage.as_deref() != outage.as_ref()
            {
                published_status = Some(status);
                if canvas_changed {
                    published_document = document.as_ref().map(|document| {
                        Arc::new(CanvasDocument {
                            document: Arc::clone(document),
                            windows: Arc::clone(&window_docks),
                            layout,
                            file_attachment,
                            open_file: canvas_file_open.clone(),
                            browser_opened: Arc::clone(opened_browser_tabs.settled()),
                            browser_traversal: Arc::clone(browser_traversal.controls()),
                        })
                    });
                }
                published_notice.clone_from(&notice);
                published_recovery = engine_recovery.cloned().map(Box::new);
                published_connection_problem = connection_problem.map(Box::new);
                published_outage = outage.map(Box::new);
                published_terminals = Arc::clone(terminals.panes());
                published_repository = repository.screen().clone();
                if published_worktree_lifecycle.as_ref() != worktree_lifecycle.screen() {
                    published_worktree_lifecycle = Arc::new(worktree_lifecycle.screen().clone());
                }
                published_github = Arc::clone(github.screen());
                if *published_files != file_screens {
                    published_files = Arc::new(file_screens);
                }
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
                if published_skills.as_ref() != skills.screen() {
                    published_skills = Arc::new(skills.screen().clone());
                }
                published_warnings = warnings;
                published_presence = presence.screen().cloned();
                if published_runtime_stop.as_deref() != runtime_stop.as_ref() {
                    published_runtime_stop = runtime_stop.map(Arc::new);
                }
                published_runtime_update = runtime_update.cloned();
                if published_review.as_ref() != review.screen() {
                    published_review = Arc::new(review.screen().clone());
                }
                self.show_with_activity(
                    Screen::Workspace {
                        folder: folder.clone(),
                        status,
                        engine_recovery: published_recovery.clone(),
                        connection_problem: published_connection_problem.clone(),
                        outage: published_outage.clone(),
                        document: published_document.clone(),
                        terminals: Arc::clone(&published_terminals),
                        review: Arc::clone(&published_review),
                        repository: published_repository.clone(),
                        worktree_lifecycle: Arc::clone(&published_worktree_lifecycle),
                        github: Arc::clone(&published_github),
                        files: Arc::clone(&published_files),
                        browser: published_browser.clone(),
                        power: Arc::clone(&published_power),
                        workspace_settings: Arc::clone(&published_workspace_settings),
                        saved_passwords: Arc::clone(&published_saved_passwords),
                        share: Arc::clone(&published_share),
                        skills: Arc::clone(&published_skills),
                        runtime_stop: published_runtime_stop.clone(),
                        runtime_update: published_runtime_update.clone(),
                        warnings: published_warnings,
                        presence: published_presence.clone(),
                    },
                    notice.clone(),
                    initial_activity.take(),
                );
            }
            self.reconcile_notification_feed(&folder, connection.client_mut());
            let mut machine_work = None;
            let mut paired = None::<Result<_, cate_desktop::DocumentTransportError>>;
            let incoming = if (repository.pending() || review_watch_due)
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
                    () = git_ended.notified() => {
                        if !watch {
                            repository.retry_interrupted_step();
                        }
                        continue;
                    }
                    Ok(()) = hints.changed() => {
                        if !watch {
                            repository.retry_interrupted_step();
                        }
                        Self::check_connection(connection)?;
                        continue;
                    }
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
                // An update has the connection to itself. What is due then
                // cannot be done, and would wake this loop without end, so
                // that the update never goes on.
                let connected = connection.client().is_some();
                let editor_retry = files.retry_deadline().filter(|_| connected);
                let power_retry = power
                    .retry_deadline()
                    .into_iter()
                    .chain(workspace_settings.retry_deadline())
                    .chain(if github.watched() {
                        github.deadline()
                    } else {
                        repository.pull_requests_deadline()
                    })
                    .min()
                    .filter(|_| connected);
                let address_suggestion_deadline =
                    browser.address_suggestion_deadline().filter(|_| connected);
                let terminal_find_retry = terminals.find_retry_deadline().filter(|_| connected);
                let agent_providers_retry = agent_spawn.retry_deadline().filter(|_| connected);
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
                    Ok(()) = hints.changed() => {
                        Self::check_connection(connection)?;
                        continue;
                    }
                    changed = self.demanded_canvas.changed() => {
                        // The window is gone with its canvas, while the app
                        // still holds a sender of the first window's requests.
                        // Left open, this would be ready without end and no
                        // other window would be served.
                        if changed.is_err() {
                            self.incoming.close();
                        }
                        continue;
                    }
                    event = browser_pages.wait() => {
                        let (current, current_pdf) = {
                            let demand = self.demanded_canvas.borrow();
                            let attachment = presence.screen().map(|screen| screen.attachment);
                            (demand.browser_inputs(&folder, attachment).filter(|_| files.pdf().is_none())
                                .cloned().collect::<Vec<_>>(), demand.pdf_input(&folder, attachment, files.pdf()).cloned())
                        };
                        browser_pages.service(event, connection, browser_updates.as_ref(), &current, current_pdf.as_ref()).await;
                        continue;
                    }
                    Ok(()) = self.presence_input.changed() => continue,
                    Ok(()) = self.drafts.changed() => continue,
                    (workspace, result) = Self::wait_for_export(&mut self.exports) => {
                        if workspace == folder
                            && let Err(error) = result
                        {
                            notice = Some(format!("Could not open the local copy. {error}"));
                        }
                        continue;
                    }
                    () = files.wait_for_preview_job() => continue,
                    () = git_ended.notified() => continue,
                    () = repository.wait_for_image_job() => continue,
                    work = machine_folders.finished() => {
                        machine_work = Some(work);
                        None
                    }
                    result = async {
                        match &mut pairing {
                            Some(pairing) => pairing.await,
                            None => std::future::pending().await,
                        }
                    } => {
                        paired = Some(result);
                        None
                    }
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
                    _ = refresh.tick(), if !wanted.is_empty() || !wanted_review.is_empty() || repository.active() || browser.download_save_active() || share.screen().open || power.screen().open || stop_prompt.is_some() => {
                        share.refresh();
                        if let Some(question) = &mut stop_prompt
                            && let Some(client) = connection.client()
                        {
                            question.refresh(client, &git_ended);
                        }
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
                                show_update(&self.updates, update_step(stage, update_approved));
                            }
                            SelectedWorkspaceProgress::UpdateFinished(result) => {
                                update_approved = false;
                                show_update(&self.updates, None);
                                if !matches!(result, Ok(None)) {
                                    update_failed = update_failure(result);
                                }
                            }
                            _ => {}
                        }
                        continue;
                    }
                }
            };
            // The machine folder dialog picked a folder: this workspace
            // leaves, then the machine's folder opens in the window.
            if let Some(work) = machine_work {
                let Some(picked) = self
                    .finish_machine_work(workspaces, &mut machine_folders, work)
                    .await
                else {
                    continue;
                };
                if let Some(client) = connection.client_mut()
                    && !files.leave_workspace(client).await
                {
                    continue;
                }
                *next_open = Some(NextOpen::Machine(Box::new(picked)));
                return Ok(None);
            }
            // Copied: the window waits for this while it draws, and requests
            // below wait for the window.
            let (wanted, reviewed) = {
                let demand = self.demanded_canvas.borrow();
                let shown = demand.folder.as_ref() == Some(&folder);
                let wanted = shown.then(|| demand.terminals.clone());
                (wanted.unwrap_or_default(), demand.review.clone())
            };
            let wanted = wanted.as_slice();
            files.stage_editor_drafts(&folder, &self.drafts.borrow_and_update());
            if let Some(result) = paired {
                pairing = None;
                let failure = result.as_ref().err().map(join_failure);
                self.updates.send_modify(|snapshot| {
                    snapshot.joining = false;
                    snapshot.join_error = failure;
                });
                let Ok(picked) = result else {
                    continue;
                };
                if picked == folder {
                    continue;
                }
                if let Some(client) = connection.client_mut()
                    && !files.leave_workspace(client).await
                {
                    let _ = self.refresh_history(workspaces).await;
                    continue;
                }
                *next_open = Some(NextOpen::Saved(picked));
                return Ok(None);
            }
            let incoming = match incoming {
                Some(request) if !matches!(request, Request::ReorderWorkspaces(_)) => {
                    let served =
                        Box::pin(self.serve_device(workspaces, request, &mut notice)).await;
                    if served.is_none() {
                        continue;
                    }
                    served
                }
                incoming => incoming,
            };
            match incoming {
                None => return Ok(None),
                Some(Request::SavedWorkspace(workspace, SavedWorkspaceAction::Open)) => {
                    if workspace == folder {
                        continue;
                    }
                    if let Some(client) = connection.client_mut()
                        && !files
                            .leave_workspace_flushing(client, Some((&mut self.drafts, &folder)))
                            .await
                    {
                        continue;
                    }
                    *next_open = Some(NextOpen::Saved(workspace));
                    return Ok(None);
                }
                Some(Request::ShowKeptWorkspace { workspace, shown }) => {
                    if shown.is_closed() {
                        continue;
                    }
                    if workspace == folder {
                        let _ = shown.send(true);
                        continue;
                    }
                    let Some(client) = connection
                        .client_mut()
                        .filter(|_| open.can_show(&workspace))
                    else {
                        let _ = shown.send(false);
                        continue;
                    };
                    let Some(selected) = open.take_live(&workspace, shown).await else {
                        continue;
                    };
                    // The current editor stays mounted while a kept
                    // connection may need to finish reconnecting. Drain its
                    // latest text only once a target can actually be shown.
                    if selected.shown.is_closed()
                        || !files
                            .leave_workspace_flushing(client, Some((&mut self.drafts, &folder)))
                            .await
                    {
                        let KeptSelection {
                            connection,
                            scope,
                            shown,
                            ..
                        } = *selected;
                        open.keep(connection, scope).await?;
                        let _ = shown.send(false);
                        continue;
                    }
                    *next_open = Some(NextOpen::Kept(workspace, selected));
                    return Ok(None);
                }
                Some(Request::CancelSshPrompt(prompt)) if machine_folders.preparing() => {
                    prompt.cancel()
                }
                Some(request) if Self::withdraws_open(&self.updates, Some(&request)) => {
                    if let Some(client) = connection.client_mut()
                        && !files.leave_workspace(client).await
                    {
                        if let Request::CancelSshPrompt(prompt) = request {
                            prompt.cancel();
                        }
                        continue;
                    }
                    return Ok(None);
                }
                Some(Request::AskRuntimeStop(requested))
                    if requested == folder && stop_available && stop_prompt.is_none() =>
                {
                    let current =
                        match Box::pin(connection.request_runtime_stop(navigation, WINDOW)).await {
                            // Nothing ends, so there is nothing to ask.
                            Ok(current) if current.work().is_empty() => {
                                if !files.can_leave_editor() {
                                    notice = Some(EDITOR_HOLDS_STOP.into());
                                    continue;
                                }
                                match Box::pin(connection.stop_without_work(current)).await {
                                    Ok(UpdateOutcome::Committed) => {
                                        notice = None;
                                        continue;
                                    }
                                    // Work started meanwhile.
                                    Ok(_) => {
                                        Box::pin(
                                            connection.request_runtime_stop(navigation, WINDOW),
                                        )
                                        .await
                                    }
                                    Err(error) => Err(error),
                                }
                            }
                            current => current,
                        };
                    match current {
                        Ok(displayed) => {
                            stop_prompt =
                                Some(StopQuestion::new(next_request(next_prompt)?, displayed));
                            notice = None;
                        }
                        Err(error) => {
                            notice = Some(format!("Could not stop the workspace. {error}"))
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
                        .is_some_and(|question| question.request == request) =>
                {
                    if approved && !files.can_leave_editor() {
                        notice = Some(EDITOR_HOLDS_STOP.into());
                        continue;
                    }
                    let Some(question) = stop_prompt.take() else {
                        continue;
                    };
                    let displayed = if approved {
                        match Box::pin(connection.request_runtime_stop(navigation, WINDOW)).await {
                            Ok(current) if !question.names(current.work()) => {
                                stop_prompt =
                                    Some(StopQuestion::new(next_request(next_prompt)?, current));
                                continue;
                            }
                            current => current,
                        }
                    } else {
                        Ok(question.displayed)
                    };
                    let answered = match displayed {
                        Ok(displayed) => {
                            Box::pin(connection.answer_runtime_stop(displayed, approved)).await
                        }
                        Err(error) => Err(error),
                    };
                    notice = match answered {
                        Ok(None | Some(UpdateOutcome::Committed)) => None,
                        Ok(Some(_)) => {
                            Some("The computer changed. Check its stop status again.".into())
                        }
                        Err(error) => Some(format!("Could not confirm the stop. {error}")),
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
                        notice = Some("Finish the open editor action before updating Cate.".into());
                        continue;
                    }
                    let (_, displayed) = update_prompt.take().expect("displayed runtime update");
                    notice =
                        match connection.answer_busy_update(workspaces.host(), displayed, approved)
                        {
                            Ok(()) => {
                                if approved {
                                    update_approved = true;
                                    show_update(&self.updates, Some(RuntimeUpdateStep::Updating));
                                }
                                None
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
                    saved_passwords.runtime_is_here(matches!(
                        connection,
                        DesktopWorkspaceConnection::Local(_)
                    ));
                    saved_passwords.act(connection.client_mut(), intent);
                }
                Some(Request::Share {
                    folder: requested,
                    intent,
                }) if requested == folder => {
                    share.act(connection.client_mut(), intent);
                }
                Some(Request::Skills {
                    folder: requested,
                    intent,
                }) if requested == folder => {
                    skills.act(connection.client(), intent, &git_ended);
                }
                Some(Request::HistoricalUsage {
                    folder: requested,
                    intent,
                }) if requested == folder => {
                    historical_usage.act(connection.client_mut(), intent);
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
                Some(Request::SendNote {
                    folder: requested,
                    agent,
                    text,
                }) if requested == folder => {
                    let sent = match connection.client_mut() {
                        Some(client) => client.send_agent_prompt(&agent, text).await,
                        None => false,
                    };
                    if !sent {
                        notice = Some("Could not send the note to the agent".into());
                    }
                }
                Some(Request::ReviewWithAgent {
                    folder: requested,
                    epoch,
                    provider,
                    scope,
                    operation,
                }) if requested == folder => {
                    if let Some(client) = connection.client_mut() {
                        notice = match client.agent_review_prompt(&scope).await {
                            Ok(prompt) => agent_spawn
                                .pick_review(client, epoch, provider, prompt, *operation)
                                .err(),
                            Err(refused) => Some(refused),
                        };
                    }
                }
                Some(Request::PreviewContext {
                    folder: requested,
                    epoch,
                    panel,
                    operation,
                }) if requested == folder => {
                    if let Some(client) = connection.client_mut() {
                        notice = super::layout_session::preview_context(
                            client, &epoch, panel, *operation,
                        )
                        .await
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
                Some(Request::Review {
                    folder: requested,
                    panel,
                    action,
                }) if requested == folder && reviewed.contains(&panel) => {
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
                Some(Request::RelationContextMode {
                    folder: requested,
                    epoch,
                    panel,
                    mode,
                }) if requested == folder => {
                    if let Some(client) = connection.client_mut() {
                        super::relation_session::submit_context_mode(client, &epoch, panel, mode);
                    }
                }
                Some(Request::RenameTerminalCaption {
                    folder: requested,
                    change,
                    reply,
                }) if requested == folder => {
                    terminal_caption_writes.submit(connection.client_mut(), *change, reply);
                }
                Some(Request::NoticeSeen(seen)) => {
                    if notice.as_ref() == Some(&seen) {
                        notice = None;
                    }
                    self.updates.send_if_modified(|snapshot| {
                        let shown = snapshot.notice.as_ref() == Some(&seen);
                        if shown {
                            snapshot.notice = None;
                        }
                        shown
                    });
                }
                Some(Request::LayoutHistory {
                    folder: requested,
                    epoch,
                    direction,
                }) if requested == folder => {
                    let _ = layout_writes.submit(connection.client_mut(), epoch, direction);
                }
                Some(Request::EditCanvasGeometry {
                    folder: requested,
                    change,
                }) if requested == folder => {
                    notice = layout_edits
                        .track(change_canvas_geometry(connection.client_mut(), *change));
                }
                Some(Request::ResizeSharedBorder {
                    folder: requested,
                    change,
                }) if requested == folder => {
                    notice =
                        layout_edits.track(change_shared_border(connection.client_mut(), *change));
                }
                Some(Request::PrepareClose {
                    folder: requested,
                    epoch,
                    panels,
                    reply,
                }) if requested == folder => {
                    let prepared =
                        Closing::prepare(connection.client_mut(), &mut files, &epoch, panels).await;
                    let _ = reply.send(prepared);
                }
                Some(Request::ClosePanels {
                    folder: requested,
                    epoch,
                    batch,
                    reply,
                }) if requested == folder => {
                    closing
                        .submit(connection.client_mut(), &mut files, &epoch, batch, reply)
                        .await;
                }
                Some(Request::DockLayout {
                    folder: requested,
                    epoch,
                    operation,
                }) if requested == folder => {
                    notice =
                        layout_edits.track(edit_dock(connection.client_mut(), &epoch, *operation));
                }
                Some(Request::CreateConnectedSurface {
                    folder: requested,
                    epoch,
                    create,
                    relation,
                }) if requested == folder => {
                    notice =
                        layout_edits.track(edit_dock(connection.client_mut(), &epoch, *create));
                    if notice.is_none() {
                        notice = layout_edits
                            .track(connect_new_surface(connection.client_mut(), *relation));
                    }
                }
                Some(Request::ArrangeCanvas {
                    folder: requested,
                    request,
                }) if requested == folder => {
                    notice = layout_edits.track(arrange_canvas(connection.client_mut(), *request));
                }
                Some(Request::EditItems {
                    folder: requested,
                    epoch,
                    operations,
                }) if requested == folder => {
                    let client = connection.client_mut();
                    notice = layout_edits.track(edit_items(client, &epoch, operations));
                }
                Some(Request::ReviewLayout {
                    folder: requested,
                    operations,
                }) if requested == folder => {
                    if review.screen().layout_editable
                        && let Some(client) = connection.client_mut()
                    {
                        let known = client.session().core().projection();
                        let is_review = |id: &PanelId| {
                            known
                                .and_then(|known| known.confirmed().document.panels.get(id))
                                .is_some_and(|panel| panel.kind == PanelKind::Review)
                        };
                        let valid = operations.iter().all(|operation| match operation {
                            cate_model::Operation::CreatePanel { panel, .. } => {
                                panel.kind == PanelKind::Review
                            }
                            cate_model::Operation::ReplacePanel { id, panel } => {
                                panel.kind == PanelKind::Review && is_review(id)
                            }
                            cate_model::Operation::RemovePanel { id }
                            | cate_model::Operation::SetPanelWorktree { id, .. }
                            | cate_model::Operation::SetReviewSource { id, .. } => is_review(id),
                            _ => false,
                        });
                        if valid {
                            notice = layout_edits.track(
                                client
                                    .submit(cate_model::Batch {
                                        operations,
                                        discard: Default::default(),
                                    })
                                    .map_err(|_| "The Review panel change could not be queued."),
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
                    let result = match source {
                        Some(BrowserPageSource::Markdown { editor, link }) => {
                            open_markdown_in_browser(
                                &mut files, client, &epoch, editor, &link, *operation,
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
                        Some(BrowserPageSource::Opened(id)) => {
                            if let cate_model::Operation::EditBrowser {
                                id: panel,
                                operation: cate_model::BrowserTabOperation::Open { url: Some(url) },
                            } = operation.as_ref()
                            {
                                browser_pages.expect(connection, panel, url, id);
                            }
                            super::layout_session::edit_browser_panel(
                                connection.client_mut(),
                                &epoch,
                                *operation,
                            )
                            .map(Some)
                        }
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
                        Ok(Some(edit)) => layout_edits.track(Ok(edit)),
                        Ok(_) => None,
                        Err(error) => Some(error),
                    };
                }
                Some(Request::BrowserZoom {
                    folder: requested,
                    epoch,
                    panel,
                    change,
                }) if requested == folder => {
                    notice = match super::layout_session::zoom_browser_page(
                        connection.client_mut(),
                        &epoch,
                        panel,
                        change,
                    ) {
                        Ok(Some(edit)) => layout_edits.track(Ok(edit)),
                        Ok(None) => None,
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
                        files.pdf(),
                        &demand,
                    );
                    browser_pages.scroll(connection, current, demand, x, y, delta_x, delta_y);
                }
                Some(Request::BrowserPageMouse {
                    folder: requested,
                    demand,
                    event,
                }) if requested == folder => {
                    let latest = self.demanded_canvas.borrow();
                    let current = latest.active_browser_input(
                        &folder,
                        presence.screen().map(|screen| screen.attachment),
                        files.pdf(),
                        &demand,
                    );
                    browser_pages.mouse(connection, current, demand, event);
                }
                Some(Request::BrowserPageAnswer {
                    folder: requested,
                    demand,
                    id,
                    picked,
                }) if requested == folder => {
                    browser_pages.answer(demand, id, picked);
                }
                Some(Request::BrowserSubmitted {
                    folder: requested,
                    login,
                }) if requested == folder => {
                    browser_pages
                        .submitted(connection, login, browser_updates.as_ref())
                        .await;
                }
                Some(Request::BrowserSaveAnswer {
                    folder: requested,
                    sequence,
                    answer,
                }) if requested == folder => {
                    browser_pages
                        .answer_save(connection, sequence, answer)
                        .await;
                }
                Some(Request::BrowserLoginField {
                    folder: requested,
                    demand,
                    field,
                }) if requested == folder => {
                    let current = self
                        .demanded_canvas
                        .borrow()
                        .active_browser_input(
                            &folder,
                            presence.screen().map(|screen| screen.attachment),
                            files.pdf(),
                            &demand,
                        )
                        .cloned();
                    browser_pages
                        .login_field(
                            connection,
                            current.as_ref(),
                            demand,
                            field,
                            browser_updates.as_ref(),
                        )
                        .await;
                }
                Some(Request::BrowserAutofill {
                    folder: requested,
                    demand,
                    asked,
                    login,
                }) if requested == folder => {
                    let current = self
                        .demanded_canvas
                        .borrow()
                        .active_browser_input(
                            &folder,
                            presence.screen().map(|screen| screen.attachment),
                            files.pdf(),
                            &demand,
                        )
                        .cloned();
                    browser_pages
                        .autofill(connection, current.as_ref(), demand, asked, login)
                        .await;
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
                        files.pdf(),
                        &demand,
                    );
                    browser_pages.key(connection, current, demand, key, focus);
                }
                Some(Request::BrowserPageReload {
                    folder: requested,
                    demand,
                    step,
                }) if requested == folder => {
                    let latest = self.demanded_canvas.borrow();
                    let current = latest.active_browser_input(
                        &folder,
                        presence.screen().map(|screen| screen.attachment),
                        files.pdf(),
                        &demand,
                    );
                    if files.pdf().is_none() {
                        browser_pages.reload(connection, current, demand, step);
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
                        files.pdf(),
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
                    if let Some(client) = connection.client_mut()
                        && !files.leave_workspace(client).await
                    {
                        continue;
                    }
                    *next_open = Some(NextOpen::Folder(DesktopWorkspace::Local(path)));
                    return Ok(None);
                }
                // Pair while the current workspace stays usable. Only a
                // confirmed pairing can switch this window to the new one.
                Some(Request::JoinWorkspace(code)) => {
                    if pairing.is_some() {
                        continue;
                    }
                    let Some(invitation) = self.read_join_code(&code) else {
                        continue;
                    };
                    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
                    pairing = Some(Box::pin(workspaces.pair_direct(invitation, deadline)));
                }
                Some(Request::OpenMachineFolder(target)) => {
                    self.open_machine_folder(workspaces, &mut machine_folders, target)
                }
                Some(Request::MachineFolder(generation, action)) => {
                    self.machine_folder_action(workspaces, &mut machine_folders, generation, action)
                }
                Some(Request::CloseMachineFolder) => {
                    self.close_machine_folder(&mut machine_folders)
                }
                Some(Request::RetryConnection(requested)) if requested == folder => {
                    if let DesktopWorkspaceConnection::Local(workspace) = connection {
                        if let Err(error) = workspace.retry_connection(workspaces.host()) {
                            notice = Some(format!("Could not retry the workspace. {error}"));
                        }
                    } else if let Some(client) = connection.client_mut()
                        && (client.connection_problem().is_some() || client.outage().is_some())
                    {
                        client.retry().map_err(io::Error::other)?;
                    }
                }
                // The sidebar edits the list while a workspace is shown.
                Some(Request::AskLeaving {
                    workspaces: wanted,
                    answer,
                }) => {
                    let shown = connection.client_mut().map(|client| (&folder, client));
                    open.answer_leaving(shown, wanted, answer).await;
                }
                Some(Request::Running { workspace, intent }) => {
                    self.serve_running(workspaces, None, workspace, intent);
                }
                Some(Request::CloseWorkspaces {
                    closing,
                    next,
                    remove,
                }) => {
                    let closes = closing.contains(&folder);
                    if closes
                        && let Some(client) = connection.client_mut()
                        && !files.leave_workspace(client).await
                    {
                        continue;
                    }
                    notice = self
                        .close_workspaces(workspaces, open, &closing, remove)
                        .await;
                    if closes && notice.is_none() {
                        *closing_shown = true;
                        *next_open = next.map(NextOpen::Saved);
                        return Ok(None);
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
                        if let Some(client) = connection.client_mut()
                            && !files.leave_workspace(client).await
                        {
                            continue;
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
                        });
                        if let Err(error) =
                            Box::pin(workspace.recover_engine(workspaces.host(), &prompt)).await
                        {
                            notice = Some(format!(
                                "Engine recovery could not reopen the workspace. {error}"
                            ));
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
                                terminals.input(client, wanted, &panel, &cursor, input)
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
                        terminals.input(client, wanted, &panel, &cursor, input);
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
                    epoch,
                    terminal,
                    size,
                }) => {
                    if let Some(client) = connection.client_mut() {
                        terminals.fit(client, panel, TerminalFit::new(epoch, terminal, size));
                    }
                }
                Some(Request::Repository {
                    folder: requested,
                    intent,
                }) if folder == requested => match intent {
                    // An overlay over the canvas: the views under it stay.
                    RepositoryIntent::Open => repository.open(),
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
                        // The file opens in a canvas Files panel, bound to
                        // the document worktree of a linked checkout.
                        let worktree = match &checkout {
                            None => None,
                            Some(checkout) => {
                                let inventory = client.repository_worktrees().await.ok();
                                let worktree = inventory
                                    .zip(client.session().core().projection())
                                    .and_then(|(inventory, projection)| {
                                        super::terminal_file_link::document_worktree(
                                            &projection.confirmed().document,
                                            &inventory,
                                            &checkout.registration,
                                        )
                                    });
                                if worktree.is_none() {
                                    notice = Some(
                                        "Could not open the file. Its checkout is not a workspace worktree."
                                            .into(),
                                    );
                                    continue;
                                }
                                worktree
                            }
                        };
                        canvas_file_open = Some(next_file_open(
                            canvas_file_open.as_ref(),
                            action.path,
                            worktree,
                        ));
                        repository.close();
                    }
                    RepositoryIntent::Action(action) => repository.act(action),
                },
                Some(Request::WorktreeLifecycle {
                    folder: requested,
                    intent,
                }) if folder == requested => worktree_lifecycle.act(intent),
                Some(Request::GitHubAccount {
                    folder: requested,
                    intent,
                }) if folder == requested => github.act(intent),
                Some(Request::ImportCanvasDrop {
                    folder: requested,
                    canvas,
                    mut paths,
                    opened,
                }) if requested == folder => {
                    let Some(client) = connection.client_mut() else {
                        continue;
                    };
                    // Quitting would cut the copy off: ask first.
                    let _copying = self.quit_blockers.hold("Copying dropped files");
                    let targets_current_canvas = published_document.as_ref().is_some_and(|shown| {
                        Arc::ptr_eq(&canvas, shown)
                            && canvas.file_attachment.is_some()
                            && canvas.file_attachment == client.session().files().attachment()
                    });
                    if !targets_current_canvas {
                        continue;
                    }
                    // Like legacy, the workspace's own files open on the
                    // canvas as they are; others are copied first.
                    let mut open = Vec::new();
                    if let DesktopWorkspace::Local(root) = &folder
                        && paths.len() <= super::file_drop::MAX_DROP_FILES
                    {
                        let mut copy = Vec::new();
                        for path in paths {
                            match super::file_drop::workspace_file(root.clone(), path.clone()).await
                            {
                                Some(own) => open.push(own),
                                None => copy.push(path),
                            }
                        }
                        paths = copy;
                    }
                    let (imported, failed) = Box::pin(super::files_session::import_dropped(
                        client,
                        FilePath::Utf8(DEFAULT_DROP_PARENT.into()),
                        None,
                        paths,
                    ))
                    .await;
                    open.extend(imported);
                    if failed.is_some() {
                        notice = failed;
                    }
                    let _ = opened.send(open);
                }
                Some(Request::CanvasFiles {
                    folder: requested,
                    panel,
                    intent,
                }) if requested == folder => {
                    let Some(client) = connection.client_mut() else {
                        continue;
                    };
                    let Some(session) = files.get_mut(&panel) else {
                        continue;
                    };
                    match intent {
                        // The panel opens a fresh session on its own file.
                        #[cfg(test)]
                        FilesIntent::Close => {
                            files.close(client, &panel);
                        }
                        FilesIntent::Browse => {
                            session.leave_editor(client);
                        }
                        FilesIntent::Action(FilesAction::PreviewListedPdf { page, path }) => {
                            pending_pdf = Some((panel, page, path));
                        }
                        FilesIntent::Editor(id, EditorAction::RenderDiagram { scope, block }) => {
                            Box::pin(session.render_markdown_diagram(
                                workspaces, connection, id, &scope, block,
                            ))
                            .await;
                        }
                        FilesIntent::Action(FilesAction::CreateEntry {
                            kind,
                            request,
                            page,
                        }) => {
                            Box::pin(session.create_entry(client, kind, request, &page)).await;
                        }
                        FilesIntent::Action(FilesAction::RenameEntry {
                            kind,
                            request,
                            page,
                        }) => {
                            Box::pin(session.rename_entry(client, kind, request, &page)).await;
                        }
                        FilesIntent::Action(FilesAction::MoveEntry {
                            kind,
                            request,
                            page,
                        }) => {
                            Box::pin(session.move_entry(client, kind, request, &page)).await;
                        }
                        FilesIntent::Action(FilesAction::RemoveEntry {
                            kind,
                            request,
                            page,
                        }) => {
                            Box::pin(session.remove_entry(client, kind, request, &page)).await;
                        }
                        FilesIntent::Action(FilesAction::CopyFiles {
                            parent,
                            names,
                            page,
                            others,
                        }) => {
                            Box::pin(session.copy_files(
                                client,
                                &folder,
                                &parent,
                                names,
                                &page,
                                file_clipboard,
                            ))
                            .await;
                            file_clipboard.include(others);
                        }
                        FilesIntent::Action(FilesAction::CaptureDrag {
                            parent,
                            names,
                            page,
                            transfer,
                        }) => {
                            Box::pin(
                                session
                                    .capture_drag(client, &folder, &parent, names, &page, transfer),
                            )
                            .await;
                        }
                        FilesIntent::Action(FilesAction::CopyDrop {
                            parent,
                            page,
                            transfer,
                            copy_here,
                        }) => {
                            let _copying = self.quit_blockers.hold("Copying dropped files");
                            if let Some(failed) =
                                Box::pin(session.copy_dropped(
                                    client, &folder, parent, &page, transfer, copy_here,
                                ))
                                .await
                            {
                                notice = Some(failed);
                            }
                        }
                        FilesIntent::Action(FilesAction::PasteFile {
                            parent,
                            page,
                            revision,
                        }) => {
                            let _copying = self.quit_blockers.hold("Copying files");
                            if let Some(failed) = Box::pin(session.paste_files(
                                client,
                                &folder,
                                parent,
                                &page,
                                revision,
                                file_clipboard,
                            ))
                            .await
                            {
                                notice = Some(failed);
                            }
                        }
                        FilesIntent::Action(FilesAction::ImportDropped {
                            parent,
                            page,
                            paths,
                        }) => {
                            // Quitting would cut the copy off: ask first.
                            let _copying = self.quit_blockers.hold("Copying dropped files");
                            if let Some(failed) =
                                Box::pin(session.import_dropped_files(client, parent, &page, paths))
                                    .await
                            {
                                notice = Some(failed);
                            }
                        }
                        FilesIntent::Action(action) => {
                            session.browse_action(client, action, &mut self.editor_generation);
                            match files.remember_editor_file(client, &panel) {
                                Ok(Some(edit)) => {
                                    layout_edits.track(Ok(edit));
                                }
                                Ok(None) => {}
                                Err(error) => {
                                    notice =
                                        Some(format!("The Editor file could not be kept. {error}"));
                                }
                            }
                        }
                        FilesIntent::Editor(id, EditorAction::ServePage(reply)) => {
                            Box::pin(session.serve_page(client, id, reply)).await;
                        }
                        FilesIntent::Editor(id, action) => {
                            session.editor_action(client, id, action, &mut self.editor_generation)
                        }
                    }
                }
                Some(Request::Browser {
                    folder: requested,
                    intent,
                }) if folder == requested => {
                    if let Some(client) = connection.client_mut() {
                        match intent {
                            BrowserIntent::SuggestAddress {
                                epoch,
                                query,
                                reply,
                            } => {
                                browser.suggest_address(client, epoch, query, reply);
                            }
                            BrowserIntent::ToggleBookmark(target) => {
                                browser.toggle_bookmark(client, target);
                            }
                            BrowserIntent::ShowHistory(query) => {
                                browser.show_history(client, query)
                            }
                            BrowserIntent::ChangeHistory(change) => {
                                browser.change_history(client, change);
                            }
                            BrowserIntent::Download(DownloadAction::CancelLocal(key)) => {
                                browser_pages.cancel_download(key);
                            }
                            BrowserIntent::Download(action) => browser.download(client, action),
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
        // The computers' lists keep the order of their rows.
        let ids: std::collections::HashMap<_, _> = workspaces
            .computers()
            .sidebar("")
            .into_iter()
            .flat_map(|one| one.workspaces)
            .map(|(workspace, row)| (workspace, row.id))
            .collect();
        let listed: Vec<String> = order
            .iter()
            .filter_map(|workspace| ids.get(workspace).cloned())
            .collect();
        if !listed.is_empty() {
            workspaces
                .computers()
                .edit(|list| list.reorder(&listed))
                .await?;
        }
        // The history has its own set of rows: they take the new order among
        // themselves, the others stay where they are.
        let stored = workspaces.history().list().await?.sidebar;
        let mut moved = order.iter().filter(|workspace| stored.contains(workspace));
        let reordered: Vec<_> = stored
            .iter()
            .map(|workspace| {
                if order.contains(workspace) {
                    moved.next().unwrap_or(workspace).clone()
                } else {
                    workspace.clone()
                }
            })
            .collect();
        workspaces.history().reorder(&reordered).await.map(|_| ())
    }

    /// The invitation a Join Workspace code names; why it does not read
    /// goes to the inline field.
    fn read_join_code(&self, code: &str) -> Option<cate_protocol::pairing::DirectInvitation> {
        let read = cate_desktop::parse_direct_invitation(code.trim());
        let failure = read
            .as_ref()
            .err()
            .map(|error| Arc::from(error.to_string()));
        self.updates.send_modify(|snapshot| {
            snapshot.joining = failure.is_none();
            snapshot.join_error = failure;
        });
        read.ok()
    }

    /// Does what every screen allows: changes of this device's settings and
    /// of the workspace list. A failure becomes the `notice`; any other
    /// request comes back.
    async fn serve_device(
        &self,
        workspaces: &DesktopWorkspaces,
        request: Request,
        notice: &mut Option<String>,
    ) -> Option<Request> {
        let failure = match request {
            Request::ToggleCanvasSnapping => self.toggle_canvas_snapping(workspaces).await,
            Request::SetCanvasGridStyle(style) => {
                self.set_canvas_grid_style(workspaces, style).await
            }
            Request::SetCanvasWallpaper(wallpaper) => {
                self.set_canvas_wallpaper(workspaces, wallpaper).await
            }
            Request::ToggleWarnBeforeQuit => self.toggle_warn_before_quit(workspaces).await,
            Request::SaveAppearance(appearance) => {
                self.save_appearance(workspaces, appearance).await
            }
            Request::SaveShortcuts(shortcuts) => self.save_shortcuts(workspaces, shortcuts).await,
            Request::SaveTerminalPreferences(terminal) => {
                self.save_terminal_preferences(workspaces, terminal).await
            }
            Request::SaveBrowserPreferences(browser) => {
                self.save_browser_preferences(workspaces, browser).await
            }
            Request::SaveEditorPreferences(editor) => {
                self.save_editor_preferences(workspaces, editor).await
            }
            Request::SaveUiState(state) => self.save_ui_state(workspaces, state).await,
            Request::ChangeNotificationPreference(change) => {
                match workspaces.change_notification_preference(change).await {
                    Ok(settings) => {
                        self.updates.send_modify(|snapshot| {
                            snapshot.notification_settings = Some(settings)
                        });
                        None
                    }
                    Err(error) => Some(format!("Could not save notification settings. {error}")),
                }
            }
            Request::ForgetMachine(target) => self.forget_machine(workspaces, &target).await,
            Request::RenameWorkspace(workspace, name) => {
                self.rename_workspace(workspaces, &workspace, &name).await
            }
            Request::WakeComputer(key) => {
                workspaces.computers().wake(&key);
                None
            }
            Request::ReorderWorkspaces(order) => Self::reorder_history(workspaces, &order)
                .await
                .and(self.refresh_history(workspaces).await)
                .err()
                .map(|error| error.to_string()),
            Request::SavedWorkspace(workspace, SavedWorkspaceAction::Forget) => {
                let forgotten = workspaces.forget_closed(&workspace).await;
                match (forgotten, self.refresh_history(workspaces).await) {
                    (Ok(true), Ok(())) => None,
                    (Ok(false), Ok(())) => Some("The saved workspace list changed.".into()),
                    (Err(error), _) | (_, Err(error)) => Some(error.to_string()),
                }
            }
            request => return Some(request),
        };
        if failure.is_some() {
            *notice = failure;
        }
        None
    }

    /// Renames it on its computer, for everyone; here when no computer lists
    /// it.
    async fn rename_workspace(
        &self,
        workspaces: &DesktopWorkspaces,
        workspace: &DesktopWorkspace,
        name: &str,
    ) -> Option<String> {
        let listed = self.listed_id(workspaces, workspace);
        let renamed = match listed {
            // A blank name is not one.
            Some(_) if name.is_empty() => return None,
            Some((id, shown)) => workspaces
                .computers()
                .rename(&id, name)
                .await
                .map_err(|error| format!("Could not rename {shown}. {error}")),
            None => workspaces
                .history()
                .rename(workspace, name)
                .await
                .map_err(|error| error.to_string()),
        };
        let refreshed = self.refresh_history(workspaces).await;
        renamed
            .and(refreshed.map_err(|error| error.to_string()))
            .err()
    }

    async fn remove_workspaces(
        &self,
        workspaces: &DesktopWorkspaces,
        removing: &[DesktopWorkspace],
    ) -> Option<String> {
        let mut failure = None;
        for workspace in removing {
            let forgotten = match self.listed_id(workspaces, workspace) {
                Some((id, name)) => match workspaces.computers().remove(&id).await {
                    Ok(()) => workspaces.forget_removed(workspace).await,
                    Err(error) => {
                        failure = Some(format!("Could not remove {name}. {error}"));
                        continue;
                    }
                },
                None => workspaces.forget_closed(workspace).await,
            };
            if let Err(error) = forgotten {
                failure = Some(error.to_string());
            }
        }
        let refreshed = self.refresh_history(workspaces).await;
        failure.or_else(|| refreshed.err().map(|error| error.to_string()))
    }

    /// The id and name of a workspace a computer lists.
    fn listed_id(
        &self,
        workspaces: &DesktopWorkspaces,
        workspace: &DesktopWorkspace,
    ) -> Option<(String, String)> {
        workspaces
            .computers()
            .sidebar(&own_device(workspaces))
            .into_iter()
            .flat_map(|one| one.workspaces)
            .find(|(listed, _)| listed == workspace)
            .map(|(_, row)| (row.id, row.name))
    }

    async fn forget_machine(
        &self,
        workspaces: &DesktopWorkspaces,
        target: &SshTarget,
    ) -> Option<String> {
        let forgotten = async { workspaces.ssh_machines().await?.forget(target).await }.await;
        forgotten
            .and(self.refresh_history(workspaces).await)
            .err()
            .map(|error| format!("Could not remove the SSH computer. {error}"))
    }

    async fn refresh_history(&self, workspaces: &DesktopWorkspaces) -> io::Result<()> {
        let history = workspaces.history().list().await?;
        let listed = history.sidebar;
        let recent = history.recent;
        let names = workspaces.history().names().await?;
        let computers = workspaces.history().computers().await?;
        let machines = workspaces
            .ssh_machines()
            .await?
            .list()
            .await?
            .into_iter()
            .map(|saved| saved.target)
            .collect();
        let mut history = WorkspaceHistory {
            listed: Vec::new(),
            stored: listed,
            recent,
            names,
            computers,
            machines,
            sidebar: workspaces.computers().sidebar(&own_device(workspaces)),
        };
        history.relist();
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

    async fn set_canvas_grid_style(
        &self,
        workspaces: &DesktopWorkspaces,
        style: cate_desktop::CanvasGridStyle,
    ) -> Option<String> {
        match workspaces.set_canvas_grid_style(style).await {
            Ok(()) => {
                self.updates
                    .send_modify(|snapshot| snapshot.canvas_grid_style = style);
                None
            }
            Err(error) => Some(format!("Could not save Canvas grid style. {error}")),
        }
    }

    async fn set_canvas_wallpaper(
        &self,
        workspaces: &DesktopWorkspaces,
        wallpaper: Option<cate_desktop::CanvasWallpaper>,
    ) -> Option<String> {
        match workspaces.set_canvas_wallpaper(wallpaper).await {
            Ok(wallpaper) => {
                self.updates
                    .send_modify(|snapshot| snapshot.canvas_wallpaper = wallpaper);
                None
            }
            Err(error) => Some(format!("Could not set the canvas wallpaper. {error}")),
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

    async fn save_browser_preferences(
        &self,
        workspaces: &DesktopWorkspaces,
        browser: cate_desktop::BrowserPreferences,
    ) -> Option<String> {
        match workspaces.save_browser_preferences(browser.clone()).await {
            Ok(()) => {
                self.updates
                    .send_modify(|snapshot| snapshot.browser_preferences = Some(browser));
                None
            }
            Err(error) => Some(format!("Could not save Browser settings. {error}")),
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
            let Some((Some((_, epoch)), agent_ready, observation, warnings)) =
                current.filter(|_| enabled)
            else {
                return snapshot.notification_feed.take().is_some() || activity_changed;
            };
            if let Some(feed) = &mut snapshot.notification_feed
                && feed.folder == *folder
                && feed.epoch == epoch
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
                epoch,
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

    fn set_opening_connected(&self, connected: bool) {
        self.updates.send_if_modified(|snapshot| {
            std::mem::replace(&mut snapshot.opening_connected, connected) != connected
        });
    }

    fn show(&self, screen: Screen, notice: Option<String>) {
        self.show_with_activity(screen, notice, None);
    }

    fn show_with_activity(
        &self,
        screen: Screen,
        notice: Option<String>,
        activity: Option<Arc<cate_desktop::AgentNotificationSnapshot>>,
    ) {
        self.updates.send_if_modified(|snapshot| {
            if snapshot.screen == screen && snapshot.notice == notice {
                return false;
            }
            if !matches!((&snapshot.screen, &screen),
                (Screen::Workspace { folder: old, .. }, Screen::Workspace { folder, .. }) if old == folder
            ) {
                snapshot.historical_usage = Arc::default();
                snapshot.agents = Arc::default();
                snapshot.agent_activity = activity;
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

/// The next ask for the canvas to open `path` in a Files panel.
fn next_file_open(
    previous: Option<&CanvasFileOpen>,
    path: FilePath,
    worktree: Option<cate_model::WorktreeId>,
) -> CanvasFileOpen {
    CanvasFileOpen {
        request: previous.map_or(1, |open| open.request.wrapping_add(1)),
        path,
        worktree,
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
        return Err("The computer did not return an absolute worktree path.");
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

/// A Markdown web link opens a Browser panel beside the Files panel.
fn open_markdown_in_browser(
    files: &mut FilesPanels,
    client: Option<&mut LocalReconnectSession>,
    epoch: &EpochId,
    editor: u64,
    link: &MarkdownWebLink,
    operation: cate_model::Operation,
) -> Result<Option<cate_client::LocalEditId>, String> {
    let Some(client) = client else {
        return Ok(None);
    };
    if !files
        .with_editor(editor)
        .is_some_and(|files| files.admits_markdown_link(client, editor, &link.scope, &link.text))
        || super::browser_tabs::web_url(link.address.as_str()).as_ref() != Some(&link.address)
        || !super::browser_session::opens_address(link.address.as_str(), &operation)
    {
        return Ok(None);
    }
    super::layout_session::edit_browser_panel(Some(client), epoch, operation).map(Some)
}

/// This device's id, as computers name it among a workspace's devices.
fn own_device(workspaces: &DesktopWorkspaces) -> String {
    cate_foundation::device_id(workspaces.identity().public_key())
}
