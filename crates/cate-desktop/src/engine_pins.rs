use crate::{EngineArchiveAssets, EngineReleaseFeed, EngineReleaseSource, InstalledEngineVerifier};
use cate_client::{
    RuntimeUpdateOrder, runtime_release_is_older, runtime_repair_order, runtime_update_order,
};
use cate_foundation::retry_file_lock;
use cate_foundation::{
    EngineArchiveCache, EnginePruneReport, FileLockMode, InstalledEngine, JsonStore,
    PrivateFileLock, StagedEngineArchive, VerifiedEngineFeed, paths::WorkspacePaths,
    prepare_private_directory, probe_trusted_version, prune_engine_installations,
};
use cate_protocol::{
    BuildInfo, PROTOCOL_NAME, VersionInfo, cli_metadata_matches, verify_engine_metadata,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    io,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore},
    time::Instant,
};

mod prune_schedule;
pub use prune_schedule::EngineArchivePruning;

const MAX_STATE_BYTES: usize = 64 * 1024;
const LOCK: &str = "engine-pins.lock";
const STATE: &str = "engine-pins.json";
const STARTUP_LOCK_WAIT: Duration = Duration::from_millis(250);

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct InstallationScope {
    root: Vec<u8>,
    device: u64,
    inode: u64,
    target: String,
}
impl InstallationScope {
    fn capture(root: &Path, target: String) -> io::Result<Self> {
        let metadata = std::fs::symlink_metadata(root)?;
        if !metadata.is_dir() || metadata.mode() & 0o7777 != 0o700 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "engine installation root must be private",
            ));
        }
        if target.len() > 100
            || !(BuildInfo {
                id: None,
                target: target.clone(),
            })
            .valid()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid engine target",
            ));
        }
        Ok(Self {
            root: root.as_os_str().as_bytes().to_vec(),
            device: metadata.dev(),
            inode: metadata.ino(),
            target,
        })
    }

    fn valid_build(&self, build: String) -> bool {
        BuildInfo {
            id: Some(build),
            target: self.target.clone(),
        }
        .valid()
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    format: u32,
    installation: InstallationScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    current: Option<String>,
    pins: BTreeSet<String>,
}
impl Stored {
    fn valid(&self) -> bool {
        self.format == 1
            && self
                .current
                .as_ref()
                .is_none_or(|build| self.installation.valid_build(build.clone()))
            && self
                .pins
                .iter()
                .all(|build| self.installation.valid_build(build.clone()))
    }
}

/// Device-owned retention pins for one explicitly selected installation root
/// and target. Operations run off the UI thread and share a single worker slot.
#[derive(Clone)]
pub struct DeviceEnginePins {
    directory: PathBuf,
    root: PathBuf,
    scope: InstallationScope,
    worker: Arc<Semaphore>,
    pruning: Arc<Semaphore>,
}
impl DeviceEnginePins {
    pub(crate) fn target(&self) -> &str {
        &self.scope.target
    }

    pub async fn open(directory: PathBuf, root: PathBuf, target: String) -> io::Result<Self> {
        Self::load(directory, root, target, false).await
    }

    /// Create the initial empty pin set for a new device installation.
    pub async fn initialize(directory: PathBuf, root: PathBuf, target: String) -> io::Result<Self> {
        Self::load(directory, root, target, true).await
    }

