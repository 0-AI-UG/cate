use crate::state::staging_name;
use rustix::fs::{AtFlags, Mode, OFlags, RenameFlags, open, openat, renameat_with, unlinkat};
use std::{
    ffi::OsStr,
    fs::{File, TryLockError},
    io::{self, Write},
    os::unix::fs::MetadataExt,
    path::{Component, Path},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

#[derive(Debug, Clone, Copy)]
pub enum FileLockMode {
    Shared,
    Exclusive,
}

/// Retry only an occupied lock for the caller's bounded contention window.
pub fn retry_file_lock(
    wait: Duration,
    mut acquire: impl FnMut() -> io::Result<PrivateFileLock>,
) -> io::Result<PrivateFileLock> {
    let deadline = Instant::now() + wait;
    loop {
        match acquire() {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(error);
                }
                thread::sleep(remaining.min(Duration::from_millis(10)));
            }
            result => return result,
        }
    }
}

/// Content of a lock whose owner has not stored its first state yet.
const SETUP: &[u8] = b"setup\n";

/// Kernel-held lock on a private, persistent inode. Never unlink or atomically
/// replace a lock file: another process must observe the same locked inode.
///
/// A process that starts on another thread holds a copy of the descriptor until
/// it runs its program, so closing ours does not free the lock. Drop unlocks it.
pub struct PrivateFileLock {
    file: File,
    setup: bool,
    /// A process was given the lock to keep. Unlocking would take it away.
    handed_over: AtomicBool,
}

impl Drop for PrivateFileLock {
    fn drop(&mut self) {
        if !self.handed_over.load(Ordering::Acquire) {
            let _ = self.file.unlock();
        }
    }
}

impl PrivateFileLock {
    pub(crate) fn file(&self) -> &File {
        &self.file
    }
    /// A descriptor for a started process that keeps the lock after this owner
    /// is gone. The lock ends when the last copy closes.
    pub(crate) fn hand_over(&self) -> io::Result<File> {
        let file = self.file.try_clone()?;
        self.handed_over.store(true, Ordering::Release);
        Ok(file)
    }
    pub fn try_acquire(path: &Path, mode: FileLockMode) -> io::Result<Self> {
        Self::acquire(path, mode, Create::Empty)
    }
    /// Acquire exclusively for an owner of state that must never be recreated
    /// once it existed. A new lock is marked until [`Self::finish_setup`], so a
    /// process that ended during the first setup differs from lost state.
    pub fn try_acquire_for_setup(path: &Path) -> io::Result<Self> {
        Self::acquire(path, FileLockMode::Exclusive, Create::Setup)
    }
    /// Check an existing registration without creating probe artifacts.
    pub fn try_existing(path: &Path, mode: FileLockMode) -> io::Result<Self> {
        Self::acquire(path, mode, Create::Never)
    }
    /// Whether the first state was never confirmed as stored.
    pub fn in_setup(&self) -> bool {
        self.setup
    }
    /// Call once the first state is durable, before anyone relies on it.
    pub fn finish_setup(&mut self) -> io::Result<()> {
        if self.setup {
            self.file.set_len(0)?;
            self.file.sync_all()?;
            self.setup = false;
        }
        Ok(())
    }
    fn acquire(path: &Path, mode: FileLockMode, create: Create) -> io::Result<Self> {
        if !path.is_absolute()
            || path.file_name().is_none()
            || path.components().any(|part| part == Component::ParentDir)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid private lock path",
            ));
        }
        let parent = File::from(open(
            path.parent().expect("validated path"),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::empty(),
        )?);
        let metadata = parent.metadata()?;
        if metadata.uid() != rustix::process::geteuid().as_raw() || metadata.mode() & 0o777 != 0o700
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "lock directory must be owner-private",
            ));
        }
        let flags = OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
        let name = path.file_name().expect("validated name");
        // Separate exclusive creation from opening an existing inode. Concurrent
        // O_CREAT | O_NOFOLLOW opens can fail with ENOENT on native macOS.
        let created = match create {
            Create::Empty => match create_new(&parent, name, flags) {
                Ok(file) => Some(file),
                Err(rustix::io::Errno::EXIST) => None,
                Err(error) => return Err(error.into()),
            },
            Create::Setup => create_marked(&parent, name, flags)?,
            Create::Never => None,
        };
        let file = match created {
            Some(file) => file,
            None => File::from(openat(&parent, name, flags, Mode::empty())?),
        };
        let metadata = file.metadata()?;
        if !metadata.is_file()
            || metadata.uid() != rustix::process::geteuid().as_raw()
            || metadata.mode() & 0o777 != 0o600
            || metadata.nlink() != 1
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "lock must be an owner-private regular file with one link",
            ));
        }
        let result = match mode {
            FileLockMode::Shared => file.try_lock_shared(),
            FileLockMode::Exclusive => file.try_lock(),
        };
        result.map_err(|error| match error {
            TryLockError::WouldBlock => {
                io::Error::new(io::ErrorKind::WouldBlock, "private file lock is held")
            }
            TryLockError::Error(error) => error,
        })?;
        // The holder of the lock alone changes the mark.
        let setup = matches!(create, Create::Setup) && file.metadata()?.len() != 0;
        Ok(Self {
            file,
            setup,
            handed_over: AtomicBool::new(false),
        })
    }
}

#[derive(Clone, Copy)]
enum Create {
    Never,
    Empty,
    Setup,
}

fn create_new(parent: &File, name: &OsStr, flags: OFlags) -> rustix::io::Result<File> {
    openat(
        parent,
        name,
        flags | OFlags::CREATE | OFlags::EXCL,
        Mode::RUSR | Mode::WUSR,
    )
    .map(File::from)
}

/// The lock appears with its mark or not at all: a process that ends in
/// between leaves only a staged file. None when the lock already exists.
fn create_marked(parent: &File, name: &OsStr, flags: OFlags) -> io::Result<Option<File>> {
    if openat(parent, name, flags, Mode::empty()).is_ok() {
        return Ok(None);
    }
    let staged = staging_name();
    let mut file = create_new(parent, &staged, flags)?;
    let published = file
        .write_all(SETUP)
        .and_then(|()| file.sync_all())
        .and_then(|()| {
            renameat_with(parent, &staged, parent, name, RenameFlags::NOREPLACE)
                .map_err(io::Error::from)
        });
    if let Err(error) = published {
        let _ = unlinkat(parent, &staged, AtFlags::empty());
        return if error.kind() == io::ErrorKind::AlreadyExists {
            Ok(None)
        } else {
            Err(error)
        };
    }
    parent.sync_all()?;
    Ok(Some(file))
}
