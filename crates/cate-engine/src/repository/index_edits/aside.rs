//! Take one working file out of the checkout by renames that never overwrite,
//! so that a file changed at the last moment is put back, not lost.

use super::shadow::storage_error;
use crate::repository::RepositoryRead;
use cate_foundation::fill_random;
use cate_protocol::RpcError;
use rustix::{
    fs::{
        AtFlags, FileType, Mode, OFlags, RenameFlags, Stat, fstat, mkdirat, open, openat,
        readlinkat, renameat_with, statat,
    },
    io::Errno,
};
use sha2::{Digest, Sha256};
use std::{
    ffi::{OsStr, OsString},
    fs::{self, File},
    io::{self, Read},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

const TAKEN: &str = "taken";

/// A regular file or symlink as Discard confirms it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct WorkingEntry {
    pub(super) identity: (u64, u64),
    pub(super) mode: u32,
    content: [u8; 32],
    changed: (i64, i64),
}

impl WorkingEntry {
    /// None when the file or a folder on its way is missing.
    pub(super) fn read(
        checkout: &Path,
        path: &Path,
        cancelled: &AtomicBool,
    ) -> io::Result<Option<Self>> {
        let parent = match open_parent(checkout, path, false) {
            Ok(parent) => parent,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        Self::at(&parent, file_name(path)?, cancelled)
    }

    fn at(parent: &File, name: &OsStr, cancelled: &AtomicBool) -> io::Result<Option<Self>> {
        let before = match statat(parent, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => stat,
            Err(Errno::NOENT) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let mut digest = Sha256::new();
        match FileType::from_raw_mode(before.st_mode) {
            FileType::RegularFile => {
                let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
                let mut file = File::from(openat(parent, name, flags, Mode::empty())?);
                if entry_stamp(&fstat(&file)?) != entry_stamp(&before) {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                let mut part = vec![0; 256 * 1024];
                loop {
                    if cancelled.load(Ordering::Relaxed) {
                        return Err(io::ErrorKind::Interrupted.into());
                    }
                    match file.read(&mut part)? {
                        0 => break,
                        read => digest.update(&part[..read]),
                    }
                }
            }
            FileType::Symlink => digest.update(readlinkat(parent, name, Vec::new())?.as_bytes()),
            _ => return Err(io::ErrorKind::InvalidInput.into()),
        }
        let after = statat(parent, name, AtFlags::SYMLINK_NOFOLLOW)?;
        if entry_stamp(&after) != entry_stamp(&before) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        Ok(Some(Self {
            identity: (after.st_dev as u64, after.st_ino as u64),
            mode: after.st_mode as u32,
            content: digest.finalize().into(),
            changed: (after.st_ctime as i64, after.st_ctime_nsec as i64),
        }))
    }

    pub(super) fn is_symlink(&self) -> bool {
        FileType::from_raw_mode(self.mode as _) == FileType::Symlink
    }

    pub(super) fn observe(&self, digest: &mut Sha256) {
        digest.update(self.identity.0.to_le_bytes());
        digest.update(self.identity.1.to_le_bytes());
        digest.update(self.mode.to_le_bytes());
        digest.update(self.content);
        digest.update(self.changed.0.to_le_bytes());
        digest.update(self.changed.1.to_le_bytes());
    }

    /// A rename changes the change time alone.
    fn same_file(&self, other: &Self) -> bool {
        (self.identity, self.mode, self.content) == (other.identity, other.mode, other.content)
    }
}

/// The field types differ between macOS and Linux.
#[allow(clippy::unnecessary_cast)]
fn entry_stamp(stat: &Stat) -> (u64, u64, u32, i64, i64, i64) {
    (
        stat.st_dev as u64,
        stat.st_ino as u64,
        stat.st_mode as u32,
        stat.st_size as i64,
        stat.st_ctime as i64,
        stat.st_ctime_nsec as i64,
    )
}

/// A private folder in Git's administration folder, on the checkout's disk.
pub(super) struct Aside {
    path: PathBuf,
    directory: File,
    /// The user's file is still in it.
    holds_file: bool,
}

pub(super) enum NotTaken {
    /// The checkout has another file. It is where it was.
    Changed,
    Failed,
}

impl Aside {
    pub(super) fn new(read: &RepositoryRead<'_>) -> Result<Self, RpcError> {
        let mut random = [0; 16];
        fill_random(&mut random).map_err(|_| storage_error())?;
        let name = format!("cate-discard-{:032x}", u128::from_be_bytes(random));
        let path = read.layout.admin.join(&name);
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .map_err(|_| storage_error())?;
        let directory = open_parent(&read.layout.admin, &Path::new(&name).join(TAKEN), false)
            .map_err(|_| storage_error())?;
        Ok(Self {
            path,
            directory,
            holds_file: false,
        })
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn holds_file(&self) -> bool {
        self.holds_file
    }

    /// Move the confirmed file here. Any other file goes back.
    pub(super) fn take(
        &mut self,
        checkout: &Path,
        path: &Path,
        confirmed: &WorkingEntry,
        cancelled: &AtomicBool,
    ) -> Result<(), NotTaken> {
        let parent = open_parent(checkout, path, false).map_err(|_| NotTaken::Changed)?;
        let name = file_name(path).map_err(|_| NotTaken::Failed)?;
        rename(&parent, name, &self.directory, OsStr::new(TAKEN)).map_err(|error| {
            match error.kind() {
                io::ErrorKind::NotFound => NotTaken::Changed,
                _ => NotTaken::Failed,
            }
        })?;
        self.holds_file = true;
        let taken = WorkingEntry::at(&self.directory, OsStr::new(TAKEN), cancelled);
        if taken.is_ok_and(|taken| taken.is_some_and(|taken| taken.same_file(confirmed))) {
            return Ok(());
        }
        self.put_back(checkout, path)
            .map_err(|_| NotTaken::Failed)?;
        Err(NotTaken::Changed)
    }

    /// On failure the file stays in this folder, which is then kept.
    pub(super) fn put_back(&mut self, checkout: &Path, path: &Path) -> io::Result<()> {
        if !self.holds_file {
            return Ok(());
        }
        let parent = open_parent(checkout, path, true)?;
        rename(
            &self.directory,
            OsStr::new(TAKEN),
            &parent,
            file_name(path)?,
        )?;
        self.holds_file = false;
        Ok(())
    }

    /// Move the taken file to the trash of `home`, or delete it where the
    /// trash is on another disk.
    pub(super) fn trash(&mut self, original: &Path, trash: &super::trash::Trash) -> io::Result<()> {
        trash.receive(&self.directory, OsStr::new(TAKEN), original)?;
        self.holds_file = false;
        Ok(())
    }

    /// The replacement is in place, so the taken file can go.
    pub(super) fn release(&mut self) {
        self.holds_file = false;
    }
}

impl Drop for Aside {
    fn drop(&mut self) {
        if !self.holds_file {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

/// Move `source` beneath `from` to the vacant `path` of the checkout.
pub(super) fn place(from: &Path, checkout: &Path, path: &Path) -> io::Result<()> {
    let source = open_parent(from, path, false)?;
    let parent = open_parent(checkout, path, true)?;
    let name = file_name(path)?;
    rename(&source, name, &parent, name)
}

fn rename(from: &File, name: &OsStr, to: &File, new: &OsStr) -> io::Result<()> {
    renameat_with(from, name, to, new, RenameFlags::NOREPLACE).map_err(Into::into)
}

fn file_name(path: &Path) -> io::Result<&OsStr> {
    path.file_name()
        .ok_or_else(|| io::ErrorKind::InvalidInput.into())
}

/// The folder of `path` beneath `root`, through real folders only.
fn open_parent(root: &Path, path: &Path, create: bool) -> io::Result<File> {
    let names: Vec<OsString> = path
        .parent()
        .into_iter()
        .flat_map(|parent| parent.iter().map(OsStr::to_owned))
        .collect();
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut directory = File::from(open(root, flags, Mode::empty())?);
    for name in names {
        if create {
            match mkdirat(&directory, &name, Mode::from_raw_mode(0o777)) {
                Ok(()) | Err(Errno::EXIST) => {}
                Err(error) => return Err(error.into()),
            }
        }
        directory = File::from(openat(&directory, &name, flags, Mode::empty())?);
    }
    Ok(directory)
}
