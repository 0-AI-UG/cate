use crate::repository::MAX_GIT_METADATA_BYTES;
use rustix::fs::{
    AtFlags, Mode, OFlags, RenameFlags, fstat, open, openat, renameat, renameat_with, statat,
    unlinkat,
};
use std::{
    cell::RefCell,
    fs::{File, Metadata, Permissions},
    io::{self, Read, Write},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
};

const INDEX: &str = "index";
const LOCK: &str = "index.lock";

/// The Git administration directory verified by the repository owner.
pub(super) struct IndexDirectory {
    path: PathBuf,
    directory: File,
    identity: (u64, u64),
}

impl IndexDirectory {
    pub(super) fn open(path: &Path, expected_identity: (u64, u64)) -> io::Result<Self> {
        if !path.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Git administration path must be absolute",
            ));
        }
        let directory = verified_directory(path, expected_identity)?;
        Ok(Self {
            path: path.to_owned(),
            directory,
            identity: expected_identity,
        })
    }

    pub(super) fn read(&self) -> io::Result<Option<Vec<u8>>> {
        Ok(self.read_file()?.map(|file| file.bytes))
    }

    pub(super) fn read_file(&self) -> io::Result<Option<IndexFile>> {
        self.verify_directory()?;
        let snapshot = IndexFile::read(&self.directory)?;
        self.verify_directory()?;
        Ok(snapshot)
    }

    /// Keep the verified native Git index locked during `work`.
    pub(super) fn with_locked_index<T>(
        &self,
        expected: &IndexFile,
        work: impl FnOnce(&LockedIndex<'_>) -> T,
    ) -> io::Result<T> {
        self.verify_directory()?;
        let lock = IndexLock::acquire(&self.directory)?;
        let locked = LockedIndex {
            directory: self,
            expected,
            lock: RefCell::new(lock),
        };
        locked.verify()?;
        Ok(work(&locked))
    }

    /// Commit prepared index bytes under Git's native lock. Recheck any
    /// caller-owned observations immediately before publishing the lock file.
    pub(super) fn publish(
        &self,
        expected: Option<&[u8]>,
        replacement: &[u8],
        verify: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        if replacement.len() as u64 > MAX_GIT_METADATA_BYTES {
            return Err(index_too_large());
        }
        self.verify_directory()?;
        let mut lock = IndexLock::acquire(&self.directory)?;
        let current = IndexFile::read(&self.directory)?;
        if current.as_ref().map(|file| file.bytes.as_slice()) != expected {
            return Err(changed_index());
        }
        lock.file.write_all(replacement)?;
        if let Some(current) = &current {
            lock.file
                .set_permissions(Permissions::from_mode(current.metadata.mode() & 0o777))?;
            // Git compares the content of a file that is not older than its
            // index. A later time would hide its edit of the same length.
            lock.file.set_modified(current.metadata.modified()?)?;
        }
        lock.file.sync_all()?;
        let staged_stamp = file_stamp(&lock.file.metadata()?);
        verify()?;
        let observed = IndexFile::read(&self.directory)?;
        if observed.as_ref().map(|file| &file.bytes) != current.as_ref().map(|file| &file.bytes)
            || observed.as_ref().map(|file| file_stamp(&file.metadata))
                != current.as_ref().map(|file| file_stamp(&file.metadata))
        {
            return Err(changed_index());
        }
        self.verify_directory()?;
        if file_stamp(&lock.file.metadata()?) != staged_stamp {
            return Err(changed_index());
        }
        lock.verify()?;
        if current.is_some() {
            renameat(&self.directory, LOCK, &self.directory, INDEX)?;
        } else {
            match renameat_with(
                &self.directory,
                LOCK,
                &self.directory,
                INDEX,
                RenameFlags::NOREPLACE,
            ) {
                Ok(()) => {}
                Err(rustix::io::Errno::EXIST) => return Err(changed_index()),
                Err(error) => return Err(error.into()),
            }
        }
        lock.published = true;
        self.directory
            .sync_all()
            .map_err(|error| io::Error::other(IndexSyncFailure(error)))
    }

    fn verify_directory(&self) -> io::Result<()> {
        verified_directory(&self.path, self.identity).map(drop)
    }
}

/// The expected index under Git's native lock.
pub(super) struct LockedIndex<'a> {
    directory: &'a IndexDirectory,
    expected: &'a IndexFile,
    lock: RefCell<IndexLock<'a>>,
}