    async fn load(
        directory: PathBuf,
        root: PathBuf,
        target: String,
        initialize: bool,
    ) -> io::Result<Self> {
        tokio::task::spawn_blocking(move || {
            if !root.is_absolute() || root.components().any(|part| part == Component::ParentDir) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "invalid engine installation root",
                ));
            }
            let original = InstallationScope::capture(&root, target)?;
            let root = root.canonicalize()?;
            let scope = InstallationScope::capture(&root, original.target)?;
            if (original.device, original.inode) != (scope.device, scope.inode) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "engine installation root changed",
                ));
            }
            if initialize {
                prepare_private_directory(&directory)?;
            }
            let owner = Self {
                directory,
                root,
                scope,
                worker: Arc::new(Semaphore::new(1)),
                pruning: Arc::new(Semaphore::new(1)),
            };
            owner.with_state(initialize, Duration::ZERO, |_, _| Ok(()))?;
            Ok(owner)
        })
        .await
        .map_err(io::Error::other)?
    }

    pub async fn pins(&self) -> io::Result<BTreeSet<String>> {
        self.run(|_, _, state| Ok(state.pins)).await
    }

    pub async fn current(&self) -> io::Result<Option<String>> {
        self.run(|_, _, state| Ok(state.current)).await
    }

    pub(crate) async fn selected_installation(
        &self,
        public_key: [u8; 44],
    ) -> io::Result<InstalledEngine> {
        let permit = self
            .worker
            .clone()
            .acquire_owned()
            .await
            .map_err(io::Error::other)?;
        self.run_locked(permit, STARTUP_LOCK_WAIT, move |owner, _, state| {
            let current = state.current.ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotFound, "no current engine build selected")
            })?;
            InstalledEngine::open(&owner.root, &public_key, &current, &owner.scope.target)
                .map_err(io::Error::other)
        })
        .await
    }

    pub(crate) async fn installed_build(
        &self,
        public_key: [u8; 44],
        build: String,
    ) -> io::Result<InstalledEngine> {
        self.run(move |owner, _, _| {
            InstalledEngine::open(&owner.root, &public_key, &build, &owner.scope.target)
                .map_err(io::Error::other)
        })
        .await
    }

    /// Verify the selected native artifact and retain its build-use lease
    /// until the device has durably published the choice.
    pub async fn select_current(
        &self,
        verifier: &InstalledEngineVerifier,
        installed: &InstalledEngine,
    ) -> io::Result<bool> {
        self.select_verified(verifier, installed, None).await
    }

    /// Explicitly restore a compatible signed build after an activation
    /// failure. A newer selection wins over a stale recovery action.
    pub async fn restore_selection(
        &self,
        verifier: &InstalledEngineVerifier,
        failed_build: &str,
        previous: &InstalledEngine,
    ) -> io::Result<bool> {
        if !self.scope.valid_build(failed_build.to_owned())
            || previous.release().manifest().compatibility != cate_protocol::COMPATIBILITY_VERSION
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid engine recovery selection",
            ));
        }
        self.select_verified(verifier, previous, Some(failed_build.to_owned()))
            .await
    }

    async fn select_verified(
        &self,
        verifier: &InstalledEngineVerifier,
        installed: &InstalledEngine,
        expected_current: Option<String>,
    ) -> io::Result<bool> {
        let manifest = installed.release().manifest();
        if installed.installation_root() != self.root || manifest.target != self.scope.target {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "engine belongs to another installation",
            ));
        }
        let build = manifest.build.clone();
        let lease = verifier
            .verify_for_start(installed)
            .await
            .map_err(io::Error::other)?;
        self.run(move |_, store, state| {
            let _lease = lease;
            if expected_current.is_some() && state.current != expected_current {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "the selected engine changed before recovery",
                ));
            }
            save_selection(store, state, build)
        })
        .await
    }

    /// Fetch a signed package if needed, then verify and select its native
    /// build. Selection does not request a workspace restart.
    pub async fn select_archive(
        &self,
        source: &EngineReleaseSource,
        assets: &EngineArchiveAssets,
        cache: &EngineArchiveCache,
        deadline: Instant,
    ) -> io::Result<bool> {
        self.select_archive_checked(source, assets, cache, None, deadline)
            .await
    }

    /// Read an authenticated channel offer and select it if it advances the
    /// device's compatible release or supplies a supported repair.
    pub async fn select_from_feed(
        &self,
        source: &EngineReleaseSource,
        feed: &EngineReleaseFeed,
        cache: &EngineArchiveCache,
        deadline: Instant,
    ) -> io::Result<bool> {
        let feed = source.read_feed(feed, &self.scope.target, deadline).await?;
        let key = source.public_key;
        let candidate = feed.clone();
        let preflight = self.run(move |owner, _, state| {
            archive_selection_time(deadline)?;
            owner.accepts_feed(&state, &key, &candidate)
        });
        if !tokio::time::timeout_at(deadline, preflight)
            .await
            .map_err(|_| archive_selection_timeout())??
        {
            return Ok(false);
        }
        let manifest = feed.manifest();
        let assets = EngineArchiveAssets {
            build: manifest.build.clone(),
            manifest_url: manifest.archive_manifest_url.clone(),
            signature_url: manifest.archive_signature_url.clone(),
            archive_url: manifest.archive_url.clone(),
        };
        self.select_archive_checked(source, &assets, cache, Some(feed), deadline)
            .await
    }

    /// Whether this app can start the selected engine. One it cannot verify,
    /// of another wire version or of an older release, as after an update of
    /// the app, gives way to the engine the app brings.
    fn selection_fits(&self, state: &Stored, key: &[u8; 44], app: &VersionInfo) -> bool {
        let Some(current) = &state.current else {
            return false;
        };
        InstalledEngine::open(&self.root, key, current, &self.scope.target).is_ok_and(|installed| {
            let engine = crate::workspace_host::installed_version(&installed);
            engine.compatibility_with(app) == Some(cate_protocol::Compatibility::Compatible)
                && !runtime_release_is_older(&engine, app)
        })
    }

    /// Install and select the engine the app brings, unless the selected one
    /// fits the app.
    pub(crate) async fn seed_bundled_archive(
        &self,
        paths: Option<WorkspacePaths>,
        assets: PathBuf,
        legacy_catalog: Option<PathBuf>,
        key: [u8; 44],
        deadline: Instant,
    ) -> io::Result<()> {
        let selection = async {
            let permit = self
                .worker
                .clone()
                .acquire_owned()
                .await
                .map_err(io::Error::other)?;
            let lock_wait = deadline
                .saturating_duration_since(Instant::now())
                .min(STARTUP_LOCK_WAIT);
            self.run_locked(permit, lock_wait, move |owner, store, state| {
                let expected = VersionInfo::default();
                if owner.selection_fits(&state, &key, &expected) {
                    return Ok(());
                }
                archive_selection_time(deadline)?;
                if let Some(paths) = &paths {
                    paths.external_data_directory(&owner.root)?;
                }
                let build = expected
                    .build
                    .as_ref()
                    .and_then(|build| build.id.as_ref())
                    .ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::InvalidInput,
                            "desktop has no bundled build identity",
                        )
                    })?;
                let archive = StagedEngineArchive::open(
                    &assets,
                    legacy_catalog.as_deref(),
                    &owner.root,
                    &key,
                    build,
                    &owner.scope.target,
                )
                .map_err(io::Error::other)?;
                let manifest = archive.manifest();
                if manifest.version != expected.product
                    || manifest.compatibility != expected.compatibility
                {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "bundled engine does not match desktop version",
                    ));
                }
                owner.install_selection(store, state, archive, &key, build.clone(), deadline)?;
                Ok(())
            })
            .await
        };
        tokio::time::timeout_at(deadline, selection)
            .await
            .map_err(|_| archive_selection_timeout())?
    }

    async fn select_archive_checked(
        &self,
        source: &EngineReleaseSource,
        assets: &EngineArchiveAssets,
        cache: &EngineArchiveCache,
        feed: Option<VerifiedEngineFeed>,
        deadline: Instant,
    ) -> io::Result<bool> {
        source
            .cache_archive_checked(assets, &self.scope.target, cache, feed.as_ref(), deadline)
            .await?;
        let key = source.public_key;
        let build = assets.build.clone();
        let cache = cache.clone();
        let selection = self.run(move |owner, store, state| {
            archive_selection_time(deadline)?;
            if let Some(feed) = &feed
                && !owner.accepts_feed(&state, &key, feed)?
            {
                return Ok(false);
            }
            let archive = cache
                .stage_cached(&owner.root, &key, &build, &owner.scope.target)
                .map_err(io::Error::other)?;
            if let Some(feed) = &feed {
                archive.check_feed(feed).map_err(io::Error::other)?;
            }
            owner.install_selection(store, state, archive, &key, build, deadline)
        });
        tokio::time::timeout_at(deadline, selection)
            .await
            .map_err(|_| archive_selection_timeout())?
    }

    fn install_selection(
        &self,
        store: &mut JsonStore<Stored>,
        state: Stored,
        archive: StagedEngineArchive,
        key: &[u8; 44],
        build: String,
        deadline: Instant,
    ) -> io::Result<bool> {
        let manifest = archive.manifest();
        let expected = VersionInfo {
            product: manifest.version.clone(),
            compatibility: manifest.compatibility,
            protocol: PROTOCOL_NAME.into(),
            build: Some(Box::new(BuildInfo {
                id: Some(build.clone()),
                target: self.scope.target.clone(),
            })),
        };
        archive_selection_time(deadline)?;
        verify_engine_metadata(&probe_trusted_version(&archive.engine())?, &expected)
            .map_err(io::Error::other)?;
        archive_selection_time(deadline)?;
        if !cli_metadata_matches(&probe_trusted_version(&archive.cli())?, &expected) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "CLI artifact does not match the engine release identity",
            ));
        }
        archive_selection_time(deadline)?;
        archive.install(&self.root).map_err(io::Error::other)?;
        let installed = InstalledEngine::open(&self.root, key, &build, &self.scope.target)
            .map_err(io::Error::other)?;
        let _lease = installed.acquire_use().map_err(io::Error::other)?;
        archive_selection_time(deadline)?;
        save_selection(store, state, build)
    }

    fn accepts_feed(
        &self,
        state: &Stored,
        key: &[u8],
        feed: &VerifiedEngineFeed,
    ) -> io::Result<bool> {
        let manifest = feed.manifest();
        let expected = VersionInfo {
            product: manifest.version.clone(),
            compatibility: manifest.compatibility,
            protocol: PROTOCOL_NAME.into(),
            build: Some(Box::new(BuildInfo {
                id: Some(manifest.build.clone()),
                target: manifest.target.clone(),
            })),
        };
        let local = VersionInfo::default();
        if expected.compatibility_with(&local) != Some(cate_protocol::Compatibility::Compatible)
            || runtime_update_order(&local, &expected) == RuntimeUpdateOrder::Unknown
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "engine feed release is incompatible with this desktop",
            ));
        }
        let Some(current) = &state.current else {
            return Ok(true);
        };
        let installed = InstalledEngine::open(&self.root, key, current, &self.scope.target)
            .map_err(io::Error::other)?;
        let current = crate::workspace_host::installed_version(&installed);
        Ok(runtime_release_is_older(&current, &expected)
            || runtime_repair_order(&current, &expected) == RuntimeUpdateOrder::Replace)
    }

    /// Return whether the pin set changed after durable publication.
    pub async fn set_pinned(&self, build: String, pinned: bool) -> io::Result<bool> {
        if !self.scope.valid_build(build.clone()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid pinned engine build",
            ));
        }
        self.run(move |_, store, mut state| {
            let changed = if pinned {
                state.pins.insert(build)
            } else {
                state.pins.remove(&build)
            };
            if changed {
                store.save(&state).map_err(io::Error::other)?;
            }
            Ok(changed)
        })
        .await
    }

    /// Prune using the durable pin snapshot. A concurrent pin update cannot
    /// commit until the selected filesystem operation completes.
    pub async fn prune(
        &self,
        current: String,
        public_key: [u8; 44],
    ) -> io::Result<EnginePruneReport> {
        self.prune_with(Some(current), public_key, None).await
    }

    /// Use the selected build and pins from the same locked device snapshot.
    pub async fn prune_selected(&self, public_key: [u8; 44]) -> io::Result<EnginePruneReport> {
        self.prune_with(None, public_key, None).await
    }

    /// Prune archive-installed builds using the same locked device selection
    /// and pin snapshot as binary-only maintenance.
    pub async fn prune_selected_with_archives(
        &self,
        public_key: [u8; 44],
        cache: EngineArchiveCache,
    ) -> io::Result<EnginePruneReport> {
        self.prune_with(None, public_key, Some(cache)).await
    }

    async fn prune_with(
        &self,
        current: Option<String>,
        public_key: [u8; 44],
        cache: Option<EngineArchiveCache>,
    ) -> io::Result<EnginePruneReport> {
        self.run(move |owner, _, state| {
            let current = match (state.current, current) {
                (Some(selected), Some(requested)) if selected != requested => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "current build differs from device selection",
                    ));
                }
                (Some(selected), _) | (None, Some(selected)) => selected,
                (None, None) => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "no current engine build selected",
                    ));
                }
            };
            let pins: Vec<_> = state.pins.into_iter().collect();
            if let Some(cache) = cache {
                return cache
                    .prune(
                        &owner.root,
                        &public_key,
                        &owner.scope.target,
                        &current,
                        &pins,
                    )
                    .map_err(io::Error::other);
            }
            prune_engine_installations(
                &owner.root,
                &public_key,
                &owner.scope.target,
                &current,
                &pins,
            )
            .map_err(io::Error::other)
        })
        .await
    }

    pub(crate) async fn drain(&self) -> io::Result<()> {
        let _permit = self.worker.acquire().await.map_err(io::Error::other)?;
        Ok(())
    }

    async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Self, &mut JsonStore<Stored>, Stored) -> io::Result<T> + Send + 'static,
    ) -> io::Result<T> {
        let permit =
            self.worker.clone().try_acquire_owned().map_err(|_| {
                io::Error::new(io::ErrorKind::WouldBlock, "engine pin worker is busy")
            })?;
        self.run_locked(permit, Duration::ZERO, work).await
    }

    async fn run_locked<T: Send + 'static>(
        &self,
        permit: OwnedSemaphorePermit,
        lock_wait: Duration,
        work: impl FnOnce(&Self, &mut JsonStore<Stored>, Stored) -> io::Result<T> + Send + 'static,
    ) -> io::Result<T> {
        let owner = self.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            owner.with_state(false, lock_wait, |store, state| work(&owner, store, state))
        })
        .await
        .map_err(io::Error::other)?
    }

    fn with_state<T>(
        &self,
        initialize: bool,
        lock_wait: Duration,
        work: impl FnOnce(&mut JsonStore<Stored>, Stored) -> io::Result<T>,
    ) -> io::Result<T> {
        let lock = self.directory.join(LOCK);
        let mut lease = retry_file_lock(lock_wait, || {
            if initialize {
                PrivateFileLock::try_acquire_for_setup(&lock)
            } else {
                PrivateFileLock::try_existing(&lock, FileLockMode::Exclusive)
            }
        })
        .map_err(|error| io::Error::new(error.kind(), format!("engine pin state lock: {error}")))?;
        if InstallationScope::capture(&self.root, self.scope.target.clone())? != self.scope {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "engine installation root changed",
            ));
        }
        let mut store = JsonStore::new(&self.directory.join(STATE), MAX_STATE_BYTES, Stored::valid)
            .map_err(io::Error::other)?;
        let state = match store.load_strict().map_err(io::Error::other)? {
            Some(state) if state.installation == self.scope => state,
            None if lease.in_setup() => {
                let state = Stored {
                    format: 1,
                    installation: self.scope.clone(),
                    current: None,
                    pins: BTreeSet::new(),
                };
                store.save(&state).map_err(io::Error::other)?;
                state
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "engine pins are missing or belong to another installation",
                ));
            }
        };
        lease
            .finish_setup()
            .map_err(|error| io::Error::new(error.kind(), format!("engine pin state: {error}")))?;
        work(&mut store, state)
    }
}

