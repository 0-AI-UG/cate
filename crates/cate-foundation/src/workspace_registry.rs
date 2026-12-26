use crate::{
    FileLockMode, JsonStore, Load, PrivateFileLock,
    paths::{DataPaths, WorkspacePaths},
};
use rustix::fs::{AtFlags, FileType, Mode, OFlags, fstat, open, statat, unlinkat};
use serde::{Deserialize, Serialize};
use std::{
    error::Error,
    ffi::OsString,
    fmt, fs, io,
    os::unix::{
        ffi::{OsStrExt, OsStringExt},
        fs::{FileTypeExt, MetadataExt},
    },
    path::{Component, Path, PathBuf},
};

const MAX_REGISTRATIONS: usize = 4096;
const MAX_REGISTRY_SCAN_ENTRIES: usize = 8192;
const MAX_RECORD_BYTES: usize = 256 * 1024;
const MAX_STAGING_SCAN_ENTRIES: usize = 4096;
const REGISTRY_LOCK: &str = "registry.lock";
const ACTIVITY: &str = "activity.lock";
const ROOT_RECORD: &str = "workspace-root.json";
const REGISTRY_SCAN_LIMIT: &str = "runtime registry scan entry limit reached";
const REGISTRATION_LIMIT: &str = "runtime registration limit reached; registry cleanup is required";

#[derive(Debug)]
pub struct WorkspaceOverlap {
    pub requested: PathBuf,
    pub active: PathBuf,
}
impl fmt::Display for WorkspaceOverlap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "workspace overlaps the active workspace {}",
            self.active.display()
        )
    }
}
impl Error for WorkspaceOverlap {}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RootRecord {
    format: u32,
    root: Vec<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    socket: Option<SocketIdentity>,
}
impl RootRecord {
    fn valid(&self) -> bool {
        let path = self.path();
        ((self.format == 1 && self.socket.is_none()) || (self.format == 2 && self.socket.is_some()))
            && !self.root.is_empty()
            && self.root.len() <= 16384
            && !self.root.contains(&0)
            && path.is_absolute()
            && !path.components().any(|part| part == Component::ParentDir)
    }
    fn path(&self) -> PathBuf {
        PathBuf::from(OsString::from_vec(self.root.clone()))
    }
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SocketIdentity {
    device: u64,
    inode: u64,
    changed_seconds: i64,
    changed_nanos: i64,
}
impl SocketIdentity {
    fn read(paths: &WorkspacePaths) -> io::Result<Self> {
        let directory = fs::symlink_metadata(paths.directory())?;
        let socket = fs::symlink_metadata(paths.socket())?;
        if !directory.is_dir()
            || directory.mode() & 0o777 != 0o700
            || !socket.file_type().is_socket()
            || socket.mode() & 0o777 != 0o600
            || socket.uid() != directory.uid()
            || socket.nlink() != 1
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "recovery requires an owner-private socket in its private runtime directory",
            ));
        }
        Ok(Self {
            device: socket.dev(),
            inode: socket.ino(),
            changed_seconds: socket.ctime(),
            changed_nanos: socket.ctime_nsec(),
        })
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

/// Serializes only startup check/bind/register within the injected namespace.
/// The nonblocking acquire reports contention as WouldBlock. Runtime service
/// startup can wait within its readiness budget.
pub struct WorkspaceStartupRegistry {
    directory: PathBuf,
    guard: PrivateFileLock,
}
impl WorkspaceStartupRegistry {
    pub fn acquire(directory: &Path) -> io::Result<Self> {
        let guard =
            PrivateFileLock::try_acquire(&directory.join(REGISTRY_LOCK), FileLockMode::Exclusive)?;
        Ok(Self {
            directory: directory.to_owned(),
            guard,
        })
    }

