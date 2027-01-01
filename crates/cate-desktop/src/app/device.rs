use super::{
    DesktopNavigation, DesktopWindowRequest, DesktopWorkspace, DeviceWorkspaceHistory,
    workspace_history::{check_remote_folder, machine_recovery_key},
};
use crate::workspace_host::LocalPlace;
use crate::{
    BusyUpdatePrompt, DeviceEnginePins, DeviceIdentity, DeviceSshMachines, DocumentTransportError,
    EngineArchivePruning, EngineFeedPoller, EngineReleaseAssets, EngineReleaseFeed,
    EngineReleaseSource, LocalDocumentSession, LocalReconnectSession, LocalSelectedWorkspace,
    LocalWorkspaceHost, MachineBootstrap, MachineSelectedWorkspace, NetworkWorkspaceEndpoint,
    PreparedMachine, SelectedWorkspaceProgress,
    browser::BrowserHosts,
    direct_pairing::{
        DirectPairingPin, Ways, direct_bind, join_direct_workspace_for,
        restore_direct_workspace_for,
    },
    local_workspace::LocalWorkspaceStart,
    machine_setup::{MachineSetup, MachineSetups},
    reconnect::FolderMissing,
};
use cate_client::{DocumentConnectionId, ReconnectError, ReconnectState};
use cate_foundation::{
    EngineArchiveCache, WorkspaceStopped,
    paths::{DataPaths, WorkspacePaths},
    prepare_private_directory, sha256_hex, sha256_hex_digest,
};
use cate_model::EpochId;
use cate_protocol::browser_host::RendererStatus;
use cate_protocol::pairing::DirectInvitation;
use cate_protocol::{ClientDeclaration, VersionInfo, rendezvous::ConnectService};
use std::{
    collections::BTreeMap,
    future::Future,
    io,
    num::NonZeroU64,
    path::{Path, PathBuf},
    pin::Pin,
    process::Child,
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::watch,
    time::{Instant, timeout_at},
};

#[cfg(all(target_os = "macos", feature = "native-ui"))]
mod browser_page;
mod diagram;
mod pdf;
#[cfg(all(target_os = "macos", feature = "native-ui"))]
pub use browser_page::{BrowserPageHosts, DesktopBrowserPageSource, PageSources};
pub use diagram::{DesktopDiagramPreview, DesktopMarkdownDiagram, MarkdownDiagramBlock};
pub use pdf::{DesktopPdfPreview, is_pdf_path};

struct PreviewAttachment {
    identity: Arc<()>,
    connection: DocumentConnectionId,
    epoch: EpochId,
}

impl PreviewAttachment {
    fn current(client: &LocalReconnectSession) -> Option<Self> {
        if !matches!(client.state(), ReconnectState::Live { .. }) {
            return None;
        }
        let (connection, epoch) = client.session().trusted_document_connection()?;
        Some(Self {
            identity: Arc::clone(client.identity()),
            connection,
            epoch,
        })
    }

    fn matches(&self, client: &LocalReconnectSession) -> bool {
        Self::current(client).is_some_and(|active| {
            Arc::ptr_eq(&self.identity, &active.identity)
                && self.connection == active.connection
                && self.epoch == active.epoch
        })
    }
}

pub struct DesktopDeviceConfig {
    pub data_root: PathBuf,
    pub engine_root: PathBuf,
    pub release_key: [u8; 44],
    pub client_name: String,
    pub client_features: Vec<String>,
    pub idle_grace: Duration,
    pub feed: Option<DesktopFeedConfig>,
    pub bundled_engine: Option<DesktopBundledEngineConfig>,
}

/// Paths supplied by the desktop bundle composition root.
#[derive(Clone)]
pub struct DesktopBrowserHostConfig {
    pub executable: PathBuf,
    pub pdf_assets: Option<PathBuf>,
    pub diagram_assets: Option<PathBuf>,
    pub routed_pages: bool,
}

/// Provision the macOS DNS-SD helper and its native browse scope.
#[cfg(target_os = "macos")]
pub struct DesktopBonjourConfig {
    pub executable: PathBuf,
    /// Zero browses all eligible interfaces. LocalOnly is `u32::MAX`.
    pub interface: u32,
}

pub struct DesktopFeedConfig {
    pub endpoints: EngineReleaseFeed,
    pub curl: PathBuf,
    pub staging_directory: PathBuf,
    pub cache: EngineArchiveCache,
    pub interval: Duration,
    pub timeout: Duration,
}

/// Explicit catalog for bootstrapping on hosts that need another native engine.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DesktopSshReleaseConfig {
    pub curl: PathBuf,
    pub targets: BTreeMap<String, EngineReleaseAssets>,
}

/// The signed archive and catalog shipped with this desktop build.
#[derive(Clone)]
pub struct DesktopBundledEngineConfig {
    /// Absolute directory containing the signed engine archive records and payload.
    pub archive: PathBuf,
    /// Matching asset catalog for format 1 and 2 archives.
    pub legacy_asset_root: Option<PathBuf>,
    pub timeout: Duration,
}

/// Unix desktop composition shared by the shell's workspace and feed loops.
pub struct DesktopDevice {
    workspaces: DesktopWorkspaces,
    feed: Option<EngineFeedPoller>,
    archive_pruning: Option<EngineArchivePruning>,
}

impl DesktopDevice {
    /// Open only the caller's device and installation roots. Existing malformed
    /// identity or pin records fail without replacing their contents.
    pub async fn open(config: DesktopDeviceConfig) -> io::Result<Self> {
        Self::open_with_browser_host(config, None).await
    }

    pub async fn open_with_browser_host(
        config: DesktopDeviceConfig,
        browser_host: Option<DesktopBrowserHostConfig>,
    ) -> io::Result<Self> {
        Self::open_inner(
            config,
            browser_host,
            #[cfg(target_os = "macos")]
            None,
        )
        .await
    }

    #[cfg(target_os = "macos")]
    pub async fn open_with_native_helpers(
        config: DesktopDeviceConfig,
        browser_host: Option<DesktopBrowserHostConfig>,
        bonjour: Option<DesktopBonjourConfig>,
    ) -> io::Result<Self> {
        Self::open_inner(config, browser_host, bonjour).await
    }

