use super::navigation::{DesktopNavigation, SidebarEntry, WorkspaceSidebar};
use crate::direct_pairing::{DirectPairingPin, forget_direct_pairing};
use cate_client::{MAX_WORKSPACE_HISTORY, WorkspaceHistory};
use cate_foundation::retry_file_lock;
use cate_foundation::{FileLockMode, JsonStore, PrivateFileLock};
use cate_protocol::{machine_folders::canonical_machine_path, runtime_rpc::valid_machine_name};
use cate_transport::machine::MachineTarget;
use serde::{Deserialize, Serialize};
use std::{
    ffi::{OsStr, OsString},
    io,
    os::unix::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::sync::{Semaphore, watch};

const MAX_PATH_BYTES: usize = 4096;
const MAX_TARGET_BYTES: usize = 8192;
const MAX_BYTES: usize =
    2 * MAX_WORKSPACE_HISTORY * (MAX_PATH_BYTES * 6 + MAX_TARGET_BYTES * 2 + 128) + 256;
const LOCK_WAIT: Duration = Duration::from_millis(250);
const LOCK_FILE: &str = "local-workspace-history.lock";

#[derive(Debug)]
pub(super) struct SavedWorkspaceForgotten;

impl std::fmt::Display for SavedWorkspaceForgotten {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("workspace was forgotten while reopening")
    }
}