impl LockedIndex<'_> {
    pub(super) fn verify(&self) -> io::Result<()> {
        self.lock.borrow().verify()?;
        let current = self.directory.read_file()?.ok_or_else(changed_index)?;
        if current.bytes != self.expected.bytes || current.stamp() != self.expected.stamp() {
            return Err(changed_index());
        }
        Ok(())
    }

    /// Replace the index, which also releases the lock.
    pub(super) fn replace(&self, bytes: &[u8]) -> io::Result<()> {
        if bytes.len() as u64 > MAX_GIT_METADATA_BYTES {
            return Err(index_too_large());
        }
        let mut lock = self.lock.borrow_mut();
        lock.file.write_all(bytes)?;
        lock.file.set_permissions(Permissions::from_mode(
            self.expected.metadata.mode() & 0o777,
        ))?;
        lock.file.sync_all()?;
        drop(lock);
        self.verify()?;
        let directory = &self.directory.directory;
        renameat(directory, LOCK, directory, INDEX)?;
        self.lock.borrow_mut().published = true;
        // The replacement is in place. A failed sync cannot undo it.
        let _ = directory.sync_all();
        Ok(())
    }
}

#[derive(Debug)]
pub(super) struct IndexSyncFailure(io::Error);

impl std::fmt::Display for IndexSyncFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "Git index was replaced and directory sync failed: {}",
            self.0
        )
    }
}

impl std::error::Error for IndexSyncFailure {}

pub(super) fn verified_directory(path: &Path, identity: (u64, u64)) -> io::Result<File> {
    let file = File::from(open(
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?);
    let metadata = file.metadata()?;
    if (metadata.dev(), metadata.ino()) != identity {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "Git administration directory changed",
        ));
    }
    Ok(file)
}

pub(super) struct IndexFile {
    pub(super) bytes: Vec<u8>,
    metadata: Metadata,
}

impl IndexFile {
    pub(super) fn stamp(&self) -> (u64, u64, u64, i64, i64) {
        file_stamp(&self.metadata)
    }

    fn read(directory: &File) -> io::Result<Option<Self>> {
        let file = match openat(
            directory,
            INDEX,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        ) {
            Ok(file) => File::from(file),
            Err(rustix::io::Errno::NOENT) => {
                return match statat(directory, INDEX, AtFlags::SYMLINK_NOFOLLOW) {
                    Err(rustix::io::Errno::NOENT) => Ok(None),
                    Ok(_) => Err(changed_index()),
                    Err(error) => Err(error.into()),
                };
            }
            Err(error) => return Err(error.into()),
        };
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.nlink() != 1 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Git index must be a regular file with one link",
            ));
        }
        if metadata.len() > MAX_GIT_METADATA_BYTES {
            return Err(index_too_large());
        }
        let mut bytes = Vec::new();
        (&file)
            .take(MAX_GIT_METADATA_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_GIT_METADATA_BYTES {
            return Err(index_too_large());
        }
        let after = file.metadata()?;
        let opened = fstat(&file)?;
        let current = statat(directory, INDEX, AtFlags::SYMLINK_NOFOLLOW)?;
        if current.st_dev != opened.st_dev
            || current.st_ino != opened.st_ino
            || file_stamp(&after) != file_stamp(&metadata)
            || bytes.len() as u64 != metadata.len()
        {
            return Err(changed_index());
        }
        Ok(Some(Self { bytes, metadata }))
    }
}

fn file_stamp(metadata: &Metadata) -> (u64, u64, u64, i64, i64) {
    (
        metadata.dev(),
        metadata.ino(),
        metadata.len(),
        metadata.ctime(),
        metadata.ctime_nsec(),
    )
}

fn changed_index() -> io::Error {
    io::Error::new(io::ErrorKind::WouldBlock, "Git index changed")
}

fn index_too_large() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Git index is too large")
}

struct IndexLock<'a> {
    directory: &'a File,
    file: File,
    published: bool,
}

impl<'a> IndexLock<'a> {
    fn acquire(directory: &'a File) -> io::Result<Self> {
        let file = File::from(openat(
            directory,
            LOCK,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )?);
        Ok(Self {
            directory,
            file,
            published: false,
        })
    }

    fn verify(&self) -> io::Result<()> {
        let path = statat(self.directory, LOCK, AtFlags::SYMLINK_NOFOLLOW)?;
        let file = fstat(&self.file)?;
        if path.st_dev != file.st_dev || path.st_ino != file.st_ino || file.st_nlink != 1 {
            return Err(changed_index());
        }
        Ok(())
    }
}

