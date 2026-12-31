//! Native desktop shell. GPUI integration is pending.

mod layout;
pub use layout::{
    ArrangedNode, CanvasArrangement, CanvasDirection, CanvasRelation, CanvasViewport,
    ConnectionCurve, LineEnd, MountLinger, ResizeEdge, SharedBorderResize, SharedResizeMember,
    arrange_boxes, facing_side, nearest_port, node_at_connection_end, opposite, port,
    snap_node_origin, takes_connection,
};

#[cfg(all(unix, feature = "e2e"))]
#[doc(hidden)]
pub mod e2e_channel;

#[cfg(unix)]
mod browser;
#[cfg(all(target_os = "macos", feature = "native-ui"))]
pub use browser::PageLaunch;
#[cfg(unix)]
pub use browser::{
    BrowserDownloadFile, BrowserDownloadSaveError, BrowserFrameProbe, BrowserHost, DiagramOrigin,
    DiagramResourceChunk, FrameDemand, LoopbackDial, PageConnector, PageScrollOutcome, PdfOrigin,
    PdfResourceChunk, ProbeFrame, ProbePull, prepare_browser_download_file, save_browser_download,
};
#[cfg(all(target_os = "macos", feature = "native-ui"))]
pub use browser::{
    BrowserPagePull, MacosPageHost, MacosPageImport, PageNews, PageObservations, PageSetup,
    PdfInteractionOutcome, PdfPageAction, SavedByPage, browser_page_error_context,
};
#[cfg(unix)]
mod app;
#[cfg(unix)]
pub use app::BrowserPreferences;
#[cfg(unix)]
#[cfg(unix)]
pub use app::{
    AppearancePreferences, CanvasGridStyle, CanvasOpacity, CanvasWallpaper,
    DesktopBrowserHostConfig, DesktopBundledEngineConfig, DesktopBusyUpdate, DesktopDevice,
    DesktopDeviceConfig, DesktopDiagramPreview, DesktopFeedConfig, DesktopLocalWorkspaces,
    DesktopMarkdownDiagram, DesktopNavigation, DesktopOpeningWorkspace, DesktopPdfPreview,
    DesktopRuntimeStop, DesktopSavedWorkspaceOpen, DesktopSshReleaseConfig, DesktopTrustPrompt,
    DesktopWindowOpening, DesktopWindowRequest, DesktopWindowStart, DesktopWorkspace,
    DesktopWorkspaceConnection, DesktopWorkspaces, DeviceWorkspaceHistory, DirectSelectedWorkspace,
    MarkdownDiagramBlock, NotificationPreferenceChange, PagesFuture, PreparedWorkspace, RunningAt,
    RunningHere, UnshownPages, UnshownWorkspacePages, WorkspaceHistorySnapshot, is_pdf_path,
};
#[cfg(all(target_os = "macos", feature = "native-ui"))]
pub use app::{BrowserPageHosts, DesktopBrowserPageSource, PageSources};
#[cfg(unix)]
pub use app::{CanvasCameras, DesktopUiState};
#[cfg(unix)]
pub use app::{ConnectionHints, DeviceLook};
#[cfg(target_os = "macos")]
pub use app::{
    DesktopAppRestart, DesktopAppUpdateConfig, DesktopAppUpdateState, DesktopAppUpdates,
    DesktopBonjourConfig,
};
#[cfg(unix)]
#[cfg(unix)]
pub use app::{LinkOpenTarget, TerminalPreferences};
#[cfg(unix)]
pub use app::{OpenConnection, OpenSharing, OpenWorkspace, OpenWorkspaces};
#[cfg(unix)]
pub use app::{ShortcutPreferences, StoredShortcut};
#[cfg(unix)]
mod computer_link;
#[cfg(unix)]
mod computers;
#[cfg(unix)]
pub use computers::{ComputerList, ComputerRoute, SidebarComputer, machine_key};
#[cfg(unix)]
mod device_identity;
#[cfg(unix)]
mod engine_feed_poller;
#[cfg(unix)]
pub use engine_feed_poller::EngineFeedPoller;
#[cfg(unix)]
mod engine_pins;
#[cfg(unix)]
mod engine_release_source;
#[cfg(unix)]
pub use engine_pins::{DeviceEnginePins, EngineArchivePruning};
#[cfg(unix)]
pub use engine_release_source::{
    EngineArchiveAssets, EngineReleaseAssets, EngineReleaseFeed, EngineReleaseSource,
};
#[cfg(unix)]
mod engine_verifier;
#[cfg(unix)]
pub use engine_verifier::{InstalledEngineVerifier, MAX_ENGINE_VERIFICATIONS};
#[cfg(unix)]
mod control_requests;
#[cfg(unix)]
mod direct_pairing;
#[cfg(unix)]
mod document_recovery;
#[cfg(unix)]
mod document_session;
#[cfg(unix)]
mod local_workspace;
#[cfg(unix)]
mod machine_bootstrap;
#[cfg(unix)]
mod machine_folders;
#[cfg(unix)]
mod machine_install;
#[cfg(unix)]
mod machine_setup;
#[cfg(unix)]
mod machine_workspace;
#[cfg(unix)]
mod prepared_machine;
#[cfg(unix)]
mod reconnect;
#[cfg(unix)]
mod runtime_jobs;
#[cfg(unix)]
mod runtime_shell;
#[cfg(unix)]
mod saved_machines;
#[cfg(unix)]
mod selected_workspace;
#[cfg(unix)]
mod ssh_askpass;
#[cfg(unix)]
mod this_machine;
#[cfg(unix)]
mod workspace_connection;
#[cfg(unix)]
pub use runtime_shell::RuntimeShell;
#[cfg(unix)]
mod workspace_host;
#[cfg(unix)]
pub use cate_transport::{NetworkWorkspaceEndpoint, WorkspaceRelay, WorkspaceRendezvous};
#[cfg(unix)]
pub use computer_link::{ComputerLink, toggle_keep_awake};
#[cfg(unix)]
pub use device_identity::{DeviceIdentity, DeviceIdentityError};
#[cfg(unix)]
pub use direct_pairing::{
    forget_direct_workspace, format_direct_invitation, join_direct_workspace,
    parse_direct_invitation, restore_direct_workspace,
};
#[cfg(unix)]
pub use document_recovery::DocumentRecoveryError;
#[cfg(unix)]
pub use document_session::{
    AgentNotificationSnapshot, BrowserDownloadProgress, BrowserDownloadTransferKind,
    DirectAccessCommand, DirectAccessResponse, DocumentTransportError, DocumentTransportProgress,
    FilesView, LocalDocumentSession, RepositoryRequests,
};
#[cfg(unix)]
pub use local_workspace::{open_installed_local_workspace, open_local_workspace};
#[cfg(unix)]
pub use machine_bootstrap::{MachineBootstrap, MachineHostInfo};
#[cfg(unix)]
pub use machine_folders::MachineFolderBrowser;
#[cfg(unix)]
pub use machine_install::{MachineInstallOutcome, install_machine_engine};
#[cfg(unix)]
pub use machine_setup::{MachineInstallProgress, MachineSetup};
#[cfg(unix)]
pub use machine_workspace::{MachineBridge, MachineConnection, MachineWorkspaceLauncher};
#[cfg(unix)]
pub use prepared_machine::PreparedMachine;
#[cfg(unix)]
pub use reconnect::{
    ConnectionOutage, ConnectionProblem, LocalReconnectProgress, LocalReconnectSession,
};
#[cfg(unix)]
pub use runtime_jobs::{
    LocalRuntimeJobs, MAX_LOCAL_RUNTIME_JOBS, RuntimeJob, RuntimeJobEvent, RuntimeJobId,
};
#[cfg(unix)]
pub use saved_machines::{DeviceSshMachines, SavedSshMachine};
#[cfg(unix)]
pub use selected_workspace::{
    BusyUpdatePrompt, EngineRecoveryPrompt, LocalSelectedWorkspace, MachineEngineSelection,
    MachineSelectedWorkspace, SelectedWorkspaceProgress,
};
#[cfg(unix)]
pub use ssh_askpass::{
    SshAskpass, SshAskpassClient, SshPrompt, SshPromptKind, run_ssh_askpass_helper,
};
#[cfg(unix)]
pub use workspace_connection::{WorkspaceTunnel, WorkspaceTunnelOpening};
#[cfg(unix)]
pub use workspace_host::{
    IdleUpdateProgress, IdleUpdateResult, LocalWorkspaceHost, LocalWorkspaceStartup,
};
