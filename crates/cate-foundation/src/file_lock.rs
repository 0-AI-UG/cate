use rustix::fs::{Mode, OFlags, open, openat};
use std::{
    fs::{File, TryLockError},
    io,
    os::unix::fs::MetadataExt,
    path::{Component, Path},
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

/// Kernel-held lock on a private, persistent inode. Never unlink or atomically
/// replace a lock file: another process must observe the same locked inode.
pub struct PrivateFileLock {
    file: File,
    created: bool,
}

impl PrivateFileLock {
    pub(crate) fn try_clone_file(&self) -> io::Result<File> {
        self.file.try_clone()
    }
    /// Whether this acquisition created the persistent lock inode. Security
    /// owners can distinguish first initialization from missing established state.
    pub fn was_created(&self) -> bool {
        self.created
    }
    pub fn try_acquire(path: &Path, mode: FileLockMode) -> io::Result<Self> {
        Self::acquire(path, mode, true)
    }
    /// Check an existing registration without creating probe artifacts.
    pub fn try_existing(path: &Path, mode: FileLockMode) -> io::Result<Self> {
        Self::acquire(path, mode, false)
    }
    fn acquire(path: &Path, mode: FileLockMode, create: bool) -> io::Result<Self> {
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
        let created = if create {
            match openat(
                &parent,
                name,
                flags | OFlags::CREATE | OFlags::EXCL,
                Mode::RUSR | Mode::WUSR,
            ) {
                Ok(file) => Some(file),
                Err(rustix::io::Errno::EXIST) => None,
                Err(error) => return Err(error.into()),
            }
        } else {
            None
        };
        let was_created = created.is_some();
        let file = File::from(match created {
            Some(file) => file,
            None => openat(&parent, name, flags, Mode::empty())?,
        });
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
        Ok(Self {
            file,
            created: was_created,
        })
    }
}