    async fn open_inner(
        config: DesktopDeviceConfig,
        browser_host: Option<DesktopBrowserHostConfig>,
        #[cfg(target_os = "macos")] bonjour: Option<DesktopBonjourConfig>,
    ) -> io::Result<Self> {
        #[cfg(target_os = "macos")]
        let discovery = bonjour
            .as_ref()
            .map(|config| {
                cate_transport::local_discovery::Bonjour::new(config.executable.clone())
                    .map(|helper| (helper, config.interface))
            })
            .transpose()?;
        #[cfg(target_os = "macos")]
        let host = LocalWorkspaceHost::with_bonjour_helper(bonjour.map(|config| config.executable));
        #[cfg(not(target_os = "macos"))]
        let host = LocalWorkspaceHost::new();
        let data = DataPaths::new(&config.data_root)?;
        if let Some(browser) = &browser_host {
            DataPaths::new(&browser.executable)?;
            for stage in [browser.pdf_assets.as_ref(), browser.diagram_assets.as_ref()]
                .into_iter()
                .flatten()
            {
                DataPaths::new(stage)?;
            }
        }
        if let Some(bundled) = &config.bundled_engine {
            DataPaths::new(&bundled.archive)?;
            if let Some(root) = &bundled.legacy_asset_root {
                DataPaths::new(root)?;
            }
        }
        let root = data.root.clone();
        tokio::task::spawn_blocking(move || prepare_private_directory(&root))
            .await
            .map_err(io::Error::other)??;
        let target = VersionInfo::default()
            .build
            .ok_or_else(|| io::Error::other("desktop has no native build target"))?
            .target;
        let pins =
            DeviceEnginePins::initialize(data.device.clone(), config.engine_root, target).await?;
        let identity = DeviceIdentity::open(data.device.clone())
            .await
            .map_err(io::Error::other)?;
        let declaration = identity
            .declaration(config.client_name, config.client_features)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        let feed = config
            .feed
            .map(|feed| {
                EngineFeedPoller::new(
                    pins.clone(),
                    EngineReleaseSource {
                        curl: feed.curl,
                        staging_directory: feed.staging_directory,
                        public_key: config.release_key,
                    },
                    feed.endpoints,
                    feed.cache,
                    feed.interval,
                    feed.timeout,
                )
            })
            .transpose()?;
        let history = DeviceWorkspaceHistory::new(data.device.clone());
        let computers = crate::ComputerList::open(data.device.clone(), declaration.clone()).await?;
        let workspaces = DesktopWorkspaces {
            closed: false,
            connection_hints: super::ConnectionHints::default(),
            machine_setups: MachineSetups::default(),
            reconnects_running: Default::default(),
            history,
            computers,
            data,
            pins,
            identity: Arc::new(identity),
            declaration,
            release_key: config.release_key,
            idle_grace: config.idle_grace,
            host: Arc::new(host),
            browsers: Arc::new(BrowserHosts::default()),
            browser_host,
            ways: Ways {
                service: None,
                #[cfg(target_os = "macos")]
                bonjour: discovery,
            },
            bundled_engine: config.bundled_engine,
            feed_updates: feed.as_ref().map(EngineFeedPoller::subscribe),
            launching: Default::default(),
            failed_start: Default::default(),
        };
        workspaces.start_computers().await?;
        Ok(Self {
            workspaces,
            feed,
            archive_pruning: None,
        })
    }

    /// Schedule maintenance of an injected cache with the device's release key.
    pub fn start_engine_archive_pruning(
        &mut self,
        cache: EngineArchiveCache,
        interval: Duration,
    ) -> io::Result<()> {
        if self.workspaces.closed {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "device is closed",
            ));
        }
        let pruning = self.workspaces.pins.start_archive_pruning(
            self.workspaces.release_key,
            cache,
            interval,
        )?;
        self.archive_pruning = Some(pruning);
        Ok(())
    }

    pub fn workspaces(&self) -> &DesktopWorkspaces {
        &self.workspaces
    }

    /// The account shell local runtimes started from now on give their
    /// terminals (see `RuntimeShell::discover`).
    pub fn set_runtime_shell(&mut self, shell: Option<crate::RuntimeShell>) {
        self.workspaces.host.set_runtime_shell(shell);
    }

    /// The Cate Connect service this device reaches paired workspaces through
    /// from other networks.
    pub fn use_connect_service(&mut self, service: Option<ConnectService>) {
        self.workspaces.ways.service = service;
    }

    /// Local runtimes started from now on keep saved Browser passwords in the
    /// account's default keychain. Only the packaged desktop launch calls this;
    /// development and test runs never do.
    pub fn use_default_keychain_for_browser_passwords(&mut self) {
        self.workspaces
            .host
            .use_default_keychain_for_browser_passwords();
    }

    pub fn local(&self) -> &DesktopWorkspaces {
        self.workspaces()
    }

    /// Use the device identity and shared navigation history for a prepared machine.
    pub async fn open_machine(
        &self,
        machine: &PreparedMachine,
        folder: &str,
        data_root: String,
        deadline: Instant,
    ) -> Result<MachineSelectedWorkspace, DocumentTransportError> {
        self.workspaces
            .open_machine(machine, folder, data_root, deadline)
            .await
    }

    /// Borrow independently driven owners so feed I/O never blocks workspace
    /// processing. The shell owns their scheduling.
    pub fn owners(&mut self) -> (&DesktopWorkspaces, Option<&mut EngineFeedPoller>) {
        (&self.workspaces, self.feed.as_mut())
    }

    /// After workspace owners persist their recovery state, close new startup
    /// admission and stop feed checks. The caller receives live runtime handles
    /// for final reaping or process exit.
    pub async fn finish_exit(&mut self) -> io::Result<Vec<Child>> {
        self.workspaces.closed = true;
        self.workspaces.host.begin_exit()?;
        self.workspaces.history.close_navigation()?;
        self.workspaces.computers.close();
        self.feed = None;
        if let Some(pruning) = self.archive_pruning.take() {
            pruning.stop().await?;
        }
        self.workspaces.browsers.shutdown().await?;
        self.workspaces.pins.drain().await?;
        self.workspaces.history.drain().await?;
        self.workspaces.host.finish_exit().await
    }
}

mod running_here;
pub use running_here::{RunningAt, RunningHere};
mod attach;

fn held_slot<T>(slot: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    slot.lock().unwrap_or_else(|poison| poison.into_inner())
}

pub struct DesktopWorkspaces {
    closed: bool,
    /// Holds this computer until the app has opened what it starts with, so
    /// that its list does not update the daemon first.
    launching: std::sync::Mutex<Option<tokio::sync::OwnedRwLockReadGuard<()>>>,
    /// Kept after a workspace here failed to start: a workspace of this
    /// computer then updates its daemon, not the list.
    failed_start: std::sync::Mutex<Option<tokio::sync::OwnedRwLockReadGuard<()>>>,
    connection_hints: super::ConnectionHints,
    /// One window of this launch still has to reconnect what runs.
    reconnects_running: std::sync::atomic::AtomicBool,
    machine_setups: MachineSetups,
    history: DeviceWorkspaceHistory,
    computers: crate::ComputerList,
    data: DataPaths,
    pins: DeviceEnginePins,
    identity: Arc<DeviceIdentity>,
    declaration: ClientDeclaration,
    release_key: [u8; 44],
    idle_grace: Duration,
    host: Arc<LocalWorkspaceHost>,
    browsers: Arc<BrowserHosts>,
    browser_host: Option<DesktopBrowserHostConfig>,
    ways: Ways,
    feed_updates: Option<watch::Receiver<Option<VersionInfo>>>,
    bundled_engine: Option<DesktopBundledEngineConfig>,
}

/// What pairing with a computer needs, apart from the windows.
#[derive(Clone)]
pub struct ComputerPairing {
    identity: Arc<DeviceIdentity>,
    device: PathBuf,
    declaration: ClientDeclaration,
    ways: Ways,
    history: DeviceWorkspaceHistory,
    computers: crate::ComputerList,
}