impl Drop for IndexLock<'_> {
    fn drop(&mut self) {
        if !self.published && self.verify().is_ok() {
            let _ = unlinkat(self.directory, LOCK, AtFlags::empty());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;
    use std::{fs, os::unix::fs::symlink};

    fn pin(path: &Path) -> IndexDirectory {
        let metadata = fs::metadata(path).unwrap();
        IndexDirectory::open(path, (metadata.dev(), metadata.ino())).unwrap()
    }

    #[test]
    fn publish_compares_index_bytes_and_leaves_foreign_locks_untouched() {
        let fixture = TestRun::new().unwrap();
        let admin = fixture.root();
        let index = admin.join(INDEX);
        let lock = admin.join(LOCK);
        let directory = pin(admin);
        fs::write(&index, b"original").unwrap();
        fs::set_permissions(&index, Permissions::from_mode(0o640)).unwrap();
        fs::write(&lock, b"other Git writer").unwrap();

        assert_eq!(
            directory
                .publish(Some(b"original"), b"replacement", || Ok(()))
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(&lock).unwrap(), b"other Git writer");
        fs::remove_file(&lock).unwrap();
        assert_eq!(
            directory
                .publish(Some(b"stale"), b"replacement", || Ok(()))
                .unwrap_err()
                .kind(),
            io::ErrorKind::WouldBlock
        );
        assert_eq!(fs::read(&index).unwrap(), b"original");
        assert!(!lock.exists());

        directory
            .publish(Some(b"original"), b"replacement", || {
                assert_eq!(fs::read(&index)?, b"original");
                assert_eq!(fs::read(&lock)?, b"replacement");
                Ok(())
            })
            .unwrap();
        assert_eq!(
            directory.read().unwrap().as_deref(),
            Some(&b"replacement"[..])
        );
        assert_eq!(fs::metadata(&index).unwrap().mode() & 0o777, 0o640);
        assert!(!lock.exists());
    }

    #[test]
    fn missing_index_cannot_be_replaced_after_a_concurrent_install() {
        let fixture = TestRun::new().unwrap();
        let directory = pin(fixture.root());
        let index = fixture.root().join(INDEX);
        assert!(directory.read().unwrap().is_none());
        assert_eq!(
            directory
                .publish(None, b"replacement", || fs::write(&index, b"other"))
                .unwrap_err()
                .kind(),
            io::ErrorKind::WouldBlock
        );
        assert_eq!(fs::read(&index).unwrap(), b"other");
        assert!(!fixture.root().join(LOCK).exists());
        fs::remove_file(&index).unwrap();
        directory.publish(None, b"replacement", || Ok(())).unwrap();
        assert_eq!(fs::read(&index).unwrap(), b"replacement");
    }

    #[test]
    fn publication_rejects_replaced_admin_directories_and_locks() {
        let fixture = TestRun::new().unwrap();
        let admin = fixture.root().join("admin");
        let detached = fixture.root().join("detached");
        fs::create_dir(&admin).unwrap();
        fs::write(admin.join(INDEX), b"original").unwrap();
        let directory = pin(&admin);
        assert_eq!(
            directory
                .publish(Some(b"original"), b"replacement", || {
                    fs::rename(&admin, &detached)?;
                    fs::create_dir(&admin)?;
                    fs::write(admin.join(INDEX), b"original")
                })
                .unwrap_err()
                .kind(),
            io::ErrorKind::WouldBlock
        );
        assert_eq!(fs::read(detached.join(INDEX)).unwrap(), b"original");
        assert!(!detached.join(LOCK).exists());
        let directory = pin(&admin);
        assert!(
            directory
                .publish(Some(b"original"), b"replacement", || {
                    fs::rename(admin.join(LOCK), admin.join("detached-lock"))?;
                    fs::write(admin.join(LOCK), b"other lock")
                })
                .is_err()
        );
        assert_eq!(fs::read(admin.join(INDEX)).unwrap(), b"original");
        assert_eq!(fs::read(admin.join(LOCK)).unwrap(), b"other lock");
        fs::remove_file(admin.join(LOCK)).unwrap();
        assert!(
            directory
                .publish(Some(b"original"), b"replacement", || {
                    fs::write(admin.join(LOCK), b"clobbered")
                })
                .is_err()
        );
        assert_eq!(fs::read(admin.join(INDEX)).unwrap(), b"original");
    }

    #[test]
    fn index_and_lock_aliases_remain_untouched() {
        let fixture = TestRun::new().unwrap();
        let admin = fixture.root();
        let outside = admin.join("other-index");
        fs::write(&outside, b"other").unwrap();
        let index = admin.join(INDEX);
        symlink(&outside, &index).unwrap();
        let directory = pin(admin);
        assert!(directory.read().is_err());
        assert!(directory.publish(None, b"replacement", || Ok(())).is_err());
        assert_eq!(fs::read_link(&index).unwrap(), outside);
        fs::remove_file(&index).unwrap();
        let lock = admin.join(LOCK);
        symlink(&outside, &lock).unwrap();
        assert!(directory.publish(None, b"replacement", || Ok(())).is_err());
        assert_eq!(fs::read_link(&lock).unwrap(), outside);
        assert_eq!(fs::read(outside).unwrap(), b"other");
        assert!(!index.exists());
    }
}