impl std::error::Error for SavedWorkspaceForgotten {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesktopWorkspace {
    Local(PathBuf),
    Remote {
        target: MachineTarget,
        folder: String,
    },
    /// A workspace of a paired computer; `scope` names the computer and
    /// `workspace` is the id it gave the folder (none for a folder's own
    /// runtime).
    Direct {
        scope: [u8; 32],
        workspace: Option<String>,
    },
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
struct NativePath(Vec<u8>);

impl NativePath {
    fn new(path: &Path) -> io::Result<Self> {
        let path = Self(path.as_os_str().as_bytes().to_vec());
        if !path.valid() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid local workspace history path",
            ));
        }
        Ok(path)
    }

    fn valid(&self) -> bool {
        let path = Path::new(OsStr::from_bytes(&self.0));
        !self.0.contains(&0)
            && self.0.len() <= MAX_PATH_BYTES
            && path.is_absolute()
            && !path
                .components()
                .any(|part| part == std::path::Component::ParentDir)
            && path.components().collect::<PathBuf>().as_os_str() == path.as_os_str()
    }

    fn to_path(&self) -> PathBuf {
        OsString::from_vec(self.0.clone()).into()
    }
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
enum StoredTarget {
    Ssh { command: String },
    Wsl { distribution: String },
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RemoteLocation {
    target: StoredTarget,
    folder: String,
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DirectLocation {
    scope: [u8; 32],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    workspace: Option<String>,
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(untagged)]
enum Location {
    Local(NativePath),
    Remote(RemoteLocation),
    Direct(DirectLocation),
}

impl Location {
    fn encode(workspace: &DesktopWorkspace) -> io::Result<Self> {
        match workspace {
            DesktopWorkspace::Local(path) => Ok(Self::Local(NativePath::new(path)?)),
            DesktopWorkspace::Direct { scope, workspace } => Ok(Self::Direct(DirectLocation {
                scope: *scope,
                workspace: workspace.clone(),
            })),
            DesktopWorkspace::Remote { target, folder } => {
                target.validate()?;
                check_remote_folder(folder)?;
                let target = match target {
                    MachineTarget::Ssh(target) => StoredTarget::Ssh {
                        command: target.format_command()?,
                    },
                    MachineTarget::Wsl { distribution } => StoredTarget::Wsl {
                        distribution: distribution.clone(),
                    },
                };
                let remote = RemoteLocation {
                    target,
                    folder: folder.clone(),
                };
                remote.decode()?;
                Ok(Self::Remote(remote))
            }
        }
    }

    fn decode(&self) -> io::Result<DesktopWorkspace> {
        match self {
            Self::Local(path) if path.valid() => Ok(DesktopWorkspace::Local(path.to_path())),
            Self::Local(_) => Err(invalid("invalid local history path")),
            Self::Remote(remote) => remote.decode(),
            Self::Direct(direct) => Ok(DesktopWorkspace::Direct {
                scope: direct.scope,
                workspace: direct.workspace.clone(),
            }),
        }
    }

    fn format(&self) -> u32 {
        match self {
            Self::Local(_) => 1,
            Self::Remote(_) => 2,
            Self::Direct(_) => 3,
        }
    }
}

/// A workspace reads and writes as its history entry does.
impl Serialize for DesktopWorkspace {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        Location::encode(self)
            .map_err(serde::ser::Error::custom)?
            .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for DesktopWorkspace {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Location::deserialize(deserializer)?
            .decode()
            .map_err(serde::de::Error::custom)
    }
}

impl RemoteLocation {
    fn decode(&self) -> io::Result<DesktopWorkspace> {
        check_remote_folder(&self.folder)?;
        let target = match &self.target {
            StoredTarget::Ssh { command } if command.len() <= MAX_TARGET_BYTES => {
                let target: cate_transport::machine::SshTarget = command.parse()?;
                if target.format_command()? != *command {
                    return Err(invalid("noncanonical workspace history SSH target"));
                }
                MachineTarget::Ssh(target)
            }
            StoredTarget::Wsl { distribution } if distribution.len() <= MAX_TARGET_BYTES => {
                MachineTarget::Wsl {
                    distribution: distribution.clone(),
                }
            }
            _ => {
                return Err(invalid(
                    "workspace history machine target exceeds its limit",
                ));
            }
        };
        target.validate()?;
        Ok(DesktopWorkspace::Remote {
            target,
            folder: self.folder.clone(),
        })
    }
}

pub(super) fn check_remote_folder(folder: &str) -> io::Result<()> {
    if !canonical_machine_path(folder) {
        return Err(invalid("invalid canonical remote workspace folder"));
    }
    Ok(())
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

pub(super) fn machine_recovery_key(
    workspace: &DesktopWorkspace,
    data_root: &str,
) -> io::Result<String> {
    let location = Location::encode(workspace)?;
    let mut message = b"cate-machine-workspace-recovery-v1\0".to_vec();
    serde_json::to_writer(&mut message, &(location, data_root)).map_err(io::Error::other)?;
    Ok(cate_foundation::sha256_hex(&message))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    format: u32,
    history: WorkspaceHistory<Location>,
}

/// Names a person gave workspaces (legacy `WorkspaceRow` rename), kept
/// beside the history so a renamed row keeps its name across launches.
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredNames {
    names: Vec<(Location, String)>,
}

/// The longest workspace name, in characters.
pub const MAX_WORKSPACE_NAME: usize = 128;
const MAX_NAMES_BYTES: usize = 256 * 1024;

const NAMES_FILE: &str = "workspace-names.json";
/// The computers paired workspaces run on, as their runtimes last said.
const COMPUTERS_FILE: &str = "workspace-computers.json";

fn names_store(directory: &Path, file: &str) -> io::Result<JsonStore<StoredNames>> {
    JsonStore::new(
        &directory.join(file),
        MAX_NAMES_BYTES,
        |state: &StoredNames| {
            state.names.len() <= MAX_WORKSPACE_HISTORY
                && state.names.iter().all(|(location, name)| {
                    location.decode().is_ok()
                        && !name.trim().is_empty()
                        && name.chars().count() <= MAX_WORKSPACE_NAME
                })
        },
    )
    .map_err(io::Error::other)
}

/// Snapshot for the Unix desktop picker and workspace list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceHistorySnapshot {
    pub recent: Vec<DesktopWorkspace>,
    pub sidebar: Vec<DesktopWorkspace>,
}

impl WorkspaceHistorySnapshot {
    /// The workspace the launch window reopens (legacy `restoreLastWorkspace`):
    /// the most recently opened one, while the sidebar still lists it.
    pub fn launch_workspace(&self) -> Option<&DesktopWorkspace> {
        self.recent
            .first()
            .filter(|workspace| self.sidebar.contains(workspace))
    }
}

#[derive(Clone)]
pub struct DeviceWorkspaceHistory {
    directory: PathBuf,
    worker: Arc<Semaphore>,
    sidebar: Arc<WorkspaceSidebar>,
}

impl DeviceWorkspaceHistory {
    pub(super) fn new(directory: PathBuf) -> Self {
        Self {
            directory,
            worker: Arc::new(Semaphore::new(1)),
            sidebar: Arc::new(WorkspaceSidebar::new()),
        }
    }

    pub async fn list(&self) -> io::Result<WorkspaceHistorySnapshot> {
        let publisher = Arc::clone(&self.sidebar);
        self.run(move |_, state| {
            let sidebar = decode_sidebar(&state)?;
            let recent = decode_valid(state.history.recent());
            publisher.publish(sidebar.clone())?;
            Ok(WorkspaceHistorySnapshot { recent, sidebar })
        })
        .await
    }

    /// The names given to workspaces, by workspace.
    pub async fn names(&self) -> io::Result<Vec<(DesktopWorkspace, String)>> {
        self.stored_names(NAMES_FILE).await
    }

    /// The computers paired workspaces run on, by workspace.
    pub async fn computers(&self) -> io::Result<Vec<(DesktopWorkspace, String)>> {
        let mut computers = self.stored_names(COMPUTERS_FILE).await?;
        computers.retain(|(_, name)| valid_machine_name(name));
        Ok(computers)
    }

    /// Keeps the name a listed paired workspace's runtime gave its computer.
    /// True when it was not known yet.
    pub async fn remember_computer(
        &self,
        workspace: &DesktopWorkspace,
        name: &str,
    ) -> io::Result<bool> {
        let location = Location::encode(workspace)?;
        if !matches!(location, Location::Direct(_)) || !valid_machine_name(name) {
            return Err(invalid("not a paired workspace's computer"));
        }
        let entry = (location, name.to_owned());
        let directory = self.directory.clone();
        self.run(move |_, state| {
            let recent = state.history.recent();
            let mut store = names_store(&directory, COMPUTERS_FILE)?;
            let mut stored = store
                .load_strict()
                .map_err(io::Error::other)?
                .unwrap_or_default();
            if stored.names.contains(&entry) || !recent.contains(&entry.0) {
                return Ok(false);
            }
            // Forgotten workspaces leave with the next change.
            stored
                .names
                .retain(|(known, _)| *known != entry.0 && recent.contains(known));
            stored.names.push(entry);
            store.save(&stored).map_err(io::Error::other)?;
            Ok(true)
        })
        .await
    }

    async fn stored_names(
        &self,
        file: &'static str,
    ) -> io::Result<Vec<(DesktopWorkspace, String)>> {
        let directory = self.directory.clone();
        self.run(move |_, _| {
            let names = names_store(&directory, file)?
                .load_strict()
                .map_err(io::Error::other)?
                .unwrap_or_default();
            names
                .names
                .iter()
                .map(|(location, name)| Ok((location.decode()?, name.clone())))
                .collect()
        })
        .await
    }

    /// Gives `workspace` a name; a blank name restores its folder name.
    pub async fn rename(&self, workspace: &DesktopWorkspace, name: &str) -> io::Result<()> {
        let location = Location::encode(workspace)?;
        let name = name.trim().to_owned();
        if name.chars().count() > MAX_WORKSPACE_NAME {
            return Err(invalid("workspace name exceeds its limit"));
        }
        let directory = self.directory.clone();
        self.run(move |_, _| {
            let mut store = names_store(&directory, NAMES_FILE)?;
            let mut names = store
                .load_strict()
                .map_err(io::Error::other)?
                .unwrap_or_default();
            names.names.retain(|(named, _)| *named != location);
            if !name.is_empty() {
                names.names.push((location, name));
            }
            if names.names.len() > MAX_WORKSPACE_HISTORY {
                return Err(invalid("too many workspace names"));
            }
            store.save(&names).map_err(io::Error::other)
        })
        .await
    }

    pub(super) async fn navigation(&self) -> io::Result<DesktopNavigation> {
        let navigation = self.observe_navigation();
        self.list().await?;
        Ok(navigation)
    }

    pub(super) fn observe_navigation(&self) -> DesktopNavigation {
        DesktopNavigation::new(self.sidebar.subscribe())
    }

    pub(super) fn owns_sidebar(&self, sidebar: &watch::Receiver<Vec<SidebarEntry>>) -> bool {
        self.sidebar.subscribe().same_channel(sidebar)
    }

    pub(super) fn close_navigation(&self) -> io::Result<()> {
        self.sidebar.close()
    }

    pub(super) async fn contains(&self, workspace: &DesktopWorkspace) -> io::Result<bool> {
        let entry = Location::encode(workspace)?;
        self.run(move |_, state| Ok(state.history.recent().contains(&entry)))
            .await
    }

    pub async fn close(&self, workspace: &DesktopWorkspace) -> io::Result<bool> {
        let path = Location::encode(workspace)?;
        self.edit(move |history| Ok(history.close(&path))).await
    }

    pub async fn restore(&self, workspace: &DesktopWorkspace) -> io::Result<bool> {
        let path = Location::encode(workspace)?;
        require_history_only(&path)?;
        self.edit(move |history| Ok(history.restore(&path))).await
    }

    pub async fn forget(&self, workspace: &DesktopWorkspace) -> io::Result<bool> {
        let path = Location::encode(workspace)?;
        require_history_only(&path)?;
        self.edit(move |history| Ok(history.forget(&path))).await
    }

    pub(super) async fn forget_entry(&self, workspace: &DesktopWorkspace) -> io::Result<bool> {
        let path = Location::encode(workspace)?;
        self.edit(move |history| Ok(history.forget(&path))).await
    }

    pub async fn forget_closed(&self, workspace: &DesktopWorkspace) -> io::Result<bool> {
        let path = Location::encode(workspace)?;
        require_history_only(&path)?;
        self.edit(move |history| {
            if history.sidebar().contains(&path) {
                return Ok(false);
            }
            Ok(history.forget(&path))
        })
        .await
    }

    pub(super) async fn forget_closed_direct(
        &self,
        scope: [u8; 32],
        workspace: Option<String>,
        pairing: PathBuf,
        device: [u8; 44],
    ) -> io::Result<bool> {
        let location = Location::Direct(DirectLocation { scope, workspace });
        self.edit(move |history| {
            if history.sidebar().contains(&location) {
                return Ok(false);
            }
            // A failed history write leaves an inert recent that can be forgotten again.
            // The pairing is the computer's: it goes with its last entry.
            let others = history.recent().iter().any(|entry| {
                *entry != location
                    && matches!(entry, Location::Direct(other) if other.scope == scope)
            });
            let removed_pin = !others && forget_direct_pairing(&pairing, scope, &device)?;
            Ok(history.forget(&location) || removed_pin)
        })
        .await
    }

    pub async fn reorder(&self, sidebar: &[DesktopWorkspace]) -> io::Result<bool> {
        if sidebar.len() > MAX_WORKSPACE_HISTORY {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "workspace sidebar order exceeds its limit",
            ));
        }
        let order = sidebar
            .iter()
            .map(Location::encode)
            .collect::<io::Result<_>>()?;
        self.edit(move |history| {
            history
                .reorder(order)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))
        })
        .await
    }

    pub(super) async fn remember_open(&self, workspace: DesktopWorkspace) -> io::Result<bool> {
        let path = Location::encode(&workspace)?;
        require_history_only(&path)?;
        self.edit(move |history| history.remember_open(path).map_err(io::Error::other))
            .await
    }

    /// Lists a local folder whose open was refused because it overlaps a
    /// running workspace (legacy: an opened folder is listed before it
    /// connects), so its connection card stays until it is closed.
    pub async fn remember_refused(&self, workspace: DesktopWorkspace) -> io::Result<bool> {
        if !matches!(workspace, DesktopWorkspace::Local(_)) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "only a local folder can be refused for overlap",
            ));
        }
        self.remember_open(workspace).await
    }

    pub(super) async fn remember_saved_open(
        &self,
        workspace: DesktopWorkspace,
    ) -> io::Result<bool> {
        let path = Location::encode(&workspace)?;
        require_history_only(&path)?;
        self.edit(move |history| {
            // Read membership and publish under the same history lock as Forget.
            if !history.recent().contains(&path) {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    SavedWorkspaceForgotten,
                ));
            }
            history.remember_open(path).map_err(io::Error::other)
        })
        .await
    }

    pub(super) async fn remember_direct(
        &self,
        scope: [u8; 32],
        workspace: Option<String>,
        pin: DirectPairingPin,
        opened: bool,
    ) -> io::Result<bool> {
        self.edit_pairing(Some(pin), move |history| {
            let location = Location::Direct(DirectLocation { scope, workspace });
            if !opened && history.recent().contains(&location) {
                return Ok(false);
            }
            let changed = history
                .remember_open(location.clone())
                .map_err(io::Error::other)?;
            if !opened {
                history.close(&location);
            }
            Ok(changed)
        })
        .await
    }

    pub(super) async fn drain(&self) -> io::Result<()> {
        let _permit = self.worker.acquire().await.map_err(io::Error::other)?;
        Ok(())
    }

    async fn edit(
        &self,
        apply: impl FnOnce(&mut WorkspaceHistory<Location>) -> io::Result<bool> + Send + 'static,
    ) -> io::Result<bool> {
        self.edit_pairing(None, apply).await
    }

    async fn edit_pairing(
        &self,
        pin: Option<DirectPairingPin>,
        apply: impl FnOnce(&mut WorkspaceHistory<Location>) -> io::Result<bool> + Send + 'static,
    ) -> io::Result<bool> {
        let publisher = Arc::clone(&self.sidebar);
        self.run(move |store, mut state| {
            let _pairing = pin
                .as_ref()
                .map(|pin| retry_file_lock(LOCK_WAIT, || pin.lock_current()))
                .transpose()?;
            if apply(&mut state.history)? {
                state.format = state
                    .history
                    .recent()
                    .iter()
                    .map(Location::format)
                    .max()
                    .unwrap_or(2)
                    .max(2);
                let sidebar = decode_sidebar(&state)?;
                store.save(&state).map_err(io::Error::other)?;
                publisher.publish(sidebar)?;
                return Ok(true);
            }
            Ok(false)
        })
        .await
    }

    async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut JsonStore<Stored>, Stored) -> io::Result<T> + Send + 'static,
    ) -> io::Result<T> {
        let permit = self
            .worker
            .clone()
            .acquire_owned()
            .await
            .map_err(io::Error::other)?;
        let directory = self.directory.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let lock_path = directory.join(LOCK_FILE);
            let _lock = retry_file_lock(LOCK_WAIT, || {
                PrivateFileLock::try_acquire(&lock_path, FileLockMode::Exclusive)
            })?;
            let mut store = JsonStore::new(
                &directory.join("local-workspace-history.json"),
                MAX_BYTES,
                |state: &Stored| {
                    // A row that does not decode (an external edit) is
                    // skipped when listed instead of failing the whole read.
                    (1..=3).contains(&state.format)
                        && state.history.valid(|entry| entry.format() <= state.format)
                },
            )
            .map_err(io::Error::other)?;
            let state = store
                .load_strict()
                .map_err(io::Error::other)?
                .unwrap_or_else(|| Stored {
                    format: 2,
                    history: WorkspaceHistory::default(),
                });
            work(&mut store, state)
        })
        .await
        .map_err(io::Error::other)?
    }
}