    fn validate_guard(&self, paths: &WorkspacePaths) -> io::Result<()> {
        validate_namespace(&self.directory, paths)?;
        // A renamed registry leaves its old inode locked. Verify that the
        // live name still identifies the lock held by this guard.
        let directory = open(
            &self.directory,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::empty(),
        )?;
        let current = statat(&directory, REGISTRY_LOCK, AtFlags::SYMLINK_NOFOLLOW)?;
        let held = fstat(self.guard.file())?;
        if (current.st_dev, current.st_ino) != (held.st_dev, held.st_ino) || current.st_nlink != 1 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "startup registry lock changed while held",
            ));
        }
        Ok(())
    }

    pub fn check(&self, requested: &WorkspacePaths) -> io::Result<()> {
        self.validate_guard(requested)?;
        let overlap = find_overlap(&self.directory, requested, true)?;
        self.validate_guard(requested)?;
        if let Some(overlap) = overlap {
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, overlap));
        }
        Ok(())
    }

    /// Run offline maintenance while excluding both startup and a live owner.
    /// Both lock files must already exist. A present endpoint must match its
    /// registration. This never binds or repairs an endpoint.
    pub fn while_inactive<T>(
        paths: &WorkspacePaths,
        work: impl FnOnce() -> io::Result<T>,
    ) -> io::Result<T> {
        let directory = paths.data_root().join("workspaces");
        validate_namespace(&directory, paths)?;
        let _registry =
            PrivateFileLock::try_existing(&directory.join(REGISTRY_LOCK), FileLockMode::Exclusive)?;
        let _inactive = Self::lock_inactive(paths)?;
        let record = read_root_record(paths)?
            .filter(|record| record.path() == paths.workspace())
            .ok_or_else(|| invalid("inactive runtime registration does not match its workspace"))?;
        match SocketIdentity::read(paths) {
            Ok(socket) if record.socket.as_ref() == Some(&socket) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
            Ok(_) => return Err(invalid("runtime endpoint does not match the registration")),
        }
        work()
    }

    /// Reclaim abandoned atomic state staging under the offline writer lease.
    /// The endpoint, persistent lock files, and committed state are retained.
    pub fn prune_inactive_state(paths: &WorkspacePaths) -> io::Result<usize> {
        Self::while_inactive(paths, || {
            crate::state::prune_stale_state_temporaries(paths.directory(), MAX_STAGING_SCAN_ENTRIES)
                .map_err(|error| match error {
                    crate::StoreError::Io(error) => error,
                    error => io::Error::other(error),
                })
        })
    }

    /// Reclaim an empty directory left before registration. The kernel checks
    /// emptiness at removal, so even an inactive lock inode is retained.
    pub fn prune_empty_directory(paths: &WorkspacePaths) -> io::Result<bool> {
        let directory = paths.data_root().join("workspaces");
        validate_namespace(&directory, paths)?;
        let _registry = match PrivateFileLock::try_existing(
            &directory.join(REGISTRY_LOCK),
            FileLockMode::Exclusive,
        ) {
            Ok(guard) => guard,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
        };
        let directory = fs::File::from(open(
            &directory,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::empty(),
        )?);
        let name = paths.runtime_id();
        let metadata = match statat(&directory, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(metadata) => metadata,
            Err(rustix::io::Errno::NOENT) => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        if FileType::from_raw_mode(metadata.st_mode) != FileType::Directory
            || metadata.st_mode & 0o7777 != 0o700
            || metadata.st_uid != rustix::process::geteuid().as_raw()
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "empty-directory maintenance requires an owner-private runtime directory",
            ));
        }
        match unlinkat(&directory, name, AtFlags::REMOVEDIR) {
            Ok(()) => {
                directory.sync_all()?;
                Ok(true)
            }
            Err(
                rustix::io::Errno::NOTEMPTY | rustix::io::Errno::EXIST | rustix::io::Errno::NOENT,
            ) => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    fn lock_inactive(paths: &WorkspacePaths) -> io::Result<PrivateFileLock> {
        match PrivateFileLock::try_existing(
            &paths.directory().join(ACTIVITY),
            FileLockMode::Exclusive,
        ) {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                "runtime activity lease is still held",
            )),
            result => result,
        }
    }

    /// The registry lock excludes cooperating starts throughout proof and unlink.
    /// Never use a failed connection or a PID as proof of an exited owner.
    pub fn recover_stale_endpoint(&self, paths: &WorkspacePaths) -> io::Result<()> {
        self.validate_guard(paths)?;
        let _inactive = Self::lock_inactive(paths)?;
        let record = read_root_record(paths)?
            .ok_or_else(|| invalid("cannot recover an endpoint without its registration"))?;
        if record.path() != paths.workspace()
            || record.socket.as_ref() != Some(&SocketIdentity::read(paths)?)
        {
            return Err(invalid(
                "endpoint does not match the recorded runtime; refusing recovery",
            ));
        }
        self.validate_guard(paths)?;
        fs::remove_file(paths.socket())
    }
    /// The lease of a workspace the machine's daemon opens, which has no
    /// socket of its own. Held exclusively: neither a second lease nor a
    /// process of this folder's own socket can serve it meanwhile. Call after
    /// checking capacity while this registry guard is held.
    pub fn lease(&self, paths: &WorkspacePaths) -> io::Result<PrivateFileLock> {
        self.validate_guard(paths)?;
        let lease = PrivateFileLock::try_acquire(
            &paths.directory().join(ACTIVITY),
            FileLockMode::Exclusive,
        )
        .map_err(|error| match error.kind() {
            io::ErrorKind::WouldBlock => io::Error::new(
                io::ErrorKind::AddrInUse,
                "another process serves this workspace",
            ),
            _ => error,
        })?;
        // Nobody holds the folder, so a socket left there has no owner.
        match fs::symlink_metadata(paths.socket()) {
            Ok(left) if left.file_type().is_socket() => fs::remove_file(paths.socket())?,
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        self.record(
            paths,
            RootRecord {
                format: 1,
                root: paths.workspace().as_os_str().as_bytes().to_vec(),
                socket: None,
            },
        )?;
        Ok(lease)
    }

    /// Call after checking capacity and binding while this registry guard is held.
    pub fn register(&self, paths: &WorkspacePaths) -> io::Result<PrivateFileLock> {
        self.validate_guard(paths)?;
        let lease =
            PrivateFileLock::try_acquire(&paths.directory().join(ACTIVITY), FileLockMode::Shared)?;
        self.record(
            paths,
            RootRecord {
                format: 2,
                root: paths.workspace().as_os_str().as_bytes().to_vec(),
                socket: Some(SocketIdentity::read(paths)?),
            },
        )?;
        Ok(lease)
    }

    fn record(&self, paths: &WorkspacePaths, expected: RootRecord) -> io::Result<()> {
        let mut store = JsonStore::new(
            &paths.directory().join(ROOT_RECORD),
            MAX_RECORD_BYTES,
            RootRecord::valid,
        )
        .map_err(io::Error::other)?;
        self.validate_guard(paths)?;
        match store.load().map_err(io::Error::other)? {
            Load::Missing => store.save(&expected).map_err(io::Error::other)?,
            Load::Value(record) if record.root == expected.root => {
                store.save(&expected).map_err(io::Error::other)?;
            }
            Load::Value(_) => return Err(invalid("runtime registration names another workspace")),
            Load::Quarantined { .. } => {
                return Err(invalid(
                    "runtime registration was corrupt and quarantined; inspect it before retrying",
                ));
            }
        }
        Ok(())
    }
}

