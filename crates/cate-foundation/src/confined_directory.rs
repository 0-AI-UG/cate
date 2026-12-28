use cap_std::fs::{Dir, MetadataExt as CapMetadataExt, OpenOptions, OpenOptionsExt, ReadDir};
use rustix::fs::{
    DirEntryExt, Mode, OFlags, RenameFlags, fsync, mkdirat, open, openat, renameat_with,
};
use sha2::{Digest, Sha256};
use std::{
    cmp::Ordering,
    collections::VecDeque,
    ffi::{OsStr, OsString},
    fs::{self, File, Metadata},
    io::{self, Read, Seek, SeekFrom, Write},
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Component, Path, PathBuf},
    sync::Arc,
};

/// A directory capability. The caller authorizes the injected root;
/// this primitive does not grant workspace access or expose the directory handle.
/// Relative symlinks may resolve within the root. Absolute symlinks are refused.
#[derive(Clone)]
pub struct ConfinedDirectory {
    directory: Arc<Dir>,
    root: PathBuf,
    identity: (u64, u64),
}

/// A no-overwrite rename or move prepared against exact parents and a source identity.
pub struct ConfinedRename {
    source_parent: Arc<MutationParent>,
    destination_parent: Arc<MutationParent>,
    source: OsString,
    destination: OsString,
    observed_source: RenameSource,
}

/// Whether an unsuccessful publication can still use its prepared source.
#[derive(Debug)]
pub struct ConfinedRenameFailure {
    pub error: io::Error,
    /// The move failed and the exact prepared source still occupies its path.
    pub source_unchanged: bool,
}

#[derive(PartialEq, Eq)]
struct RenameSource {
    identity: (u64, u64),
    is_directory: bool,
}

struct MutationParent {
    root: ConfinedDirectory,
    directory: Dir,
    path: PathBuf,
    identity: (u64, u64),
}

impl ConfinedRename {
    /// Native identity of the observed source entry.
    pub fn source_identity(&self) -> (u64, u64) {
        self.observed_source.identity
    }

    /// Whether the observed source is a directory.
    pub fn source_is_directory(&self) -> bool {
        self.observed_source.is_directory
    }

    /// Native identity of the prepared destination parent.
    pub fn destination_parent_identity(&self) -> (u64, u64) {
        self.destination_parent.identity
    }

    pub fn changes_parent(&self) -> bool {
        self.source_parent.identity != self.destination_parent.identity
    }

    /// Publish and sync the move after rechecking the prepared source and both parents.
    /// The native rename can take effect before a later sync or recheck fails.
    pub fn publish(self) -> io::Result<()> {
        self.publish_observed().map_err(|failure| failure.error)
    }

    /// On failure, identify an exact source that survived a refused move.
    pub fn publish_observed(self) -> Result<(), ConfinedRenameFailure> {
        if let Err(error) = self.move_entry() {
            let source_unchanged = self.source_parent.validate().is_ok()
                && self
                    .source_parent
                    .rename_source(&self.source)
                    .is_ok_and(|source| source == self.observed_source);
            return Err(ConfinedRenameFailure {
                error,
                source_unchanged,
            });
        }
        self.confirm_move().map_err(|error| ConfinedRenameFailure {
            error,
            source_unchanged: false,
        })
    }

    fn validate_parents(&self) -> io::Result<()> {
        self.source_parent.validate()?;
        if !Arc::ptr_eq(&self.source_parent, &self.destination_parent) {
            self.destination_parent.validate()?;
        }
        Ok(())
    }

    fn move_entry(&self) -> io::Result<()> {
        self.validate_parents()?;
        self.destination_parent.require_vacant(&self.destination)?;
        if self.source_parent.rename_source(&self.source)? != self.observed_source {
            return Err(rename_changed());
        }
        renameat_with(
            &self.source_parent.directory,
            &self.source,
            &self.destination_parent.directory,
            &self.destination,
            RenameFlags::NOREPLACE,
        )?;
        Ok(())
    }

    fn confirm_move(&self) -> io::Result<()> {
        fsync(&self.destination_parent.directory)?;
        if self.destination_parent.identity != self.source_parent.identity {
            fsync(&self.source_parent.directory)?;
        }
        self.validate_parents()?;
        if self.destination_parent.rename_source(&self.destination)? != self.observed_source {
            return Err(rename_changed());
        }
        Ok(())
    }
}

/// A permanent removal prepared against an exact parent and a source identity.
pub struct ConfinedRemoval {
    parent: MutationParent,
    name: OsString,
    observed_source: RenameSource,
}

impl ConfinedRemoval {
    /// Native identity of the observed entry.
    pub fn source_identity(&self) -> (u64, u64) {
        self.observed_source.identity
    }

    /// Whether the observed entry is a directory.
    pub fn source_is_directory(&self) -> bool {
        self.observed_source.is_directory
    }