impl ComputerPairing {
    /// Pairs with the computer that made the invitation and lists it, without
    /// opening anything of it. Returns its key.
    pub async fn pair(
        &self,
        invitation: DirectInvitation,
        deadline: Instant,
    ) -> Result<String, DocumentTransportError> {
        timeout_at(deadline, async {
            let scope = invitation.workspace;
            let (runtime_key, direct) = (invitation.runtime_key, invitation.direct);
            let (endpoint, pin) = join_direct_workspace_for(
                direct_pairing_directory(&self.device, scope),
                direct_bind(invitation.direct),
                invitation,
                &self.identity,
                self.declaration.clone(),
                deadline,
                self.ways.clone(),
            )
            .await?;
            self.history
                .remember_direct(scope, endpoint.named().map(str::to_owned), pin, false)
                .await?;
            let key = self
                .computers
                .add(cate_client::ComputerTarget::Paired {
                    scope,
                    runtime_key: runtime_key.to_vec(),
                    direct,
                })
                .await;
            follow_paired(
                &self.computers,
                &self.device,
                &self.identity,
                self.ways.clone(),
                &key,
                scope,
            )
            .await?;
            Ok::<_, DocumentTransportError>(key)
        })
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "Pairing deadline"))?
    }
}

fn direct_pairing_directory(device: &std::path::Path, scope: [u8; 32]) -> PathBuf {
    device
        .join("direct-pairings")
        .join(sha256_hex_digest(scope))
}

/// Follows the list of a paired computer over the way it was paired.
async fn follow_paired(
    computers: &crate::ComputerList,
    device: &std::path::Path,
    identity: &DeviceIdentity,
    ways: Ways,
    key: &str,
    scope: [u8; 32],
) -> io::Result<()> {
    let restored = restore_direct_workspace_for(
        direct_pairing_directory(device, scope),
        None,
        scope,
        identity,
        ways,
    )
    .await?;
    if let Some((endpoint, _)) = restored {
        computers.follow(key, crate::ComputerRoute::direct(endpoint.naming(None)));
    }
    Ok(())
}

fn profile_directory(device: &Path, workspace: &DesktopWorkspaceConnection) -> io::Result<PathBuf> {
    let scope = match workspace {
        DesktopWorkspaceConnection::Local(local) => BrowserProfileScope::Local(local.runtime_id()),
        DesktopWorkspaceConnection::Machine(machine) => BrowserProfileScope::Machine {
            location: workspace.location(),
            data_root: machine.machine_data_root(),
        },
        DesktopWorkspaceConnection::Direct(workspace) => {
            BrowserProfileScope::Direct(&workspace.storage)
        }
    };
    scope.directory(device)
}

// The workspace identity names its profile across connection and runtime restarts.
enum BrowserProfileScope<'a> {
    Local(&'a str),
    Machine {
        location: DesktopWorkspace,
        data_root: &'a str,
    },
    Direct(&'a str),
}

/// What this device keeps of a paired workspace (documents, layouts, camera,
/// website data) is kept under the computer and the workspace it names, never
/// the computer alone. Without one the pin is a single workspace's own.
fn direct_storage(scope: [u8; 32], workspace: Option<&str>) -> String {
    match workspace {
        None => sha256_hex_digest(scope),
        Some(id) => sha256_hex(&[scope.as_slice(), id.as_bytes()].concat()),
    }
}

impl BrowserProfileScope<'_> {
    fn directory(self, device: &Path) -> io::Result<PathBuf> {
        let scope = match self {
            Self::Local(runtime_id) => format!("local-{runtime_id}"),
            Self::Machine {
                location,
                data_root,
            } => {
                format!("machine-{}", machine_recovery_key(&location, data_root)?)
            }
            Self::Direct(storage) => format!("direct-{storage}"),
        };
        Ok(device.join("browser").join(scope))
    }
}

impl DesktopWorkspaces {
    /// Says when one of this device's settings files may have changed.
    pub fn preference_changes(&self) -> io::Result<super::PreferenceChanges> {
        super::PreferenceChanges::watch(&self.data.device).map_err(io::Error::other)
    }

    pub async fn notification_settings(&self) -> io::Result<cate_client::NotificationSettings> {
        let directory = self.data.device.clone();
        tokio::task::spawn_blocking(move || super::notification_preferences::load(&directory))
            .await
            .map_err(io::Error::other)?
    }

    pub async fn change_notification_preference(
        &self,
        change: super::NotificationPreferenceChange,
    ) -> io::Result<cate_client::NotificationSettings> {
        let directory = self.data.device.clone();
        tokio::task::spawn_blocking(move || {
            super::notification_preferences::change(&directory, change)
        })
        .await
        .map_err(io::Error::other)?
    }

    pub async fn appearance_preferences(&self) -> io::Result<super::AppearancePreferences> {
        let directory = self.data.device.clone();
        tokio::task::spawn_blocking(move || super::appearance_preferences::load(&directory))
            .await
            .map_err(io::Error::other)?
    }

    pub async fn save_appearance_preferences(
        &self,
        preferences: super::AppearancePreferences,
    ) -> io::Result<()> {
        let directory = self.data.device.clone();
        tokio::task::spawn_blocking(move || {
            super::appearance_preferences::save(&directory, &preferences)
        })
        .await
        .map_err(io::Error::other)?
    }

    pub async fn ui_state(&self) -> io::Result<super::DesktopUiState> {
        let directory = self.data.device.clone();
        tokio::task::spawn_blocking(move || super::ui_state::load(&directory))
            .await
            .map_err(io::Error::other)?
    }

    pub async fn save_ui_state(&self, state: super::DesktopUiState) -> io::Result<()> {
        let directory = self.data.device.clone();
        tokio::task::spawn_blocking(move || super::ui_state::save(&directory, &state))
            .await
            .map_err(io::Error::other)?
    }

    pub async fn canvas_cameras(&self) -> io::Result<super::CanvasCameras> {
        let directory = self.data.device.clone();
        tokio::task::spawn_blocking(move || super::ui_state::load_cameras(&directory))
            .await
            .map_err(io::Error::other)?
    }

    pub async fn save_canvas_cameras(&self, cameras: super::CanvasCameras) -> io::Result<()> {
        let directory = self.data.device.clone();
        tokio::task::spawn_blocking(move || super::ui_state::save_cameras(&directory, &cameras))
            .await
            .map_err(io::Error::other)?
    }

    /// Reads the Browser's settings, and lets its pages follow them.
    pub async fn browser_preferences(&self) -> io::Result<super::BrowserPreferences> {
        let directory = self.data.device.clone();
        let preferences =
            tokio::task::spawn_blocking(move || super::browser_preferences::load(&directory))
                .await
                .map_err(io::Error::other)??;
        self.browsers.set_proxy(&preferences.proxy).await;
        Ok(preferences)
    }

    pub async fn save_browser_preferences(
        &self,
        preferences: super::BrowserPreferences,
    ) -> io::Result<()> {
        let directory = self.data.device.clone();
        let proxy = zeroize::Zeroizing::new(preferences.proxy.clone());
        tokio::task::spawn_blocking(move || {
            super::browser_preferences::save(&directory, &preferences)
        })
        .await
        .map_err(io::Error::other)??;
        self.browsers.set_proxy(&proxy).await;
        Ok(())
    }

    pub async fn terminal_preferences(&self) -> io::Result<super::TerminalPreferences> {
        let directory = self.data.device.clone();
        tokio::task::spawn_blocking(move || super::terminal_preferences::load(&directory))
            .await
            .map_err(io::Error::other)?
    }

    pub async fn save_terminal_preferences(
        &self,
        preferences: super::TerminalPreferences,
    ) -> io::Result<()> {
        let directory = self.data.device.clone();
        tokio::task::spawn_blocking(move || {
            super::terminal_preferences::save(&directory, &preferences)
        })
        .await
        .map_err(io::Error::other)?
    }