fn save_selection(
    store: &mut JsonStore<Stored>,
    mut state: Stored,
    build: String,
) -> io::Result<bool> {
    if state.current.as_ref() == Some(&build) {
        return Ok(false);
    }
    state.current = Some(build);
    store.save(&state).map_err(io::Error::other)?;
    Ok(true)
}

fn archive_selection_time(deadline: Instant) -> io::Result<()> {
    if Instant::now() >= deadline {
        return Err(archive_selection_timeout());
    }
    Ok(())
}

fn archive_selection_timeout() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "engine archive selection deadline")
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;

    #[tokio::test]
    async fn startup_selection_rechecks_pins_after_short_file_lock_contention() {
        let fixture = TestRun::new().unwrap();
        let device = fixture.root().join("device");
        let root = fixture.root().join("engines");
        prepare_private_directory(&root).unwrap();
        let pins = DeviceEnginePins::initialize(device.clone(), root, BuildInfo::default().target)
            .await
            .unwrap();
        let lock =
            PrivateFileLock::try_existing(&device.join(LOCK), FileLockMode::Exclusive).unwrap();
        let selection = pins.selected_installation([0; 44]);
        tokio::pin!(selection);
        tokio::select! {
            biased;
            result = &mut selection => panic!("startup returned before the lock was released: {result:?}"),
            () = tokio::time::sleep(Duration::from_millis(40)) => {}
        }
        drop(lock);
        assert_eq!(selection.await.unwrap_err().kind(), io::ErrorKind::NotFound);

        let _held =
            PrivateFileLock::try_existing(&device.join(LOCK), FileLockMode::Exclusive).unwrap();
        let error =
            tokio::time::timeout(Duration::from_secs(2), pins.selected_installation([0; 44]))
                .await
                .unwrap()
                .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
    }
}
