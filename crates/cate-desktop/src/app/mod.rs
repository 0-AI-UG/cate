mod appearance_preferences;
pub use appearance_preferences::AppearancePreferences;
mod ui_state;
pub use ui_state::DesktopUiState;
mod canvas_preferences;
pub use canvas_preferences::CanvasGridStyle;
mod canvas_views;
pub use canvas_views::{CanvasView, CanvasViews};
mod editor_preferences;
mod general_preferences;
pub use editor_preferences::{EDITOR_FONT_SIZES, EditorPreferences};
mod shortcut_preferences;
pub use shortcut_preferences::{ShortcutPreferences, StoredShortcut};
mod terminal_preferences;
pub use terminal_preferences::{LinkOpenTarget, MAX_TERMINAL_FONT_SIZE, TerminalPreferences};
mod notification_preferences;
pub use notification_preferences::NotificationPreferenceChange;
mod device;
#[cfg(target_os = "macos")]
pub use device::DesktopBonjourConfig;
#[cfg(all(target_os = "macos", feature = "native-ui"))]
pub use device::DesktopBrowserPageSource;
pub use device::{
    DesktopBrowserHostConfig, DesktopBundledEngineConfig, DesktopBusyUpdate, DesktopDevice,
    DesktopDeviceConfig, DesktopDiagramPreview, DesktopFeedConfig, DesktopMarkdownDiagram,
    DesktopPdfPreview, DesktopSshReleaseConfig, DesktopWorkspaceConnection, DesktopWorkspaces,
    DirectSelectedWorkspace, MarkdownDiagramBlock, PreparedWorkspace, is_pdf_path,
};

pub use device::DesktopWorkspaces as DesktopLocalWorkspaces;
pub use device::RunningHere;

mod workspace_history;
pub use workspace_history::{DesktopWorkspace, DeviceWorkspaceHistory, WorkspaceHistorySnapshot};

mod navigation;
pub use navigation::{DesktopNavigation, DesktopWindowRequest};

mod connection_hints;
pub use connection_hints::{ConnectionHints, DeviceLook};

mod open_workspaces;
pub use open_workspaces::{OpenConnection, OpenWorkspace, OpenWorkspaces};

mod opening;
pub use opening::{
    DesktopOpeningWorkspace, DesktopSavedWorkspaceOpen, DesktopTrustPrompt, DesktopWindowOpening,
    DesktopWindowStart,
};

mod runtime_stop;
pub use runtime_stop::DesktopRuntimeStop;

#[cfg(target_os = "macos")]
mod macos_updates;
#[cfg(target_os = "macos")]
pub use macos_updates::{
    DesktopAppRestart, DesktopAppUpdateConfig, DesktopAppUpdateState, DesktopAppUpdates,
};