fn validate_namespace(directory: &Path, paths: &WorkspacePaths) -> io::Result<()> {
    if directory != paths.data_root().join("workspaces")
        || paths.directory() != directory.join(paths.runtime_id())
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "runtime paths must stay in the startup registry namespace",
        ));
    }
    Ok(())
}

fn read_root_record(paths: &WorkspacePaths) -> io::Result<Option<RootRecord>> {
    JsonStore::new(
        &paths.directory().join(ROOT_RECORD),
        MAX_RECORD_BYTES,
        RootRecord::valid,
    )
    .and_then(|store| store.read_only())
    .map_err(io::Error::other)
}

/// Read the active native registrations under the shared startup lock.
/// A missing registry has no active overlap evidence. This never creates a
/// registration or repairs another runtime's files.
pub fn inspect_workspace_overlap(
    requested: &WorkspacePaths,
) -> io::Result<Option<WorkspaceOverlap>> {
    let directory = requested.data_root().join("workspaces");
    validate_namespace(&directory, requested)?;
    let _guard =
        match PrivateFileLock::try_existing(&directory.join(REGISTRY_LOCK), FileLockMode::Shared) {
            Ok(guard) => guard,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
    find_overlap(&directory, requested, false)
}

fn find_overlap(
    directory: &Path,
    requested: &WorkspacePaths,
    reserve_startup_capacity: bool,
) -> io::Result<Option<WorkspaceOverlap>> {
    let mut new_entry = reserve_startup_capacity;
    let mut new_registration = reserve_startup_capacity;
    let mut entries = 0;
    let mut registrations = 0;
    for entry in fs::read_dir(directory)? {
        entries += 1;
        if entries > MAX_REGISTRY_SCAN_ENTRIES {
            return Err(invalid(REGISTRY_SCAN_LIMIT));
        }
        let entry = entry?;
        let name = entry.file_name();
        let bytes = name.as_bytes();
        let is_requested = bytes == requested.runtime_id().as_bytes();
        new_entry &= !is_requested;
        if bytes.len() != 32
            || !bytes
                .iter()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(byte))
        {
            continue;
        }
        if !entry.file_type()?.is_dir() {
            return Err(invalid(
                "runtime registration directory is not a real directory",
            ));
        }
        let has_live_owner = match PrivateFileLock::try_existing(
            &entry.path().join(ACTIVITY),
            FileLockMode::Exclusive,
        ) {
            Ok(_inactive) => false,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => true,
            Err(error) => return Err(error),
        };
        new_registration &= !is_requested;
        registrations += 1;
        if registrations > MAX_REGISTRATIONS {
            return Err(invalid(REGISTRATION_LIMIT));
        }
        if !has_live_owner {
            continue;
        }
        let active = active_root(&entry.path(), bytes, requested.data_root())?;
        if active != requested.workspace()
            && (active.starts_with(requested.workspace())
                || requested.workspace().starts_with(&active))
        {
            return Ok(Some(WorkspaceOverlap {
                requested: requested.workspace().to_owned(),
                active,
            }));
        }
    }
    if new_entry && entries == MAX_REGISTRY_SCAN_ENTRIES {
        return Err(invalid(REGISTRY_SCAN_LIMIT));
    }
    if new_registration && registrations == MAX_REGISTRATIONS {
        return Err(invalid(REGISTRATION_LIMIT));
    }
    Ok(None)
}