    /// This device's shortcut overrides (legacy `customShortcuts`).
    pub async fn shortcut_preferences(&self) -> io::Result<super::ShortcutPreferences> {
        let directory = self.data.device.clone();
        tokio::task::spawn_blocking(move || super::shortcut_preferences::load(&directory))
            .await
            .map_err(io::Error::other)?
    }

    pub async fn save_shortcut_preferences(
        &self,
        preferences: super::ShortcutPreferences,
    ) -> io::Result<()> {
        let directory = self.data.device.clone();
        tokio::task::spawn_blocking(move || {
            super::shortcut_preferences::save(&directory, &preferences)
        })
        .await
        .map_err(io::Error::other)?
    }

    /// The shell local runtimes started from now on give their terminals.
    pub fn set_runtime_shell(&self, shell: Option<crate::RuntimeShell>) {
        self.host.set_runtime_shell(shell);
    }

    pub async fn canvas_snapping(&self) -> io::Result<bool> {
        let directory = self.data.device.clone();
        tokio::task::spawn_blocking(move || super::canvas_preferences::snapping(&directory))
            .await
            .map_err(io::Error::other)?
    }

    pub async fn toggle_canvas_snapping(&self) -> io::Result<bool> {
        let directory = self.data.device.clone();
        tokio::task::spawn_blocking(move || super::canvas_preferences::toggle_snapping(&directory))
            .await
            .map_err(io::Error::other)?
    }

    pub async fn canvas_grid_style(&self) -> io::Result<super::CanvasGridStyle> {
        let directory = self.data.device.clone();
        tokio::task::spawn_blocking(move || super::canvas_preferences::grid_style(&directory))
            .await
            .map_err(io::Error::other)?
    }

    pub async fn set_canvas_grid_style(&self, style: super::CanvasGridStyle) -> io::Result<()> {
        let directory = self.data.device.clone();
        tokio::task::spawn_blocking(move || {
            super::canvas_preferences::set_grid_style(&directory, style)
        })
        .await
        .map_err(io::Error::other)?
    }

    pub async fn canvas_opacity(&self) -> io::Result<super::CanvasOpacity> {
        let directory = self.data.device.clone();
        tokio::task::spawn_blocking(move || super::canvas_preferences::opacity(&directory))
            .await
            .map_err(io::Error::other)?
    }

    pub async fn set_canvas_opacity(&self, opacity: super::CanvasOpacity) -> io::Result<()> {
        let directory = self.data.device.clone();
        tokio::task::spawn_blocking(move || {
            super::canvas_preferences::set_opacity(&directory, opacity)
        })
        .await
        .map_err(io::Error::other)?
    }

    /// The picture behind the canvases (Settings › Appearance).
    pub async fn canvas_wallpaper(&self) -> io::Result<Option<super::CanvasWallpaper>> {
        let directory = self.data.device.clone();
        tokio::task::spawn_blocking(move || super::canvas_preferences::wallpaper(&directory))
            .await
            .map_err(io::Error::other)?
    }

    /// Uses this wallpaper, an own image as a copy; what the canvases then show.
    pub async fn set_canvas_wallpaper(
        &self,
        wallpaper: Option<super::CanvasWallpaper>,
    ) -> io::Result<Option<super::CanvasWallpaper>> {
        let directory = self.data.device.clone();
        tokio::task::spawn_blocking(move || {
            super::canvas_preferences::set_wallpaper(&directory, wallpaper.as_ref())
        })
        .await
        .map_err(io::Error::other)?
    }

    /// Whether quitting asks first (Settings › General).
    pub async fn warn_before_quit(&self) -> io::Result<bool> {
        let directory = self.data.device.clone();
        tokio::task::spawn_blocking(move || {
            super::general_preferences::warn_before_quit(&directory)
        })
        .await
        .map_err(io::Error::other)?
    }

    pub async fn toggle_warn_before_quit(&self) -> io::Result<bool> {
        let directory = self.data.device.clone();
        tokio::task::spawn_blocking(move || {
            super::general_preferences::toggle_warn_before_quit(&directory)
        })
        .await
        .map_err(io::Error::other)?
    }