fn require_history_only(location: &Location) -> io::Result<()> {
    if matches!(location, Location::Direct(_)) {
        return Err(invalid(
            "Direct workspace changes require its pairing owner",
        ));
    }
    Ok(())
}

fn decode_sidebar(state: &Stored) -> io::Result<Vec<DesktopWorkspace>> {
    Ok(decode_valid(state.history.sidebar()))
}

/// The workspaces of the rows that decode; malformed rows stay stored.
fn decode_valid(locations: &[Location]) -> Vec<DesktopWorkspace> {
    locations
        .iter()
        .filter_map(|location| location.decode().ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;
    use std::time::Instant;

    #[tokio::test]
    async fn launch_reopens_the_last_opened_workspace_while_it_is_listed() {
        let fixture = TestRun::new().unwrap();
        let history = DeviceWorkspaceHistory::new(fixture.root().to_owned());
        let first = DesktopWorkspace::Local(fixture.root().join("first"));
        let last = DesktopWorkspace::Local(fixture.root().join("last"));
        assert_eq!(history.list().await.unwrap().launch_workspace(), None);
        history.remember_open(first.clone()).await.unwrap();
        history.remember_open(last.clone()).await.unwrap();
        assert_eq!(
            history.list().await.unwrap().launch_workspace(),
            Some(&last)
        );
        // Showing a listed workspace again makes it the last one.
        history.remember_saved_open(first.clone()).await.unwrap();
        assert_eq!(
            history.list().await.unwrap().launch_workspace(),
            Some(&first)
        );
        // A closed last workspace leaves the launch window on Welcome.
        history.close(&first).await.unwrap();
        assert_eq!(history.list().await.unwrap().launch_workspace(), None);
    }

    #[tokio::test]
    async fn changing_the_launch_workspace_preserves_the_device_frame_and_theme() {
        use crate::{AppearancePreferences, DesktopDevice, DesktopDeviceConfig, DesktopUiState};
        use cate_foundation::{SigningKey, prepare_private_directory};

        let fixture = TestRun::new().unwrap();
        let data = fixture.root().join("device-data");
        let engines = fixture.root().join("engines");
        prepare_private_directory(&engines).unwrap();
        let (signer, _) = SigningKey::generate().unwrap();
        let config = || DesktopDeviceConfig {
            data_root: data.clone(),
            engine_root: engines.clone(),
            release_key: *signer.public_key(),
            client_name: "Launch preferences fixture".into(),
            client_features: Vec::new(),
            idle_grace: Duration::from_secs(5),
            feed: None,
            bundled_engine: None,
        };
        let original = DesktopWorkspace::Local(fixture.root().join("previous"));
        let selected = DesktopWorkspace::Local(fixture.root().join("w"));
        let ui = DesktopUiState {
            main_window_bounds: Some([1.0, 2.0, 800.0, 600.0]),
            ..DesktopUiState::default()
        };
        let appearance = AppearancePreferences {
            active: "graphite".into(),
            ..AppearancePreferences::default()
        };
        let mut device = DesktopDevice::open(config()).await.unwrap();
        let workspaces = device.workspaces();
        workspaces.save_ui_state(ui.clone()).await.unwrap();
        workspaces
            .save_appearance_preferences(appearance.clone())
            .await
            .unwrap();
        let history = workspaces.history();
        assert!(history.remember_open(original.clone()).await.unwrap());
        assert_eq!(
            history.list().await.unwrap().launch_workspace(),
            Some(&original)
        );

        assert!(history.remember_open(selected.clone()).await.unwrap());
        let invalid = DesktopUiState {
            main_window_bounds: Some([0.0, 0.0, 1.0, 1.0]),
            ..ui.clone()
        };
        assert_eq!(
            workspaces.save_ui_state(invalid).await.unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        assert!(device.finish_exit().await.unwrap().is_empty());
        drop(device);

        let mut reopened = DesktopDevice::open(config()).await.unwrap();
        let workspaces = reopened.workspaces();
        assert_eq!(
            workspaces
                .history()
                .list()
                .await
                .unwrap()
                .launch_workspace(),
            Some(&selected)
        );
        assert_eq!(workspaces.ui_state().await.unwrap(), ui);
        assert_eq!(
            workspaces.appearance_preferences().await.unwrap(),
            appearance
        );
        assert!(reopened.finish_exit().await.unwrap().is_empty());
    }

    async fn remember_open_pairing(
        history: &DeviceWorkspaceHistory,
        fixture: &Path,
        scope: u8,
        runtime_key: &[u8; 44],
        device_key: &[u8; 44],
    ) -> DesktopWorkspace {
        let directory = fixture.join(format!("pairing-{scope}"));
        cate_foundation::prepare_private_directory(&directory).unwrap();
        let lease =
            PrivateFileLock::try_acquire(&directory.join("pairing.lock"), FileLockMode::Exclusive)
                .unwrap();
        let scope = [scope; 32];
        let mut store = JsonStore::new(
            &directory.join("pairing.json"),
            4096,
            |_: &serde_json::Value| true,
        )
        .unwrap();
        assert!(store.load_strict().unwrap().is_none());
        store
            .save(&serde_json::json!({
                "format": 1,
                "workspace": scope,
                "runtime_key": runtime_key.as_slice(),
                "device_key": device_key.as_slice(),
                "direct": "127.0.0.1:1234"
            }))
            .unwrap();
        drop(lease);
        let pin = DirectPairingPin::capture(&directory).unwrap();
        assert!(
            history
                .remember_direct(scope, None, pin, true)
                .await
                .unwrap()
        );
        DesktopWorkspace::Direct {
            scope,
            workspace: None,
        }
    }

    #[tokio::test]
    #[ignore = "gap: workspace-sidebar-first-machine-group-order"]
    async fn interleaved_saved_workspaces_coalesce_in_first_machine_order() {
        let fixture = TestRun::new().unwrap();
        let history = DeviceWorkspaceHistory::new(fixture.root().to_owned());
        let (runtime, _) = cate_foundation::SigningKey::generate().unwrap();
        let (device, _) = cate_foundation::SigningKey::generate().unwrap();
        let ssh = |folder: &str| DesktopWorkspace::Remote {
            target: MachineTarget::Ssh("ssh box".parse().unwrap()),
            folder: folder.into(),
        };
        let local = |folder| DesktopWorkspace::Local(fixture.root().join(folder));
        let ssh_first = ssh("/a");
        let ssh_second = ssh("/b");
        let local_first = local("x");
        let local_second = local("y");
        assert!(history.remember_open(ssh_first.clone()).await.unwrap());
        assert!(history.remember_open(local_first.clone()).await.unwrap());
        let pair_first = remember_open_pairing(
            &history,
            fixture.root(),
            1,
            runtime.public_key(),
            device.public_key(),
        )
        .await;
        assert!(history.remember_open(ssh_second.clone()).await.unwrap());
        assert!(history.remember_open(local_second.clone()).await.unwrap());
        let pair_second = remember_open_pairing(
            &history,
            fixture.root(),
            2,
            runtime.public_key(),
            device.public_key(),
        )
        .await;
        drop(history);

        let reopened = DeviceWorkspaceHistory::new(fixture.root().to_owned());
        let listed = reopened.list().await.unwrap().sidebar;
        assert_eq!(
            listed,
            [
                ssh_first,
                ssh_second,
                local_first,
                local_second,
                pair_first,
                pair_second
            ],
            "workspace sidebar entries should coalesce by the earliest machine occurrence"
        );
    }

    #[tokio::test]
    #[ignore = "gap: workspace-sidebar-unnamed-paired-group"]
    async fn unnamed_paired_workspaces_share_their_first_list_group() {
        let fixture = TestRun::new().unwrap();
        let history = DeviceWorkspaceHistory::new(fixture.root().to_owned());
        let (first_runtime, _) = cate_foundation::SigningKey::generate().unwrap();
        let (second_runtime, _) = cate_foundation::SigningKey::generate().unwrap();
        let (device, _) = cate_foundation::SigningKey::generate().unwrap();
        let first = remember_open_pairing(
            &history,
            fixture.root(),
            1,
            first_runtime.public_key(),
            device.public_key(),
        )
        .await;
        // The current Direct location has no field for a reported machine.
        // Leave the distinct native SSH machine between the two unknown scopes.
        let studio = DesktopWorkspace::Remote {
            target: MachineTarget::Ssh("ssh studio".parse().unwrap()),
            folder: "/workspace".into(),
        };
        assert!(history.remember_open(studio.clone()).await.unwrap());
        let second = remember_open_pairing(
            &history,
            fixture.root(),
            3,
            second_runtime.public_key(),
            device.public_key(),
        )
        .await;
        drop(history);

        let reopened = DeviceWorkspaceHistory::new(fixture.root().to_owned());
        let listed = reopened.list().await.unwrap().sidebar;
        let named_scope = [2u8; 32];
        let paired_name_is_representable = serde_json::from_value::<Location>(serde_json::json!({
            "scope": named_scope,
            "machineName": "studio"
        }))
        .is_ok();
        assert_eq!(
            (listed, paired_name_is_representable),
            (vec![first, second, studio], true),
            "unknown paired scopes should appear together and named paired machines should be representable"
        );
    }

    #[tokio::test]
    async fn history_operations_queued_for_one_owner_are_applied_in_call_order() {
        let fixture = TestRun::new().unwrap();
        let history = DeviceWorkspaceHistory::new(fixture.root().to_owned());
        let workspace = DesktopWorkspace::Local(fixture.root().join("workspace"));
        let occupied = history.worker.acquire().await.unwrap();

        let (opened, closed, restored, ()) = tokio::join!(
            biased;
            history.remember_open(workspace.clone()),
            history.close(&workspace),
            history.restore(&workspace),
            async { drop(occupied) }
        );
        assert!(opened.unwrap());
        assert!(closed.unwrap());
        assert!(restored.unwrap());
        assert_eq!(history.list().await.unwrap().sidebar, [workspace]);
    }

    #[tokio::test]
    async fn a_rejected_history_operation_releases_the_next_queued_operation() {
        let fixture = TestRun::new().unwrap();
        let history = DeviceWorkspaceHistory::new(fixture.root().to_owned());
        let workspace = DesktopWorkspace::Local(fixture.root().join("workspace"));
        let order = [workspace.clone()];
        let occupied = history.worker.acquire().await.unwrap();

        let (rejected, opened, ()) = tokio::join!(
            biased;
            history.reorder(&order),
            history.remember_open(workspace.clone()),
            async { drop(occupied) }
        );
        assert_eq!(rejected.unwrap_err().kind(), io::ErrorKind::InvalidInput);
        assert!(opened.unwrap());
        assert_eq!(history.list().await.unwrap().sidebar, [workspace]);
    }

    #[tokio::test]
    async fn separate_device_history_owners_make_progress_independently() {
        let first = TestRun::new().unwrap();
        let second = TestRun::new().unwrap();
        let first_history = DeviceWorkspaceHistory::new(first.root().to_owned());
        let second_history = DeviceWorkspaceHistory::new(second.root().to_owned());
        let workspaces = [
            DesktopWorkspace::Local(first.root().join("workspace")),
            DesktopWorkspace::Local(second.root().join("workspace")),
        ];
        let occupied = first_history.worker.acquire().await.unwrap();

        let first_open = first_history.remember_open(workspaces[0].clone());
        tokio::pin!(first_open);
        let second_open = tokio::time::timeout(
            Duration::from_secs(2),
            second_history.remember_open(workspaces[1].clone()),
        );
        tokio::select! {
            biased;
            result = &mut first_open => panic!("the occupied owner completed first: {result:?}"),
            result = second_open => assert!(result.unwrap().unwrap()),
        }
        drop(occupied);
        assert!(first_open.await.unwrap());
        assert_eq!(first_history.list().await.unwrap().sidebar, workspaces[..1]);
        assert_eq!(
            second_history.list().await.unwrap().sidebar,
            workspaces[1..]
        );
    }

    #[tokio::test]
    async fn adding_a_workspace_retains_prior_history_and_leaves_existing_snapshots_intact() {
        let fixture = TestRun::new().unwrap();
        let history = DeviceWorkspaceHistory::new(fixture.root().to_owned());
        let first = DesktopWorkspace::Local(fixture.root().join("first"));
        let next = DesktopWorkspace::Local(fixture.root().join("next"));

        assert!(history.list().await.unwrap().recent.is_empty());
        assert!(history.remember_open(first.clone()).await.unwrap());
        let initial = history.list().await.unwrap();
        assert!(history.remember_open(next.clone()).await.unwrap());

        assert_eq!(initial.sidebar.as_slice(), std::slice::from_ref(&first));
        assert_eq!(history.list().await.unwrap().sidebar, [first, next]);
    }

    #[tokio::test]
    async fn persisted_device_recents_round_trip_through_an_independent_history_owner() {
        let fixture = TestRun::new().unwrap();
        let root = fixture.root();
        let first = DesktopWorkspace::Local(root.join("first"));
        let second = DesktopWorkspace::Local(root.join("second"));
        let history = DeviceWorkspaceHistory::new(root.to_owned());
        assert!(history.list().await.unwrap().recent.is_empty());
        assert!(history.remember_open(first.clone()).await.unwrap());
        assert!(history.remember_open(second.clone()).await.unwrap());
        assert!(history.close(&second).await.unwrap());
        drop(history);

        let bytes = std::fs::read(root.join("local-workspace-history.json")).unwrap();
        let stored: Stored = serde_json::from_slice(&bytes).unwrap();
        let expected = vec![second, first.clone()];
        let stored_recents: Vec<_> = stored
            .history
            .recent()
            .iter()
            .map(|location| location.decode().unwrap())
            .collect();
        assert_eq!(stored_recents, expected);

        let reopened = DeviceWorkspaceHistory::new(root.to_owned());
        let reloaded = reopened.list().await.unwrap();
        assert_eq!(reloaded.recent, expected);
        assert_eq!(reloaded.sidebar, [first]);
    }

    #[tokio::test]
    async fn closing_the_middle_workspace_persists_the_remaining_sidebar_order() {
        let fixture = TestRun::new().unwrap();
        let workspaces = ["alpha", "beta", "gamma"]
            .map(|name| DesktopWorkspace::Local(fixture.root().join(name)));
        let [first, middle, last] = workspaces.clone();
        let history = DeviceWorkspaceHistory::new(fixture.root().to_owned());
        for workspace in workspaces {
            assert!(history.remember_open(workspace).await.unwrap());
        }

        assert!(history.close(&middle).await.unwrap());
        assert_eq!(
            history.list().await.unwrap().sidebar,
            [first.clone(), last.clone()]
        );
        drop(history);

        let reopened = DeviceWorkspaceHistory::new(fixture.root().to_owned());
        assert_eq!(
            reopened.list().await.unwrap().sidebar,
            [first.clone(), last.clone()]
        );
        assert!(reopened.close(&last).await.unwrap());
        assert!(reopened.close(&first).await.unwrap());
        assert!(reopened.list().await.unwrap().sidebar.is_empty());
    }

    #[tokio::test]
    #[ignore = "gap: device-history-external-observation"]
    async fn workspace_history_snapshots_are_isolated_and_observe_external_writes() {
        let fixture = TestRun::new().unwrap();
        let history = DeviceWorkspaceHistory::new(fixture.root().to_owned());
        let outside = DeviceWorkspaceHistory::new(fixture.root().to_owned());
        let workspace = DesktopWorkspace::Local(fixture.root().join("workspace"));
        let mut navigation = history.navigation().await.unwrap();
        let window = std::num::NonZeroU64::MIN;
        navigation.open_window(window, None).unwrap();
        let empty = history.list().await.unwrap();
        assert!(empty.recent.is_empty());
        assert!(empty.sidebar.is_empty());
        assert!(navigation.active_workspace(window).is_none());

        assert!(outside.remember_open(workspace.clone()).await.unwrap());
        tokio::time::timeout(Duration::from_secs(2), navigation.step())
            .await
            .expect("an independent owner must wake the device history subscriber")
            .unwrap();
        assert_eq!(navigation.active_workspace(window), Some(&workspace));
        assert!(empty.recent.is_empty());
        assert!(empty.sidebar.is_empty());
        drop(navigation);

        assert!(outside.close(&workspace).await.unwrap());
        assert!(history.list().await.unwrap().sidebar.is_empty());
    }

    #[tokio::test]
    async fn forgetting_a_recent_path_cannot_remove_a_reopened_workspace() {
        let fixture = TestRun::new().unwrap();
        let history = DeviceWorkspaceHistory::new(fixture.root().to_owned());
        let reopened = DeviceWorkspaceHistory::new(fixture.root().to_owned());
        let workspace = DesktopWorkspace::Local(fixture.root().join("workspace"));
        assert!(history.remember_open(workspace.clone()).await.unwrap());
        assert!(history.close(&workspace).await.unwrap());
        assert!(reopened.restore(&workspace).await.unwrap());
        assert!(!history.forget_closed(&workspace).await.unwrap());
        assert_eq!(
            history.list().await.unwrap().sidebar.as_slice(),
            std::slice::from_ref(&workspace)
        );
        assert!(reopened.close(&workspace).await.unwrap());
        assert!(history.forget_closed(&workspace).await.unwrap());
        assert!(reopened.list().await.unwrap().recent.is_empty());
    }

    #[tokio::test]
    async fn history_rechecks_membership_after_short_file_lock_contention() {
        let fixture = TestRun::new().unwrap();
        let history = DeviceWorkspaceHistory::new(fixture.root().to_owned());
        let workspace = DesktopWorkspace::Local(fixture.root().join("workspace"));
        assert!(history.remember_open(workspace.clone()).await.unwrap());
        assert!(history.close(&workspace).await.unwrap());
        let path = fixture.root().join(LOCK_FILE);
        let lock = PrivateFileLock::try_acquire(&path, FileLockMode::Exclusive).unwrap();

        let stale_order = [workspace.clone()];
        let reorder = history.reorder(&stale_order);
        tokio::pin!(reorder);
        tokio::select! {
            biased;
            result = &mut reorder => panic!("history returned before the lock was released: {result:?}"),
            () = tokio::time::sleep(Duration::from_millis(40)) => {}
        }
        drop(lock);
        assert_eq!(
            reorder.await.unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        let snapshot = history.list().await.unwrap();
        assert!(snapshot.sidebar.is_empty());
        assert_eq!(snapshot.recent, [workspace]);

        let _held = PrivateFileLock::try_acquire(&path, FileLockMode::Exclusive).unwrap();
        let started = Instant::now();
        let error = tokio::time::timeout(Duration::from_secs(2), history.list())
            .await
            .unwrap()
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        assert!(started.elapsed() >= LOCK_WAIT);
    }

    #[tokio::test]
    async fn a_renamed_workspace_keeps_its_name_until_cleared() {
        let fixture = TestRun::new().unwrap();
        let history = DeviceWorkspaceHistory::new(fixture.root().to_owned());
        let a = DesktopWorkspace::Local(fixture.root().join("a"));
        let b = DesktopWorkspace::Local(fixture.root().join("b"));
        assert!(history.names().await.unwrap().is_empty());
        history.rename(&a, "  Client app ").await.unwrap();
        history.rename(&b, "Docs").await.unwrap();
        history.rename(&a, "Client").await.unwrap();
        let reopened = DeviceWorkspaceHistory::new(fixture.root().to_owned());
        assert_eq!(
            reopened.names().await.unwrap(),
            [
                (b.clone(), "Docs".to_owned()),
                (a.clone(), "Client".to_owned())
            ]
        );
        reopened.rename(&b, "   ").await.unwrap();
        assert_eq!(
            reopened.names().await.unwrap(),
            [(a.clone(), "Client".to_owned())]
        );
        let long = "x".repeat(MAX_WORKSPACE_NAME + 1);
        assert!(reopened.rename(&a, &long).await.is_err());
        assert_eq!(reopened.names().await.unwrap(), [(a, "Client".to_owned())]);
    }

    #[tokio::test]
    async fn a_paired_workspace_keeps_the_name_of_its_computer_until_it_changes() {
        let fixture = TestRun::new().unwrap();
        let history = DeviceWorkspaceHistory::new(fixture.root().to_owned());
        let (runtime, _) = cate_foundation::SigningKey::generate().unwrap();
        let (device, _) = cate_foundation::SigningKey::generate().unwrap();
        let shared = remember_open_pairing(
            &history,
            fixture.root(),
            1,
            runtime.public_key(),
            device.public_key(),
        )
        .await;
        assert!(history.computers().await.unwrap().is_empty());
        assert!(history.remember_computer(&shared, "studio").await.unwrap());
        assert!(!history.remember_computer(&shared, "studio").await.unwrap());
        assert!(history.remember_computer(&shared, "attic").await.unwrap());

        // A peer's text is not kept when it cannot be shown, nor for a
        // workspace this device does not list or names itself.
        assert!(history.remember_computer(&shared, "a\nb").await.is_err());
        let unlisted = DesktopWorkspace::Direct {
            scope: [9; 32],
            workspace: None,
        };
        assert!(!history.remember_computer(&unlisted, "x").await.unwrap());
        let local = DesktopWorkspace::Local(fixture.root().join("a"));
        assert!(history.remember_computer(&local, "x").await.is_err());

        let reopened = DeviceWorkspaceHistory::new(fixture.root().to_owned());
        assert_eq!(
            reopened.computers().await.unwrap(),
            [(shared, "attic".to_owned())]
        );
        assert!(reopened.names().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn direct_recent_only_joins_sidebar_after_open_and_forget_checks_membership() {
        let fixture = TestRun::new().unwrap();
        let history = DeviceWorkspaceHistory::new(fixture.root().to_owned());
        let local = DesktopWorkspace::Local(fixture.root().join("local"));
        let mut legacy = Stored {
            format: 1,
            history: WorkspaceHistory::default(),
        };
        legacy
            .history
            .remember_open(Location::encode(&local).unwrap())
            .unwrap();
        let mut old_store = JsonStore::new(
            &fixture.root().join("local-workspace-history.json"),
            MAX_BYTES,
            |_: &Stored| true,
        )
        .unwrap();
        assert!(old_store.load_strict().unwrap().is_none());
        old_store.save(&legacy).unwrap();
        assert_eq!(
            history.list().await.unwrap().sidebar,
            std::slice::from_ref(&local)
        );

        let machine = DesktopWorkspace::Remote {
            target: MachineTarget::Wsl {
                distribution: "Ubuntu".into(),
            },
            folder: "/workspace".into(),
        };
        history.remember_open(machine.clone()).await.unwrap();
        let scope = [41; 32];
        let direct = DesktopWorkspace::Direct {
            scope,
            workspace: None,
        };
        let pairing = fixture.root().join("pairing");
        cate_foundation::prepare_private_directory(&pairing).unwrap();
        let _lease =
            PrivateFileLock::try_acquire(&pairing.join("pairing.lock"), FileLockMode::Exclusive)
                .unwrap();
        let (runtime, _) = cate_foundation::SigningKey::generate().unwrap();
        let (device, _) = cate_foundation::SigningKey::generate().unwrap();
        let device = *device.public_key();
        let record = pairing.join("pairing.json");
        let mut pin_store = JsonStore::new(&record, 4096, |_: &serde_json::Value| true).unwrap();
        assert!(pin_store.load_strict().unwrap().is_none());
        pin_store
            .save(&serde_json::json!({
                "format": 1,
                "workspace": scope,
                "runtime_key": runtime.public_key().as_slice(),
                "device_key": device.as_slice(),
                "direct": "127.0.0.1:1234"
            }))
            .unwrap();
        drop(_lease);
        let pin = DirectPairingPin::capture(&pairing).unwrap();

        assert!(
            history
                .remember_direct(scope, None, pin.clone(), false)
                .await
                .unwrap()
        );
        let reopened = DeviceWorkspaceHistory::new(fixture.root().to_owned());
        assert_eq!(
            reopened.list().await.unwrap(),
            WorkspaceHistorySnapshot {
                recent: vec![direct.clone(), machine.clone(), local.clone()],
                sidebar: vec![local.clone(), machine.clone()],
            }
        );
        assert!(
            reopened
                .remember_direct(scope, None, pin.clone(), true)
                .await
                .unwrap()
        );
        assert!(
            !history
                .forget_closed_direct(scope, None, pairing.clone(), device)
                .await
                .unwrap()
        );
        assert!(record.is_file());
        assert!(history.close(&direct).await.unwrap());
        assert!(
            reopened
                .forget_closed_direct(scope, None, pairing.clone(), device)
                .await
                .unwrap()
        );
        assert!(!record.exists());
        assert_eq!(
            history
                .remember_direct(scope, None, pin, true)
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
        assert_eq!(
            history.list().await.unwrap(),
            WorkspaceHistorySnapshot {
                recent: vec![machine.clone(), local.clone()],
                sidebar: vec![local, machine],
            }
        );
    }

    #[test]
    fn history_serializes_wsl_and_distinguishes_machine_recovery_scopes() {
        let location = DesktopWorkspace::Remote {
            target: MachineTarget::Wsl {
                distribution: "Ubuntu Dev".into(),
            },
            folder: "/workspace".into(),
        };
        let stored = Location::encode(&location).unwrap();
        let bytes = serde_json::to_vec(&stored).unwrap();
        assert_eq!(
            serde_json::from_slice::<Location>(&bytes)
                .unwrap()
                .decode()
                .unwrap(),
            location
        );
        assert_ne!(
            machine_recovery_key(&location, "/one").unwrap(),
            machine_recovery_key(&location, "/two").unwrap(),
        );
        let invalid = DesktopWorkspace::Remote {
            target: MachineTarget::Wsl {
                distribution: "--exec".into(),
            },
            folder: "/workspace".into(),
        };
        assert!(Location::encode(&invalid).is_err());
        assert!(check_remote_folder("/workspace/../other").is_err());
    }
}

#[cfg(test)]
#[path = "phase2_desktop_app_sidebar_history.rs"]
mod phase2_desktop_app;

#[cfg(test)]
#[path = "workspace_history/phase2_workspace_list.rs"]
mod phase2_workspace_list;