    /// Recheck the parent and entry, remove it and sync the parent. A
    /// directory loses its contents first; symlinks, the entry itself or
    /// inside a removed directory, are unlinked, never followed. A directory removal that fails part way reports its
    /// source as changed.
    pub fn publish_observed(self) -> Result<(), ConfinedRenameFailure> {
        let unchanged = |error| ConfinedRenameFailure {
            error,
            source_unchanged: true,
        };
        let changed = |error| ConfinedRenameFailure {
            error,
            source_unchanged: false,
        };
        self.parent.validate().map_err(changed)?;
        let current = self.parent.removal_source(&self.name).map_err(changed)?;
        if current != self.observed_source {
            return Err(changed(rename_changed()));
        }
        if self.observed_source.is_directory {
            self.parent
                .directory
                .remove_dir_all(&self.name)
                .map_err(changed)?;
        } else if let Err(error) = self.parent.directory.remove_file(&self.name) {
            let survived = self
                .parent
                .removal_source(&self.name)
                .is_ok_and(|source| source == self.observed_source);
            return Err(if survived {
                unchanged(error)
            } else {
                changed(error)
            });
        }
        fsync(&self.parent.directory).map_err(|error| changed(error.into()))?;
        self.parent.validate().map_err(changed)
    }
}

impl MutationParent {
    fn validate(&self) -> io::Result<()> {
        let observed = self
            .root
            .unaliased_directory_identity(&self.path)
            .map_err(mutation_path_error)?;
        if observed != self.identity {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "directory parent changed during mutation",
            ));
        }
        Ok(())
    }

    fn rename_source(&self, name: &OsStr) -> io::Result<RenameSource> {
        let metadata = self.directory.symlink_metadata(name)?;
        if !metadata.is_file() && !metadata.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "rename source must be a regular file or directory",
            ));
        }
        Ok(RenameSource {
            identity: (metadata.dev(), metadata.ino()),
            is_directory: metadata.is_dir(),
        })
    }

    /// Like `rename_source`, but also admits a symlink, by its own identity.
    fn removal_source(&self, name: &OsStr) -> io::Result<RenameSource> {
        let metadata = self.directory.symlink_metadata(name)?;
        if !metadata.is_symlink() {
            return self.rename_source(name);
        }
        Ok(RenameSource {
            identity: (metadata.dev(), metadata.ino()),
            is_directory: false,
        })
    }

    fn require_vacant(&self, name: &OsStr) -> io::Result<()> {
        match self.directory.symlink_metadata(name) {
            Ok(_) => Err(rustix::io::Errno::EXIST.into()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }
}

/// A consistent bounded file capture. Contents deliberately have no Debug.
pub struct ConfinedFile {
    pub path: PathBuf,
    pub identity: (u64, u64),
    pub bytes: Vec<u8>,
}

/// Bounded ranges from a pinned append-only regular file.
pub struct ConfinedAppendWindow {
    pub stamp: ConfinedAppendStamp,
    pub head: Vec<u8>,
    pub offset: u64,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ConfinedAppendStamp {
    pub identity: (u64, u64),
    len: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

/// Keeps a verified append file's native identity alive across path changes.
pub struct ConfinedAppendPin {
    _file: File,
    identity: (u64, u64),
}

impl ConfinedAppendPin {
    /// Native identity for validating persisted observations across restarts.
    /// Creation time distinguishes a reused inode after the descriptor closes.
    pub fn durable_identity(&self) -> io::Result<((u64, u64), std::time::SystemTime)> {
        Ok((self.identity, self._file.metadata()?.created()?))
    }

    pub fn matches(&self, stamp: ConfinedAppendStamp) -> bool {
        self.identity == stamp.identity
    }
}

impl ConfinedAppendStamp {
    fn new(metadata: &Metadata) -> Self {
        Self {
            identity: identity(metadata),
            len: metadata.len(),
            modified: (metadata.mtime(), metadata.mtime_nsec()),
            changed: (metadata.ctime(), metadata.ctime_nsec()),
        }
    }
}

impl ConfinedDirectory {
    /// Native identity of the confined directory after checking its live name.
    pub fn durable_identity(&self) -> io::Result<((u64, u64), std::time::SystemTime)> {
        self.validate_root()?;
        let metadata = fs::symlink_metadata(&self.root)?;
        if !metadata.is_dir() || identity(&metadata) != self.identity {
            return Err(stale_root());
        }
        Ok((self.identity, metadata.created()?))
    }

    /// Read a bounded header and pin the exact file that supplied it.
    pub fn pin_append_header(
        &self,
        path: &Path,
        head_bytes: usize,
    ) -> io::Result<(Vec<u8>, ConfinedAppendPin)> {
        let (mut file, metadata) = self.open_append_file(path)?;
        let mut head = vec![0; (head_bytes as u64).min(metadata.len()) as usize];
        file.read_exact(&mut head)?;
        self.validate_append_file(path, &metadata)?;
        Ok((
            head,
            ConfinedAppendPin {
                _file: file,
                identity: identity(&metadata),
            },
        ))
    }

    pub fn append_stamp(&self, path: &Path) -> io::Result<ConfinedAppendStamp> {
        let (_file, metadata) = self.open_append_file(path)?;
        self.validate_append_file(path, &metadata)?;
        Ok(ConfinedAppendStamp::new(&metadata))
    }

    pub fn read_append_window(
        &self,
        path: &Path,
        head_bytes: usize,
        window_bytes: usize,
        before: Option<u64>,
    ) -> io::Result<ConfinedAppendWindow> {
        let (mut file, metadata) = self.open_append_file(path)?;
        let end = before.unwrap_or(metadata.len());
        if end > metadata.len() || window_bytes == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid append window",
            ));
        }
        let offset = end.saturating_sub(window_bytes as u64);
        let mut head = vec![0; (head_bytes as u64).min(metadata.len()) as usize];
        file.read_exact(&mut head)?;
        file.seek(SeekFrom::Start(offset))?;
        let mut bytes = vec![0; (end - offset) as usize];
        file.read_exact(&mut bytes)?;
        self.validate_append_file(path, &metadata)?;
        Ok(ConfinedAppendWindow {
            stamp: ConfinedAppendStamp::new(&metadata),
            head,
            offset,
            bytes,
        })
    }

    fn open_append_file(&self, path: &Path) -> io::Result<(File, Metadata)> {
        self.validate_path(path)?;
        self.validate_root()?;
        let mut options = OpenOptions::new();
        options
            .read(true)
            .custom_flags((OFlags::NONBLOCK | OFlags::NOFOLLOW).bits() as i32);
        let file = self.directory.open_with(path, &options)?.into_std();
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "read requires a regular file",
            ));
        }
        Ok((file, metadata))
    }

    fn validate_append_file(&self, path: &Path, metadata: &Metadata) -> io::Result<()> {
        let current = self.directory.symlink_metadata(path)?;
        self.validate_root()?;
        if !current.is_file()
            || (current.dev(), current.ino()) != identity(metadata)
            || current.len() < metadata.len()
            || (current.len() == metadata.len()
                && (
                    current.mtime(),
                    current.mtime_nsec(),
                    current.ctime(),
                    current.ctime_nsec(),
                ) != (
                    metadata.mtime(),
                    metadata.mtime_nsec(),
                    metadata.ctime(),
                    metadata.ctime_nsec(),
                ))
        {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "append file changed during read",
            ));
        }
        Ok(())
    }

    /// Open a bounded, paginated directory iterator. `.` identifies the root.
    /// The cursor retains capabilities, never an ambient absolute child path.
    pub fn list(&self, path: &Path) -> io::Result<DirectoryListing> {
        self.list_path(path, false)
    }

    /// List the exact relative directory without following aliases.
    pub fn list_unaliased(&self, path: &Path) -> io::Result<DirectoryListing> {
        self.list_path(path, true)
    }

    /// Observe the exact directory identity through the existing root capability.
    pub fn unaliased_directory_identity(&self, path: &Path) -> io::Result<(u64, u64)> {
        if path != Path::new(".") {
            self.validate_path(path)?;
        }
        self.validate_root()?;
        let metadata = self.listing_directory(path, true)?.dir_metadata()?;
        self.validate_root()?;
        Ok((metadata.dev(), metadata.ino()))
    }

    /// Open the exact relative directory without following aliases, as a
    /// descriptor a child process can change into.
    pub fn open_unaliased_directory(&self, path: &Path) -> io::Result<File> {
        self.validate_path(path)?;
        self.validate_root()?;
        let directory = self.listing_directory(path, true)?.into_std_file();
        self.validate_root()?;
        Ok(directory)
    }

    /// Create one owner-private directory beneath an existing exact parent.
    /// A stale parent after creation is reported without trying to remove an entry.
    pub fn create_directory(&self, path: &Path) -> io::Result<()> {
        self.validate_path(path)?;
        // Path components discard a trailing dot, which cannot name a new entry.
        if path
            .as_os_str()
            .as_bytes()
            .rsplit(|byte| *byte == b'/')
            .find(|name| !name.is_empty())
            == Some(b".".as_slice())
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.create_entry(path, |directory, name| {
            mkdirat(directory, name, Mode::RWXU)?;
            Ok(())
        })
    }

    /// Create and sync one owner-private empty file beneath an existing exact parent.
    /// A failure after publication leaves the entry available for observation.
    pub fn create_empty_file(&self, path: &Path) -> io::Result<()> {
        self.validate_capture_path(path)?;
        self.create_entry(path, |directory, name| {
            let file = openat(
                directory,
                name,
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::RUSR | Mode::WUSR,
            )?;
            fsync(&file)?;
            Ok(())
        })
    }

    /// Prepare one regular-file or directory rename within its exact existing parent.
    pub fn prepare_rename_entry(
        &self,
        source: &Path,
        destination: &Path,
    ) -> io::Result<ConfinedRename> {
        if source.parent() != destination.parent() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "rename requires the same directory parent",
            ));
        }
        self.prepare_move_entry(source, self, destination)
    }

    /// Prepare a native no-overwrite move between two caller-authorized directory
    /// capabilities. Both paths must have existing, unaliased parents.
    /// Publishing across filesystems fails instead of copying.
    pub fn prepare_move_entry(
        &self,
        source: &Path,
        destination_root: &ConfinedDirectory,
        destination: &Path,
    ) -> io::Result<ConfinedRename> {
        self.validate_capture_path(source)?;
        destination_root.validate_capture_path(destination)?;
        let (source_path, source) = entry_components(source)?;
        let (destination_path, destination) = entry_components(destination)?;
        let source_parent = Arc::new(self.open_mutation_parent(source_path)?);
        let observed_source = source_parent.rename_source(source)?;
        let destination_parent = if Arc::ptr_eq(&self.directory, &destination_root.directory)
            && source_path == destination_path
        {
            source_parent.clone()
        } else {
            Arc::new(destination_root.open_mutation_parent(destination_path)?)
        };
        destination_parent.require_vacant(destination)?;
        let prepared = ConfinedRename {
            source_parent,
            destination_parent,
            source: source.to_owned(),
            destination: destination.to_owned(),
            observed_source,
        };
        prepared.validate_parents()?;
        Ok(prepared)
    }

    /// Prepare the permanent removal of one regular file, directory or
    /// symlink (the link itself, never its target) beneath its exact
    /// existing parent.
    pub fn prepare_remove_entry(&self, path: &Path) -> io::Result<ConfinedRemoval> {
        self.validate_capture_path(path)?;
        let (parent, name) = entry_components(path)?;
        let parent = self.open_mutation_parent(parent)?;
        let observed_source = parent.removal_source(name)?;
        parent.validate()?;
        Ok(ConfinedRemoval {
            parent,
            name: name.to_owned(),
            observed_source,
        })
    }

    /// Check whether an exact entry is absent without following its directory or leaf aliases.
    pub fn unaliased_entry_missing(&self, path: &Path) -> io::Result<bool> {
        self.validate_capture_path(path)?;
        let (parent, name) = entry_components(path)?;
        let parent = self.open_mutation_parent(parent)?;
        let absent = match parent.directory.symlink_metadata(name) {
            Ok(_) => false,
            Err(error) if error.kind() == io::ErrorKind::NotFound => true,
            Err(error) => return Err(error),
        };
        parent.validate()?;
        Ok(absent)
    }

    /// Observe a single-link regular file without following aliases or opening its contents.
    pub fn unaliased_single_file_identity(&self, path: &Path) -> io::Result<(u64, u64)> {
        self.validate_capture_path(path)?;
        self.validate_root()?;
        let (parent, name) = entry_components(path)?;
        let directory = self.listing_directory(parent, true)?;
        let parent_metadata = directory.dir_metadata()?;
        let observe = |directory: &Dir| {
            let metadata = directory.symlink_metadata(name)?;
            if !metadata.is_file() || metadata.nlink() != 1 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "expected a regular file with one link",
                ));
            }
            Ok((metadata.dev(), metadata.ino()))
        };
        let file = observe(&directory)?;
        let current = self.listing_directory(parent, true)?;
        let current_metadata = current.dir_metadata()?;
        if (parent_metadata.dev(), parent_metadata.ino())
            != (current_metadata.dev(), current_metadata.ino())
            || observe(&current)? != file
        {
            return Err(directory_changed());
        }
        self.validate_root()?;
        Ok(file)
    }

    fn create_entry(
        &self,
        path: &Path,
        create: impl FnOnce(&Dir, &OsStr) -> io::Result<()>,
    ) -> io::Result<()> {
        let (parent, name) = entry_components(path)?;
        let parent = self.open_mutation_parent(parent)?;
        create(&parent.directory, name)?;
        fsync(&parent.directory)?;
        parent.validate()
    }

    fn open_mutation_parent(&self, path: &Path) -> io::Result<MutationParent> {
        self.validate_root()?;
        let directory = self
            .listing_directory(path, true)
            .map_err(mutation_path_error)?;
        let metadata = directory.dir_metadata()?;
        // Linux traversal can return an O_PATH descriptor. Open the same
        // directory for synchronization before publishing the new entry.
        let directory = File::from(openat(
            &directory,
            ".",
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?);
        let parent = MutationParent {
            root: self.clone(),
            directory: Dir::from_std_file(directory),
            path: path.to_owned(),
            identity: (metadata.dev(), metadata.ino()),
        };
        parent.validate()?;
        Ok(parent)
    }

    fn list_path(&self, path: &Path, unaliased: bool) -> io::Result<DirectoryListing> {
        if path != Path::new(".")
            && (path.as_os_str().is_empty()
                || path
                    .components()
                    .any(|part| !matches!(part, Component::Normal(_))))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "directory path must be relative without traversal",
            ));
        }
        self.validate_root()?;
        let directory = self.listing_directory(path, unaliased)?;
        let baseline = stamp(&directory)?;
        let listing = DirectoryListing {
            observation: DirectoryObservation {
                root: self.clone(),
                path: path.to_owned(),
                baseline,
                unaliased,
            },
            entries: directory.entries()?,
            directory,
            pending: None,
            order: None,
            ordered: Vec::new(),
        };
        listing.validate()?;
        Ok(listing)
    }
    /// Open an already canonical absolute root, rejecting aliases and replacement
    /// between path inspection and descriptor acquisition.
    pub fn open(root: &Path) -> io::Result<Self> {
        if !root.is_absolute() || fs::canonicalize(root)? != root {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "root must be canonical",
            ));
        }
        let before = fs::symlink_metadata(root)?;
        let file = File::from(open(
            root,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?);
        let metadata = file.metadata()?;
        if !before.is_dir() || identity(&before) != identity(&metadata) {
            return Err(stale_root());
        }
        let directory = Self {
            directory: Arc::new(Dir::from_std_file(file)),
            root: root.to_owned(),
            identity: identity(&metadata),
        };
        directory.validate_root()?;
        Ok(directory)
    }

    /// Read one regular file with a caller-supplied byte bound. No absolute path,
    /// parent traversal, special file, write or ambient filesystem fallback is
    /// available. Native path names are preserved without UTF-8 conversion.
    /// Synchronous I/O belongs on the caller's bounded blocking worker.
    pub fn read(&self, path: &Path, max_bytes: usize) -> io::Result<Vec<u8>> {
        self.read_file(path, max_bytes).map(|(bytes, _)| bytes)
    }

    /// Observe a regular file using the same confined open as byte capture.
    /// The returned token identifies native metadata, not file contents.
    pub fn read_version(&self, path: &Path, max_bytes: u64) -> io::Result<[u8; 32]> {
        let file = self.open_read_file(path)?;
        let metadata = file.metadata()?;
        let version = Self::metadata_version(&metadata, max_bytes)?;
        self.validate_root()?;
        Ok(version)
    }

    /// Observe metadata without following directory or file aliases.
    pub fn unaliased_read_version(&self, path: &Path, max_bytes: u64) -> io::Result<[u8; 32]> {
        self.validate_capture_path(path)?;
        self.validate_root()?;
        let metadata = self.open_unaliased_file(path)?.metadata()?;
        let version = Self::metadata_version(&metadata, max_bytes)?;
        if ConfinedAppendStamp::new(&metadata)
            != ConfinedAppendStamp::new(&self.open_unaliased_file(path)?.metadata()?)
        {
            return Err(directory_changed());
        }
        self.validate_root()?;
        Ok(version)
    }

    fn metadata_version(metadata: &Metadata, max_bytes: u64) -> io::Result<[u8; 32]> {
        if !metadata.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "read requires a regular file",
            ));
        }
        if metadata.len() > max_bytes {
            return Err(too_large());
        }
        let mut digest = Sha256::new();
        digest.update(metadata.dev().to_le_bytes());
        digest.update(metadata.ino().to_le_bytes());
        digest.update(metadata.len().to_le_bytes());
        digest.update(metadata.mtime().to_le_bytes());
        digest.update(metadata.mtime_nsec().to_le_bytes());
        digest.update(metadata.ctime().to_le_bytes());
        digest.update(metadata.ctime_nsec().to_le_bytes());
        Ok(digest.finalize().into())
    }

    /// The first `max_bytes` of a regular file of any size, through its exact
    /// relative components.
    pub fn read_start(&self, path: &Path, max_bytes: usize) -> io::Result<Vec<u8>> {
        self.validate_capture_path(path)?;
        self.validate_root()?;
        let file = self.open_unaliased_file(path)?;
        if !file.metadata()?.is_file() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut bytes = Vec::new();
        io::Read::take(file, max_bytes as u64).read_to_end(&mut bytes)?;
        self.validate_root()?;
        Ok(bytes)
    }

    /// Capture a regular file through its exact relative components.
    pub fn read_unaliased(&self, path: &Path, max_bytes: usize) -> io::Result<Vec<u8>> {
        self.read_unaliased_with_metadata(path, max_bytes)
            .map(|(bytes, _)| bytes)
    }

    /// Capture bytes and metadata from the same confined regular file.
    pub fn read_unaliased_with_metadata(
        &self,
        path: &Path,
        max_bytes: usize,
    ) -> io::Result<(Vec<u8>, Metadata)> {
        self.validate_capture_path(path)?;
        self.validate_root()?;
        let observed = self.capture_unaliased(path, max_bytes)?;
        self.validate_root()?;
        Ok(observed)
    }

    fn capture_unaliased(&self, path: &Path, max_bytes: usize) -> io::Result<(Vec<u8>, Metadata)> {
        let (bytes, captured) = self.capture_regular(self.open_unaliased_file(path)?, max_bytes)?;
        if ConfinedAppendStamp::new(&captured)
            != ConfinedAppendStamp::new(&self.open_unaliased_file(path)?.metadata()?)
        {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "file path changed during capture",
            ));
        }
        Ok((bytes, captured))
    }

    fn open_unaliased_file(&self, path: &Path) -> io::Result<File> {
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty());
        let directory = self.listing_directory(parent.unwrap_or(Path::new(".")), true)?;
        let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        open_exact_file(&directory, name)
    }

    fn listing_directory(&self, path: &Path, unaliased: bool) -> io::Result<Dir> {
        if !unaliased || path == Path::new(".") {
            return self.directory.open_dir(path);
        }
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        // Match cap-std traversal on platforms where lookup needs search
        // permission but need not have permission to enumerate the directory.
        #[cfg(any(
            target_os = "android",
            target_os = "emscripten",
            target_os = "freebsd",
            target_os = "fuchsia",
            target_os = "linux",
            target_os = "redox"
        ))]
        let flags = flags | OFlags::PATH;
        let mut directory = self.directory.open_dir(".")?;
        for part in path.components() {
            let Component::Normal(name) = part else {
                return Err(io::ErrorKind::InvalidInput.into());
            };
            directory =
                Dir::from_std_file(File::from(openat(&directory, name, flags, Mode::empty())?));
        }
        Ok(directory)
    }

    /// Resolve aliases inside the capability, then bind bytes to the canonical
    /// relative path and native file identity. Replacement requires retry.
    pub fn read_canonical(&self, path: &Path, max_bytes: usize) -> io::Result<ConfinedFile> {
        self.validate_capture_path(path)?;
        self.validate_root()?;
        let canonical = self.canonical_path(path)?;
        let (bytes, metadata) = self.capture_unaliased(&canonical, max_bytes)?;
        if self.canonical_path(path)? != canonical {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "file path changed during capture",
            ));
        }
        self.validate_root()?;
        Ok(ConfinedFile {
            path: canonical,
            identity: identity(&metadata),
            bytes,
        })
    }

    /// As `read_canonical`, but hands out the open file, so that a caller
    /// reads only the parts it needs of one of any size.
    pub fn open_canonical(&self, path: &Path) -> io::Result<(PathBuf, File)> {
        self.validate_capture_path(path)?;
        self.validate_root()?;
        let canonical = self.canonical_path(path)?;
        let file = self.open_unaliased_file(&canonical)?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "read requires a regular file",
            ));
        }
        self.validate_root()?;
        Ok((canonical, file))
    }

    /// `path` with its aliases resolved inside the capability.
    pub fn canonical(&self, path: &Path) -> io::Result<PathBuf> {
        self.validate_root()?;
        self.canonical_path(path)
    }

    // cap-std canonicalize opens the final component without NONBLOCK. Resolve
    // metadata/link names only, then capture through the resolved components.
    // This is a path key, not filesystem authority: every lookup stays confined.
    fn canonical_path(&self, path: &Path) -> io::Result<PathBuf> {
        let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "invalid canonical file path");
        if path.as_os_str().len() > 64 * 1024 {
            return Err(invalid());
        }
        let mut pending: VecDeque<_> = path
            .components()
            .map(|c| c.as_os_str().to_owned())
            .collect();
        let mut resolved = PathBuf::new();
        let mut links = 0;
        let mut steps = 0;
        while let Some(component) = pending.pop_front() {
            steps += 1;
            if steps > 4096 {
                return Err(invalid());
            }
            if component == "." {
                continue;
            }
            if component == ".." {
                if !resolved.pop() {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "path escapes root",
                    ));
                }
                continue;
            }
            resolved.push(component);
            let metadata = self.directory.symlink_metadata(&resolved)?;
            if metadata.file_type().is_symlink() {
                links += 1;
                if links > 40 {
                    return Err(invalid());
                }
                let target = self.directory.read_link(&resolved)?;
                if target.is_absolute() || target.as_os_str().len() > 64 * 1024 {
                    return Err(invalid());
                }
                resolved.pop();
                if has_directory_suffix(&target) {
                    // Components omit trailing slashes and dots. Keep the
                    // target's last component subject to the directory check.
                    pending.push_front(".".into());
                }
                for part in target.components().rev() {
                    pending.push_front(part.as_os_str().to_owned());
                }
            } else if !pending.is_empty() && !metadata.is_dir() {
                return Err(invalid());
            }
            if resolved.as_os_str().len() > 64 * 1024 || pending.len() > 4096 {
                return Err(invalid());
            }
        }
        if resolved.as_os_str().is_empty() {
            return Err(invalid());
        }
        Ok(resolved)
    }

    fn validate_capture_path(&self, path: &Path) -> io::Result<()> {
        self.validate_path(path)?;
        if has_directory_suffix(path) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "file path has a directory suffix",
            ));
        }
        Ok(())
    }

    fn validate_path(&self, path: &Path) -> io::Result<()> {
        if path.as_os_str().is_empty()
            || path
                .components()
                .any(|part| !matches!(part, Component::Normal(_)))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "file path must be relative without traversal",
            ));
        }
        Ok(())
    }
    fn read_file(&self, path: &Path, max_bytes: usize) -> io::Result<(Vec<u8>, Metadata)> {
        self.capture_regular(self.open_read_file(path)?, max_bytes)
    }

    fn open_read_file(&self, path: &Path) -> io::Result<File> {
        self.validate_path(path)?;
        self.validate_root()?;
        let mut options = OpenOptions::new();
        options
            .read(true)
            .custom_flags(OFlags::NONBLOCK.bits() as i32);
        Ok(self.directory.open_with(path, &options)?.into_std())
    }

    fn capture_regular(&self, file: File, max_bytes: usize) -> io::Result<(Vec<u8>, Metadata)> {
        let mut bytes = Vec::new();
        let (_, metadata) = self.copy_regular(file, max_bytes, None, &mut bytes)?;
        Ok((bytes, metadata))
    }

    fn copy_regular(
        &self,
        mut file: File,
        max_bytes: usize,
        observed: Option<(u64, u64)>,
        destination: &mut impl Write,
    ) -> io::Result<(u64, Metadata)> {
        let max_bytes = u64::try_from(max_bytes)
            .ok()
            .filter(|&value| value < u64::MAX)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid read bound"))?;
        let before = file.metadata()?;
        if observed.is_some_and(|expected| !before.is_file() || identity(&before) != expected) {
            return Err(directory_changed());
        }
        if !before.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "read requires a regular file",
            ));
        }
        if before.len() > max_bytes {
            return Err(too_large());
        }
        let copied = io::copy(&mut (&mut file).take(max_bytes), destination)?;
        if copied == max_bytes && io::copy(&mut (&mut file).take(1), &mut io::sink())? != 0 {
            return Err(too_large());
        }
        let after = file.metadata()?;
        self.validate_root()?;
        if identity(&before) != identity(&after)
            || before.len() != after.len()
            || after.len() != copied
            || (
                before.mtime(),
                before.mtime_nsec(),
                before.ctime(),
                before.ctime_nsec(),
            ) != (
                after.mtime(),
                after.mtime_nsec(),
                after.ctime(),
                after.ctime_nsec(),
            )
        {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "file changed during read",
            ));
        }
        Ok((copied, after))
    }

    fn validate_root(&self) -> io::Result<()> {
        let metadata = fs::symlink_metadata(&self.root)?;
        if !metadata.is_dir()
            || identity(&metadata) != self.identity
            || fs::canonicalize(&self.root)? != self.root
        {
            return Err(stale_root());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectoryEntryKind {
    File,
    Directory,
    Symlink,
    Other,
}
#[derive(Debug)]
pub struct DirectoryEntry {
    pub name: OsString,
    pub kind: DirectoryEntryKind,
    /// Native identity for regular files, directories and symlinks (the link
    /// itself) observed by the iterator.
    pub identity: Option<(u64, u64)>,
}
pub struct DirectoryPage {
    pub entries: Vec<DirectoryEntry>,
    pub complete: bool,
}
pub struct DirectoryListing {
    observation: DirectoryObservation,
    directory: Dir,
    entries: ReadDir,
    pending: Option<DirectoryEntry>,
    order: Option<DirectoryOrder>,
    /// Entries already read and put in order, the next one last.
    ordered: Vec<cap_std::fs::DirEntry>,
}

/// Which entries a person's listing shows, and as what they compare.
#[derive(Clone, Copy)]
pub struct DirectoryOrder {
    pub shows: fn(&OsStr, DirectoryEntryKind) -> bool,
    pub precedes: fn((&OsStr, DirectoryEntryKind), (&OsStr, DirectoryEntryKind)) -> Ordering,
}
/// Larger directories are ordered in parts of this many entries.
const ORDERED_ENTRIES: usize = 100_000;

fn entry_kind(kind: cap_std::fs::FileType) -> DirectoryEntryKind {
    if kind.is_symlink() {
        DirectoryEntryKind::Symlink
    } else if kind.is_dir() {
        DirectoryEntryKind::Directory
    } else if kind.is_file() {
        DirectoryEntryKind::File
    } else {
        DirectoryEntryKind::Other
    }
}

/// A confined directory identity and metadata baseline without an open iterator.
#[derive(Clone)]
pub struct DirectoryObservation {
    root: ConfinedDirectory,
    path: PathBuf,
    baseline: DirectoryStamp,
    unaliased: bool,
}
#[derive(Clone, PartialEq, Eq)]
struct DirectoryStamp {
    device: u64,
    inode: u64,
    mtime: (i64, i64),
    ctime: (i64, i64),
}
fn stamp(directory: &Dir) -> io::Result<DirectoryStamp> {
    let metadata = directory.dir_metadata()?;
    Ok(DirectoryStamp {
        device: metadata.dev(),
        inode: metadata.ino(),
        mtime: (metadata.mtime(), metadata.mtime_nsec()),
        ctime: (metadata.ctime(), metadata.ctime_nsec()),
    })
}
impl DirectoryObservation {
    /// The device and inode captured when the directory was opened for listing.
    pub fn identity(&self) -> (u64, u64) {
        (self.baseline.device, self.baseline.inode)
    }

    pub fn unchanged(&self) -> io::Result<bool> {
        self.root.validate_root()?;
        let current = self.root.listing_directory(&self.path, self.unaliased)?;
        let unchanged = stamp(&current)? == self.baseline;
        self.root.validate_root()?;
        Ok(unchanged)
    }

    /// Capture the observed regular file through the exact, unaliased listed directory.
    pub fn read_listed(
        &self,
        name: &OsStr,
        identity: (u64, u64),
        max_bytes: usize,
    ) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        self.copy_listed(name, identity, max_bytes, &mut bytes)?;
        Ok(bytes)
    }

    /// Copy the observed regular file through the exact, unaliased listed directory.
    /// The destination receives at most `max_bytes` and must be discarded on
    /// error, including when the final observation checks fail after the copy.
    pub fn copy_listed(
        &self,
        name: &OsStr,
        identity: (u64, u64),
        max_bytes: usize,
        destination: &mut impl Write,
    ) -> io::Result<u64> {
        let raw = name.as_bytes();
        if raw.is_empty() || matches!(raw, b"." | b"..") || raw.contains(&b'/') || raw.contains(&0)
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let directory = self.open_listed_directory()?;
        let file = open_exact_file(&directory, name)?;
        let (copied, captured) =
            self.root
                .copy_regular(file, max_bytes, Some(identity), destination)?;
        let current = self.open_listed_directory()?;
        if ConfinedAppendStamp::new(&captured)
            != ConfinedAppendStamp::new(&open_exact_file(&current, name)?.metadata()?)
            || stamp(&directory)? != self.baseline
            || stamp(&current)? != self.baseline
        {
            return Err(directory_changed());
        }
        self.root.validate_root()?;
        Ok(copied)
    }

    fn open_listed_directory(&self) -> io::Result<Dir> {
        self.root.validate_root()?;
        let directory = self.root.listing_directory(&self.path, true)?;
        if stamp(&directory)? != self.baseline {
            return Err(directory_changed());
        }
        Ok(directory)
    }
}
impl DirectoryListing {
    pub fn observation(&self) -> DirectoryObservation {
        self.observation.clone()
    }

    fn validate(&self) -> io::Result<()> {
        if !self.observation.unchanged()? || stamp(&self.directory)? != self.observation.baseline {
            return Err(directory_changed());
        }
        Ok(())
    }
    /// Pages come in `order` and leave out what it does not show.
    pub fn in_order(mut self, order: DirectoryOrder) -> Self {
        self.order = Some(order);
        self
    }

    fn next_entry(&mut self) -> io::Result<Option<cap_std::fs::DirEntry>> {
        let Some(order) = self.order else {
            return self.entries.next().transpose();
        };
        if self.ordered.is_empty() {
            let mut entries = Vec::new();
            for entry in self.entries.by_ref() {
                let entry = entry?;
                let (name, kind) = (entry.file_name(), entry_kind(entry.file_type()?));
                if (order.shows)(&name, kind) {
                    entries.push((name, kind, entry));
                }
                if entries.len() == ORDERED_ENTRIES {
                    break;
                }
            }
            entries.sort_by(|a, b| (order.precedes)((&b.0, b.1), (&a.0, a.1)));
            self.ordered = entries.into_iter().map(|(.., entry)| entry).collect();
        }
        Ok(self.ordered.pop())
    }

    /// At most max_entries plus one lookahead entry is examined. Name bytes and
    /// result count are bounded independently. Order is native enumeration order
    /// unless the listing has its own.
    /// Metadata checks detect changes; they do not provide an atomic snapshot.
    pub fn next_page(
        &mut self,
        max_entries: usize,
        max_name_bytes: usize,
    ) -> io::Result<DirectoryPage> {
        if max_entries == 0 || max_name_bytes == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "directory page bounds must be positive",
            ));
        }
        self.validate()?;
        let mut page = DirectoryPage {
            entries: Vec::new(),
            complete: false,
        };
        let mut bytes = 0;
        loop {
            if self.pending.is_none()
                && let Some(entry) = self.next_entry()?
            {
                let kind = entry.file_type()?;
                let identity = if kind.is_file() || kind.is_dir() || kind.is_symlink() {
                    // The entry's own metadata: a symlink is not followed.
                    match entry.metadata() {
                        Ok(metadata)
                            if metadata.is_file() == kind.is_file()
                                && metadata.is_dir() == kind.is_dir()
                                && metadata.is_symlink() == kind.is_symlink()
                                && metadata.ino() == entry.ino() =>
                        {
                            Some((metadata.dev(), metadata.ino()))
                        }
                        // A mount can have a different identity than its
                        // directory entry. Keep the row without a capture receipt.
                        Ok(_) => None,
                        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => None,
                        Err(error) if error.kind() == io::ErrorKind::NotFound => {
                            return Err(directory_changed());
                        }
                        Err(error) => return Err(error),
                    }
                } else {
                    None
                };
                self.pending = Some(DirectoryEntry {
                    name: entry.file_name(),
                    identity,
                    kind: entry_kind(kind),
                });
            }
            let Some(entry) = &self.pending else {
                page.complete = true;
                break;
            };
            let size = entry.name.as_bytes().len();
            if size > max_name_bytes {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "directory name exceeds page bound",
                ));
            }
            if page.entries.len() == max_entries || size > max_name_bytes - bytes {
                break;
            }
            bytes += size;
            page.entries
                .push(self.pending.take().expect("inspected pending entry"));
        }
        self.validate()?;
        Ok(page)
    }
}