    /// Lazily acquire the host shared by this workspace's pages and previews.
    /// Reusing an active host returns its existing process ID.
    pub async fn open_browser_host(
        &self,
        workspace: &DesktopWorkspaceConnection,
        executable: &Path,
    ) -> io::Result<u32> {
        self.ensure_open()?;
        if !workspace.client().is_some_and(|client| {
            matches!(client.state(), ReconnectState::Live { .. })
                && client.declaration() == &self.declaration
        }) {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "browser launch requires a live workspace on this device",
            ));
        }
        self.browsers
            .open(executable, self.browser_directory(workspace)?)
            .await
    }

    /// Share this workspace's browser host with a shell that shows it, so
    /// another window closing the same workspace leaves the host running.
    pub fn attach_browser_host(&self, workspace: &DesktopWorkspaceConnection) -> io::Result<()> {
        if let Some(client) = workspace.client() {
            self.browsers.attach(
                &self.browser_directory(workspace)?,
                client.session().core().client(),
            );
        }
        Ok(())
    }

    /// Release the shared browser when the shell closes the workspace. The
    /// host stops once no other attached window shows the workspace.
    pub async fn close_browser_host(
        &self,
        workspace: &DesktopWorkspaceConnection,
    ) -> io::Result<()> {
        let user = workspace
            .client()
            .map(|client| client.session().core().client());
        self.browsers
            .release(&self.browser_directory(workspace)?, user)
            .await
    }

    /// Query the existing browser host over its private control channel.
    pub async fn browser_renderer_status(
        &self,
        workspace: &DesktopWorkspaceConnection,
    ) -> io::Result<RendererStatus> {
        self.ensure_open()?;
        self.browsers
            .status(&self.browser_directory(workspace)?)
            .await
    }

    fn browser_directory(&self, workspace: &DesktopWorkspaceConnection) -> io::Result<PathBuf> {
        profile_directory(&self.data.device, workspace)
    }

    /// The computers this device knows, with their workspaces.
    pub fn computers(&self) -> &crate::ComputerList {
        &self.computers
    }

    pub fn history(&self) -> &DeviceWorkspaceHistory {
        &self.history
    }

    /// Leaves the computer `key` and drops everything kept about it here: its
    /// list, how to reach it and its pairing. Its workspaces stay on it.
    pub async fn forget_computer(&self, key: &str) -> io::Result<()> {
        self.ensure_open()?;
        let target = self.computers.read(|list| list.target(key).cloned());
        let pairing = cate_client::paired_scope(key).map(|scope| {
            (
                self.direct_pairing_directory(scope),
                scope,
                *self.identity.public_key(),
            )
        });
        if let Some(cate_client::ComputerTarget::Ssh { command }) = &target {
            self.ssh_machines().await?.forget(&command.parse()?).await?;
        }
        self.history
            .forget_computer(key.to_owned(), pairing)
            .await?;
        self.computers.forget(key).await.map(|_| ())
    }

    pub async fn navigation(&self) -> io::Result<DesktopNavigation> {
        self.ensure_open()?;
        self.history.navigation().await
    }

    /// Observe committed sidebar state independently of loading persisted history.
    pub fn observe_navigation(&self) -> io::Result<DesktopNavigation> {
        self.ensure_open()?;
        Ok(self.history.observe_navigation())
    }

    /// When this device's open connections have to check themselves.
    pub fn connection_hints(&self) -> &super::ConnectionHints {
        &self.connection_hints
    }

    pub fn identity(&self) -> &DeviceIdentity {
        &self.identity
    }

    pub fn engine_pins(&self) -> &DeviceEnginePins {
        &self.pins
    }

    pub async fn ssh_machines(&self) -> io::Result<DeviceSshMachines> {
        self.ensure_open()?;
        DeviceSshMachines::open(self.data.device.clone()).await
    }

    /// Prepare a matching SSH engine using the device's current verified release.
    pub async fn prepare_machine_from_selected(
        &self,
        bootstrap: MachineBootstrap,
        deadline: Instant,
    ) -> io::Result<(PreparedMachine, String)> {
        self.prepare_machine(bootstrap, None, deadline).await
    }

    /// The setup of one machine, shared by every window that opens it.
    pub fn machine_setup(
        &self,
        target: &cate_transport::machine::MachineTarget,
    ) -> Arc<MachineSetup> {
        self.machine_setups.machine(target)
    }

    /// Use the selected local engine for the same target, or the catalog's
    /// exact signed release when the host needs another target.
    pub async fn prepare_machine(
        &self,
        bootstrap: MachineBootstrap,
        catalog: Option<&DesktopSshReleaseConfig>,
        deadline: Instant,
    ) -> io::Result<(PreparedMachine, String)> {
        self.ensure_open()?;
        let host = bootstrap.probe(deadline).await?;
        // Windows sign in on their own; only the install takes turns.
        let setup = self.machine_setup(&bootstrap.target);
        let turn = timeout_at(deadline, setup.turn()).await.map_err(|_| {
            io::Error::new(
                io::ErrorKind::TimedOut,
                "Another window is still setting up this computer",
            )
        })?;
        if host.target.as_deref() != Some(self.pins.target()) {
            let target = host.target.as_deref().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::Unsupported,
                    "Unsupported SSH computer platform",
                )
            })?;
            let (catalog, assets) = catalog
                .and_then(|catalog| catalog.targets.get(target).map(|assets| (catalog, assets)))
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::Unsupported,
                        format!("No signed SSH engine release is configured for {target}"),
                    )
                })?;
            let source = EngineReleaseSource {
                curl: catalog.curl.clone(),
                staging_directory: self.data.device.join("ssh-engine-downloads"),
                public_key: self.release_key,
            };
            return bootstrap
                .prepare_catalog(
                    &host,
                    source,
                    assets,
                    turn.report(),
                    self.declaration.clone(),
                    deadline,
                )
                .await;
        }
        let installed = timeout_at(deadline, self.pins.selected_installation(self.release_key))
            .await
            .map_err(|_| {
                io::Error::new(io::ErrorKind::TimedOut, "Selecting the engine for SSH")
            })??;
        bootstrap
            .prepare_installed(
                &host,
                installed,
                self.release_key,
                turn.report(),
                self.declaration.clone(),
                deadline,
            )
            .await
    }

    pub fn host(&self) -> &LocalWorkspaceHost {
        &self.host
    }

    /// Pairs with other computers apart from the windows' work, so a window
    /// goes on while a code is tried.
    pub fn pairing(&self) -> ComputerPairing {
        ComputerPairing {
            identity: Arc::clone(&self.identity),
            device: self.data.device.clone(),
            declaration: self.declaration.clone(),
            ways: self.ways.clone(),
            history: self.history.clone(),
            computers: self.computers.clone(),
        }
    }

    /// The update of this computer's daemon with no workspace of it open.
    fn update_this(&self) -> crate::computers::ComputerUpdate {
        let host = Arc::clone(&self.host);
        let data = self.data.clone();
        let declaration = self.declaration.clone();
        let release_key = self.release_key;
        let selection = self.local_selection(None);
        Arc::new(move |confirmed, restarting| {
            let (host, data, declaration) = (host.clone(), data.clone(), declaration.clone());
            let selected = selection();
            Box::pin(async move {
                let installed = selected.await?.selected_installation(release_key).await?;
                host.update_computer(&data, &installed, declaration, confirmed, restarting)
                    .await
            })
        })
    }

    /// Starts this computer's daemon again after it was stopped.
    fn start_this(&self) -> crate::computers::ComputerStart {
        let host = Arc::clone(&self.host);
        let data = self.data.clone();
        let declaration = self.declaration.clone();
        let release_key = self.release_key;
        let selection = self.local_selection(None);
        Arc::new(move || {
            let (host, data, declaration) = (host.clone(), data.clone(), declaration.clone());
            let selected = selection();
            Box::pin(async move {
                let installed = selected.await?.selected_installation(release_key).await?;
                host.start_computer(&data, &installed, declaration).await
            })
        })
    }

    /// The person agreed to update `computer`, ending what runs there.
    pub fn update_computer(&self, computer: &str) {
        if computer == cate_client::THIS_COMPUTER {
            // A workspace that failed to start no longer stands for it.
            held_slot(&self.launching).take();
        }
        self.computers.update_confirmed(computer);
    }

    /// The app has opened what it starts with: from now on the list updates
    /// this computer's daemon while nothing else holds it.
    pub fn settled(&self) {
        if held_slot(&self.launching).take().is_some() {
            self.computers.wake(cate_client::THIS_COMPUTER);
        }
    }

    /// Follows this computer and the ones this device paired with. A computer
    /// it runs commands on may ask for a password: it is dialled when a
    /// workspace of it is opened.
    async fn start_computers(&self) -> io::Result<()> {
        let launching = self.computers.hold(cate_client::THIS_COMPUTER).await;
        *held_slot(&self.launching) = Some(launching);
        self.computers.follow(
            cate_client::THIS_COMPUTER,
            crate::ComputerRoute::local(self.data.machine_socket())
                .updated_by(self.update_this())
                .started_by(self.start_this()),
        );
        let paired = self.computers.read(|list| {
            list.file()
                .computers
                .iter()
                .filter_map(|one| match one.target {
                    cate_client::ComputerTarget::Paired { scope, .. } => {
                        Some((one.target.key(), scope))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        });
        for (key, scope) in paired {
            // One whose pairing is unreadable shows its last list.
            let _ = follow_paired(
                &self.computers,
                &self.data.device,
                &self.identity,
                self.ways.clone(),
                &key,
                scope,
            )
            .await;
        }
        Ok(())
    }

    /// The list follows a computer this device reached from now on.
    pub async fn list_machine(&self, reached: PreparedWorkspace<'_>) -> io::Result<()> {
        let route = reached.machine.endpoint("", reached.data_root);
        self.follow_machine(reached.machine.target(), route).await
    }

    /// Lists a computer it runs commands on once it answered, and follows it.
    async fn follow_machine(
        &self,
        target: &cate_transport::machine::MachineTarget,
        route: crate::machine_workspace::MachineWorkspaceEndpoint,
    ) -> io::Result<()> {
        let key = self
            .computers
            .add(crate::computers::machine_computer(target)?)
            .await;
        if self.computers.followed(&key) {
            self.computers.wake(&key);
        } else {
            self.computers.follow(
                &key,
                crate::ComputerRoute::machine(crate::this_machine::MachineRoute::Bridge(Box::new(
                    route,
                ))),
            );
        }
        Ok(())
    }

    fn direct_pairing_directory(&self, scope: [u8; 32]) -> PathBuf {
        direct_pairing_directory(&self.data.device, scope)
    }

    async fn open_direct_document(
        &self,
        scope: [u8; 32],
        endpoint: &NetworkWorkspaceEndpoint,
    ) -> Result<LocalDocumentSession, DocumentTransportError> {
        let key = direct_storage(scope, endpoint.named());
        LocalDocumentSession::open_recoverable_window(
            self.identity.client_id().clone(),
            format!("direct-workspace-v1/{key}"),
            self.data.device.join("direct-documents").join(key),
        )
        .await
    }

    fn select_direct(
        &self,
        scope: [u8; 32],
        document: LocalDocumentSession,
        endpoint: NetworkWorkspaceEndpoint,
        pin: DirectPairingPin,
    ) -> Result<DesktopWorkspaceConnection, DocumentTransportError> {
        let storage = direct_storage(scope, endpoint.named());
        let workspace = endpoint.named().map(str::to_owned);
        let opened = workspace.clone();
        let mut client =
            LocalReconnectSession::network(document, endpoint, self.declaration.clone());
        client.enable_trust()?;
        let history = self.history.clone();
        Ok(DesktopWorkspaceConnection::Direct(Box::new(
            DirectSelectedWorkspace {
                scope,
                workspace,
                storage,
                client,
                pairing_pin: Some(pin.clone()),
                history: Some(Box::pin(async move {
                    history.remember_direct(scope, opened, pin, true).await
                })),
            },
        )))
    }

    /// Resolve a history entry without silently substituting a different workspace.
    pub async fn open_saved(
        &self,
        entry: &DesktopWorkspace,
        remote: Option<PreparedWorkspace<'_>>,
        deadline: Instant,
    ) -> Result<DesktopWorkspaceConnection, DocumentTransportError> {
        self.open_saved_for(entry, remote, deadline, None).await
    }

    pub(super) async fn open_saved_for(
        &self,
        entry: &DesktopWorkspace,
        remote: Option<PreparedWorkspace<'_>>,
        deadline: Instant,
        resume: Option<&EpochId>,
    ) -> Result<DesktopWorkspaceConnection, DocumentTransportError> {
        self.ensure_open()?;
        timeout_at(deadline, async {
            if !self.history.contains(entry).await? {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "workspace is no longer in device history",
                )
                .into());
            }
            let history = self.history.clone();
            let saved_entry = entry.clone();
            let publish = async move { history.remember_saved_open(saved_entry).await };
            match entry {
                DesktopWorkspace::Local(path) => {
                    let paths = self.resolve_local(path).await?;
                    if paths.workspace() != path {
                        return Err(changed_workspace().into());
                    }
                    let mut workspace =
                        Box::pin(self.open_local_paths(paths, LocalOpen::Start(resume.cloned())))
                            .await?;
                    workspace.track_history(publish);
                    Ok(DesktopWorkspaceConnection::Local(Box::new(workspace)))
                }
                DesktopWorkspace::Remote { target, folder } => {
                    let remote = remote.ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::InvalidInput,
                            "saved workspace needs its prepared machine",
                        )
                    })?;
                    if remote.machine.target() != target {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            "prepared machine differs from saved workspace",
                        )
                        .into());
                    }
                    let mut workspace = Box::pin(self.open_machine_folder(
                        remote.machine,
                        folder,
                        remote.data_root,
                        deadline,
                        true,
                    ))
                    .await?;
                    workspace.track_history(publish);
                    Ok(DesktopWorkspaceConnection::Machine(Box::new(workspace)))
                }
                DesktopWorkspace::Direct { scope, workspace } => {
                    if resume.is_some() {
                        return Err(io::Error::new(
                            io::ErrorKind::Unsupported,
                            "start the workspace on its computer",
                        )
                        .into());
                    }
                    let (endpoint, pin) = restore_direct_workspace_for(
                        self.direct_pairing_directory(*scope),
                        None,
                        *scope,
                        &self.identity,
                        self.ways.clone(),
                    )
                    .await?
                    .ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::PermissionDenied,
                            "saved workspace pairing is missing",
                        )
                    })?;
                    let endpoint = match workspace {
                        Some(id) => endpoint.naming(Some(id.clone())),
                        None => endpoint,
                    };
                    let document = self.open_direct_document(*scope, &endpoint).await?;
                    self.select_direct(*scope, document, endpoint, pin)
                }
            }
        })
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "saved workspace startup deadline"))?
    }

    /// Takes a workspace a computer lists, asked for by its row, into what
    /// this device opens. Nothing happens for one it has or no computer
    /// lists.
    pub async fn remember_listed(&self, entry: &DesktopWorkspace) -> io::Result<()> {
        if self.history.contains(entry).await? {
            return Ok(());
        }
        let listed = self.computers.sidebar("").iter().any(|one| {
            one.workspaces
                .iter()
                .any(|(workspace, _)| workspace == entry)
        });
        if !listed {
            return Ok(());
        }
        match entry {
            DesktopWorkspace::Direct { scope, workspace } => {
                let directory = self.direct_pairing_directory(*scope);
                // A listed computer can have lost its pairing, which only a
                // new code repairs.
                let pin = DirectPairingPin::capture(&directory).map_err(|error| {
                    if error.kind() == io::ErrorKind::NotFound {
                        io::Error::new(
                            io::ErrorKind::PermissionDenied,
                            "saved workspace pairing is missing",
                        )
                    } else {
                        error
                    }
                })?;
                self.history
                    .remember_direct(*scope, workspace.clone(), pin, true)
                    .await?;
            }
            _ => {
                self.history.remember_open(entry.clone()).await?;
            }
        }
        Ok(())
    }

    fn ensure_open(&self) -> io::Result<()> {
        if self.closed {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "desktop workspace admission closed",
            ));
        }
        Ok(())
    }

    /// Use the device identity and shared navigation history for a prepared machine.
    pub async fn open_machine(
        &self,
        machine: &PreparedMachine,
        folder: &str,
        data_root: String,
        deadline: Instant,
    ) -> Result<MachineSelectedWorkspace, DocumentTransportError> {
        self.open_machine_folder(machine, folder, data_root, deadline, false)
            .await
    }

    pub(super) async fn open_machine_folder(
        &self,
        machine: &PreparedMachine,
        folder: &str,
        data_root: String,
        deadline: Instant,
        exact: bool,
    ) -> Result<MachineSelectedWorkspace, DocumentTransportError> {
        self.ensure_open()?;
        if machine.release_key() != self.release_key {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "machine release trust differs from desktop",
            )
            .into());
        }
        check_remote_folder(&data_root)?;
        let resolved = machine.resolve_workspace(folder, deadline).await?;
        if exact && resolved != folder {
            return Err(changed_workspace().into());
        }
        let folder = resolved;
        let location = DesktopWorkspace::Remote {
            target: machine.target().clone(),
            folder: folder.clone(),
        };
        let key = machine_recovery_key(&location, &data_root)?;
        let session = tokio::time::timeout_at(
            deadline,
            LocalDocumentSession::open_recoverable_window(
                self.identity.client_id().clone(),
                format!("machine-workspace-v1/{key}"),
                self.data.device.join("machine-documents").join(key),
            ),
        )
        .await
        .map_err(|_| {
            io::Error::new(io::ErrorKind::TimedOut, "machine recovery startup deadline")
        })??;
        let route = machine.endpoint(&folder, data_root.clone());
        let mut workspace = Box::pin(machine.open_workspace_for(
            folder,
            data_root,
            session,
            self.declaration.clone(),
            deadline,
        ))
        .await?;
        self.follow_machine(machine.target(), route).await?;
        let history = self.history.clone();
        workspace.track_history(async move { history.remember_open(location).await });
        Ok(workspace)
    }

    pub async fn open(
        &self,
        workspace: &Path,
    ) -> Result<LocalSelectedWorkspace, DocumentTransportError> {
        self.ensure_open()?;
        let paths = self.resolve_local(workspace).await?;
        self.open_local_paths(paths, LocalOpen::Start(None)).await
    }

    /// An explicit Start for the stopped epoch shown by the desktop.
    pub async fn start_stopped_local(
        &self,
        workspace: &Path,
        stopped: &WorkspaceStopped,
    ) -> Result<LocalSelectedWorkspace, DocumentTransportError> {
        self.ensure_open()?;
        let paths = self.resolve_local(workspace).await?;
        if paths.workspace() != workspace {
            return Err(changed_workspace().into());
        }
        Box::pin(self.open_local_paths(paths, LocalOpen::Start(Some(stopped.epoch.clone())))).await
    }

    async fn resolve_local(&self, workspace: &Path) -> io::Result<WorkspacePaths> {
        let workspace = workspace.to_owned();
        let data = self.data.clone();
        tokio::task::spawn_blocking(move || WorkspacePaths::new(&workspace, &data))
            .await
            .map_err(io::Error::other)?
            // Only the folder must exist; missing data directories are allowed.
            .map_err(|error| match error.kind() {
                io::ErrorKind::NotFound => FolderMissing.into(),
                _ => error,
            })
    }

    /// The engine this device starts runtimes with; `paths` is the folder it
    /// is for, if any.
    fn local_selection(
        &self,
        paths: Option<WorkspacePaths>,
    ) -> impl Fn() -> std::pin::Pin<
        Box<dyn std::future::Future<Output = io::Result<DeviceEnginePins>> + Send>,
    > + Send
    + Sync
    + 'static {
        let pins = self.pins.clone();
        let bundled = self.bundled_engine.clone();
        let release_key = self.release_key;
        move || {
            let pins = pins.clone();
            let bundled = bundled.clone();
            let paths = paths.clone();
            Box::pin(async move {
                if let Some(bundled) = bundled {
                    let deadline =
                        Instant::now().checked_add(bundled.timeout).ok_or_else(|| {
                            io::Error::new(
                                io::ErrorKind::InvalidInput,
                                "invalid bundled engine timeout",
                            )
                        })?;
                    pins.seed_bundled_archive(
                        paths,
                        bundled.archive,
                        bundled.legacy_asset_root,
                        release_key,
                        deadline,
                    )
                    .await?;
                }
                Ok(pins)
            })
        }
    }

    async fn open_local_paths(
        &self,
        paths: WorkspacePaths,
        open: LocalOpen,
    ) -> Result<LocalSelectedWorkspace, DocumentTransportError> {
        let recovery = self.data.device.join("documents").join(paths.runtime_id());
        let place = LocalPlace::serving(paths.clone()).await?;
        let selection = self.local_selection(Some(paths.clone()));
        let release_key = self.release_key;
        // An update of the computer under way finishes first.
        let held = match place.on_machine() {
            true => Some(self.computers.hold(cate_client::THIS_COMPUTER).await),
            false => None,
        };
        // Its own hold now stands for the launch's.
        if held.is_some() {
            self.settled();
        }
        // On the heap: a window opens workspaces deep in its own work.
        let opened = Box::pin(async {
            Ok::<_, DocumentTransportError>(match open {
                LocalOpen::Start(resume) => {
                    let start = LocalWorkspaceStart {
                        recovery,
                        resume,
                        bonjour_helper: None,
                        browser_passwords_keychain: false,
                        shell: None,
                    };
                    let mut workspace = self
                        .host
                        .open_selected_for(
                            &place,
                            selection,
                            release_key,
                            start,
                            self.declaration.clone(),
                            self.idle_grace,
                        )
                        .await?;
                    let history = self.history.clone();
                    workspace.track_history(async move {
                        history
                            .remember_open(DesktopWorkspace::Local(paths.workspace().to_owned()))
                            .await
                    });
                    workspace
                }
                // Nobody opened it, so it does not become the latest one.
                LocalOpen::Attach => {
                    LocalSelectedWorkspace::attach_selected(
                        &place,
                        selection,
                        release_key,
                        recovery,
                        self.declaration.clone(),
                        self.idle_grace,
                    )
                    .await?
                }
            })
        })
        .await;
        let mut workspace = match opened {
            Ok(workspace) => workspace,
            Err(error) => {
                *held_slot(&self.failed_start) = held;
                return Err(error);
            }
        };
        workspace.hold_computer(held);
        workspace.track_feed(self.feed_updates.clone());
        // The daemon runs now: the list connects to it without waiting.
        self.computers.wake(cate_client::THIS_COMPUTER);
        Ok(workspace)
    }
}

