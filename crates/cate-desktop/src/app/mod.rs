mod appearance_preferences;
pub use appearance_preferences::AppearancePreferences;
mod ui_state;
pub use ui_state::DesktopUiState;
mod canvas_preferences;
mod review_preferences;
pub use review_preferences::ReviewPreferences;
mod editor_preferences;
mod general_preferences;
pub use editor_preferences::{EDITOR_FONT_SIZES, EditorPreferences};
mod shortcut_preferences;
pub use shortcut_preferences::{ShortcutPreferences, StoredShortcut};
mod sidebar_preferences;
pub use sidebar_preferences::{SIDEBAR_TINT_OPACITIES, SidebarPreferences};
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

mod workspace_history;
pub use workspace_history::{DesktopWorkspace, DeviceWorkspaceHistory, WorkspaceHistorySnapshot};

mod navigation;
pub use navigation::{DesktopNavigation, DesktopWindowRequest};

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