fn open_exact_file(directory: &Dir, name: &OsStr) -> io::Result<File> {
    Ok(File::from(openat(
        directory,
        name,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?))
}

fn directory_changed() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "directory observation changed")
}

fn has_directory_suffix(path: &Path) -> bool {
    let name = path.as_os_str().as_bytes();
    name.ends_with(b"/") || name.ends_with(b"/.")
}

fn entry_components(path: &Path) -> io::Result<(&Path, &OsStr)> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    Ok((parent, name))
}

fn mutation_path_error(error: io::Error) -> io::Error {
    if error.raw_os_error() == Some(rustix::io::Errno::LOOP.raw_os_error()) {
        return io::Error::new(
            io::ErrorKind::NotADirectory,
            "directory parent must be unaliased",
        );
    }
    error
}

fn rename_changed() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "entry changed during rename")
}

fn identity(metadata: &Metadata) -> (u64, u64) {
    (metadata.dev(), metadata.ino())
}
fn stale_root() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "directory root was replaced",
    )
}
fn too_large() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "file exceeds read bound")
}

mod copy;
mod replacement;
pub use replacement::{
    ConfinedDirectoryPublisher, ConfinedFileWriter, DirectoryCopyLimits, FileContentVersion,
    FileReplacement, FileReplacementState,
};