enum LocalOpen {
    /// Starts a runtime when none runs; one stopped on purpose only with its
    /// epoch.
    Start(Option<cate_model::EpochId>),
    /// Only a runtime that runs already.
    Attach,
}

pub struct PreparedWorkspace<'a> {
    pub machine: &'a PreparedMachine,
    pub data_root: String,
}

/// A saved entry opens the same driver used by the corresponding picker path.
pub enum DesktopWorkspaceConnection {
    Local(Box<LocalSelectedWorkspace>),
    Machine(Box<MachineSelectedWorkspace>),
    Direct(Box<DirectSelectedWorkspace>),
}

type HistoryWrite = Pin<Box<dyn Future<Output = io::Result<bool>> + Send>>;

/// A paired workspace driven by its existing runtime endpoint.
pub struct DirectSelectedWorkspace {
    scope: [u8; 32],
    workspace: Option<String>,
    /// Names what this device keeps of it, see `direct_storage`.
    storage: String,
    client: LocalReconnectSession,
    pub(super) pairing_pin: Option<DirectPairingPin>,
    history: Option<HistoryWrite>,
}

impl DirectSelectedWorkspace {
    pub async fn step(&mut self) -> Result<SelectedWorkspaceProgress, ReconnectError> {
        if matches!(self.client.state(), ReconnectState::Live { .. })
            && let Some(write) = &mut self.history
        {
            let result = write.await;
            self.history = None;
            self.pairing_pin = None;
            return Ok(SelectedWorkspaceProgress::HistoryRecorded(result));
        }
        self.client
            .step()
            .await
            .map(SelectedWorkspaceProgress::Connection)
    }
}