/// The root a live registration in `directory` names. It is another owner's
/// state: a reader never quarantines or repairs it.
fn active_root(directory: &Path, id: &[u8], data_root: &Path) -> io::Result<PathBuf> {
    let record = JsonStore::new(
        &directory.join(ROOT_RECORD),
        MAX_RECORD_BYTES,
        RootRecord::valid,
    )
    .map_err(io::Error::other)?
    .read_only()
    .map_err(io::Error::other)?
    .ok_or_else(|| invalid("active runtime has no workspace registration"))?;
    let active = record.path();
    let paths = WorkspacePaths::new(&active, &DataPaths::new(data_root)?)?;
    if paths.workspace() != active || paths.runtime_id().as_bytes() != id {
        return Err(invalid(
            "active workspace registration does not match its canonical identity",
        ));
    }
    Ok(active)
}

/// The roots of every workspace a runtime runs for on this machine, sorted.
/// Only reads: it starts, repairs and creates nothing. A registration that
/// cannot be read is left out.
pub fn active_workspaces(data: &DataPaths) -> io::Result<Vec<PathBuf>> {
    let directory = data.root.join("workspaces");
    let _guard =
        match PrivateFileLock::try_existing(&directory.join(REGISTRY_LOCK), FileLockMode::Shared) {
            Ok(guard) => guard,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
    let mut active = Vec::new();
    for entry in fs::read_dir(&directory)?.take(MAX_REGISTRY_SCAN_ENTRIES) {
        let entry = entry?;
        let live =
            PrivateFileLock::try_existing(&entry.path().join(ACTIVITY), FileLockMode::Exclusive)
                .is_err_and(|error| error.kind() == io::ErrorKind::WouldBlock);
        if live
            && let Ok(root) = active_root(&entry.path(), entry.file_name().as_bytes(), &data.root)
        {
            active.push(root);
        }
    }
    active.sort();
    Ok(active)
}