impl DesktopWorkspaceConnection {
    pub fn client(&self) -> Option<&LocalReconnectSession> {
        match self {
            Self::Local(workspace) => workspace.client(),
            Self::Machine(workspace) => workspace.client(),
            Self::Direct(workspace) => Some(&workspace.client),
        }
    }

    pub fn client_mut(&mut self) -> Option<&mut LocalReconnectSession> {
        match self {
            Self::Local(workspace) => workspace.client_mut(),
            Self::Machine(workspace) => workspace.client_mut(),
            Self::Direct(workspace) => Some(&mut workspace.client),
        }
    }

    /// Bind the exact pending update to a window showing this workspace.
    pub fn request_busy_update(
        &self,
        navigation: &mut DesktopNavigation,
        window: NonZeroU64,
    ) -> Option<DesktopBusyUpdate> {
        let request = navigation.request_scope(window)?;
        if !request.is_active() || !self.matches_workspace(request.workspace()) {
            return None;
        }
        let prompt = self.pending_busy_update()?;
        Some(DesktopBusyUpdate {
            request,
            prompt: prompt.clone(),
        })
    }

    /// Reconcile a displayed decision with the current connection and window.
    pub fn busy_update_is_current(&self, displayed: &DesktopBusyUpdate) -> bool {
        displayed.request.is_active()
            && self.matches_workspace(displayed.request.workspace())
            && self.pending_busy_update() == Some(&displayed.prompt)
    }

    /// Consume the displayed decision. The workspace driver checks the exact
    /// connection, epoch and release again before scheduling an update.
    pub fn answer_busy_update(
        &mut self,
        host: &LocalWorkspaceHost,
        displayed: DesktopBusyUpdate,
        approved: bool,
    ) -> io::Result<()> {
        if !self.busy_update_is_current(&displayed) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "busy update window request expired",
            ));
        }
        self.decide_pending_busy_update(host, &displayed.prompt, approved)
    }

    /// A terminal connection failure the shell should show with a retry.
    pub fn connection_problem(&self) -> Option<crate::ConnectionProblem> {
        match self {
            Self::Local(workspace) => workspace.connection_problem(),
            Self::Machine(workspace) => workspace.connection_problem(),
            Self::Direct(workspace) => workspace.client.connection_problem(),
        }
    }

    pub(super) fn pending_busy_update(&self) -> Option<&BusyUpdatePrompt> {
        match self {
            Self::Local(workspace) => workspace.busy_update_prompt(),
            Self::Machine(workspace) => workspace.busy_update_prompt(),
            Self::Direct(_) => None,
        }
    }

    pub(super) fn decide_pending_busy_update(
        &mut self,
        host: &LocalWorkspaceHost,
        prompt: &BusyUpdatePrompt,
        approved: bool,
    ) -> io::Result<()> {
        match self {
            Self::Local(workspace) => workspace.decide_busy_update(host, prompt, approved),
            Self::Machine(workspace) => workspace.decide_busy_update(prompt, approved),
            Self::Direct(_) => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "updates of Cate belong to its computer",
            )),
        }
    }

    pub fn location(&self) -> DesktopWorkspace {
        match self {
            Self::Local(workspace) => {
                DesktopWorkspace::Local(workspace.workspace_path().to_owned())
            }
            Self::Machine(workspace) => {
                let (target, folder) = workspace.workspace_location();
                DesktopWorkspace::Remote {
                    target: target.clone(),
                    folder: folder.to_owned(),
                }
            }
            Self::Direct(workspace) => DesktopWorkspace::Direct {
                scope: workspace.scope,
                workspace: workspace.workspace.clone(),
            },
        }
    }

    pub(super) fn matches_workspace(&self, entry: &DesktopWorkspace) -> bool {
        match (self, entry) {
            (Self::Local(workspace), DesktopWorkspace::Local(path)) => {
                workspace.workspace_path() == path
            }
            (Self::Machine(workspace), DesktopWorkspace::Remote { target, folder }) => {
                workspace.workspace_location() == (target, folder.as_str())
            }
            (Self::Direct(selected), DesktopWorkspace::Direct { scope, workspace }) => {
                selected.scope == *scope && selected.workspace == *workspace
            }
            _ => false,
        }
    }

    pub async fn step(
        &mut self,
        host: &LocalWorkspaceHost,
    ) -> Result<SelectedWorkspaceProgress, ReconnectError> {
        match self {
            Self::Local(workspace) => Box::pin(workspace.step(host)).await,
            Self::Machine(workspace) => Box::pin(workspace.step()).await,
            Self::Direct(workspace) => workspace.step().await,
        }
    }
}

/// A displayed busy-runtime update decision owned by one workspace window.
pub struct DesktopBusyUpdate {
    request: DesktopWindowRequest,
    prompt: BusyUpdatePrompt,
}

impl DesktopBusyUpdate {
    /// The versions and the approval behind the question.
    pub fn prompt(&self) -> &BusyUpdatePrompt {
        &self.prompt
    }

    /// A closed selection withdraws the dialog without approving an update.
    pub async fn withdrawn(&mut self) {
        self.request.withdrawn().await;
    }
}

fn changed_workspace() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "saved workspace now resolves to a different folder",
    )
}

#[cfg(test)]
mod browser_profile_tests {
    use super::*;
    use cate_test_support::TestRun;
    use cate_transport::machine::{MachineTarget, SshTarget};
    use std::{collections::BTreeSet, fs, os::unix::fs::symlink};

    #[test]
    fn browser_profile_reuses_the_canonical_local_workspace_on_reopen() {
        let fixture = TestRun::new().unwrap();
        let data = DataPaths::new(&fixture.root().join("data")).unwrap();
        let workspace = fixture.root().join("workspace");
        let neighbor = fixture.root().join("neighbor");
        let alias = fixture.root().join("alias");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&neighbor).unwrap();
        symlink(&workspace, &alias).unwrap();

        let local = |path| {
            let paths = WorkspacePaths::new(path, &data).unwrap();
            BrowserProfileScope::Local(paths.runtime_id())
                .directory(&data.device)
                .unwrap()
        };
        let first = local(&workspace);
        assert_eq!(first, local(&workspace));
        assert_eq!(first, local(&alias));
        assert_ne!(first, local(&neighbor));
        assert_eq!(first.parent(), Some(data.device.join("browser").as_path()));
        assert!(
            first
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("local-")
        );
    }

    #[test]
    fn browser_profile_separates_direct_scopes_and_machine_workspaces() {
        let fixture = TestRun::new().unwrap();
        let device = fixture.root().join("device");
        let direct = |scope| {
            BrowserProfileScope::Direct(&direct_storage(scope, None))
                .directory(&device)
                .unwrap()
        };
        // Two workspaces of one computer keep their own.
        let of = |id| {
            BrowserProfileScope::Direct(&direct_storage([1; 32], Some(id)))
                .directory(&device)
                .unwrap()
        };
        assert_eq!(of("one"), of("one"));
        assert_ne!(of("one"), of("two"));
        assert_ne!(of("one"), direct([1; 32]));
        let machine = |destination: &str, folder: &str, data_root: &str| {
            BrowserProfileScope::Machine {
                location: DesktopWorkspace::Remote {
                    target: MachineTarget::Ssh(SshTarget {
                        destination: destination.into(),
                        port: None,
                        identity_file: None,
                        jump: None,
                    }),
                    folder: folder.into(),
                },
                data_root,
            }
            .directory(&device)
            .unwrap()
        };
        let direct_profile = direct([1; 32]);
        assert_eq!(direct_profile, direct([1; 32]));
        let machine_profile = machine("host-a", "/workspace", "/data");
        assert_eq!(machine_profile, machine("host-a", "/workspace", "/data"));

        let profiles = BTreeSet::from([
            direct_profile,
            direct([2; 32]),
            machine_profile,
            machine("host-b", "/workspace", "/data"),
            machine("host-a", "/neighbor", "/data"),
            machine("host-a", "/workspace", "/other-data"),
        ]);
        assert_eq!(profiles.len(), 6);
        let browser = device.join("browser");
        assert!(
            profiles
                .iter()
                .all(|path| path.parent() == Some(browser.as_path()))
        );
    }
}
