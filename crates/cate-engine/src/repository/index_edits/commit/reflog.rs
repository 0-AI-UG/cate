//! The symbolic HEAD log is local to the selected checkout, including a worktree.

use super::{RepositoryRead, index::verified_directory};
use gix::{ObjectId, actor::SignatureRef, refs::store::WriteReflog};
use rustix::fs::{AtFlags, Mode, OFlags, fstat, mkdirat, openat, statat};
use std::{
    fs::File,
    io::{self, Write},
};

const LOGS: &str = "logs";
const HEAD: &str = "HEAD";
const DIRECTORY_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);
const APPEND_FLAGS: OFlags = OFlags::WRONLY
    .union(OFlags::APPEND)
    .union(OFlags::NONBLOCK)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

pub(super) struct HeadReflog {
    admin: File,
    logs: File,
    existing: Option<File>,
}

impl HeadReflog {
    pub(super) fn prepare(read: &RepositoryRead<'_>) -> io::Result<Option<Self>> {
        let create = read.repo.refs.write_reflog != WriteReflog::Disable;
        let admin = verified_directory(&read.layout.admin, read.layout.admin_identity)?;
        let logs = match openat(&admin, LOGS, DIRECTORY_FLAGS, Mode::empty()) {
            Ok(logs) => logs,
            Err(rustix::io::Errno::NOENT) if !create => return Ok(None),
            Err(rustix::io::Errno::NOENT) => {
                match mkdirat(&admin, LOGS, Mode::from_raw_mode(0o777)) {
                    Ok(()) | Err(rustix::io::Errno::EXIST) => {}
                    Err(cause) => return Err(cause.into()),
                }
                openat(&admin, LOGS, DIRECTORY_FLAGS, Mode::empty())?
            }
            Err(cause) => return Err(cause.into()),
        };
        let logs = File::from(logs);
        let existing = match openat(&logs, HEAD, APPEND_FLAGS, Mode::empty()) {
            Ok(log) => Some(File::from(log)),
            Err(rustix::io::Errno::NOENT) if !create => return Ok(None),
            Err(rustix::io::Errno::NOENT) => None,
            Err(cause) => return Err(cause.into()),
        };
        let log = Self {
            admin,
            logs,
            existing,
        };
        log.verify(read)?;
        Ok(Some(log))
    }

    pub(super) fn verify(&self, read: &RepositoryRead<'_>) -> io::Result<()> {
        verified_directory(&read.layout.admin, read.layout.admin_identity)?;
        let opened = fstat(&self.logs)?;
        let live = statat(&self.admin, LOGS, AtFlags::SYMLINK_NOFOLLOW)?;
        if (opened.st_dev, opened.st_ino) != (live.st_dev, live.st_ino) {
            return Err(changed());
        }
        match (
            &self.existing,
            statat(&self.logs, HEAD, AtFlags::SYMLINK_NOFOLLOW),
        ) {
            (None, Err(rustix::io::Errno::NOENT)) => Ok(()),
            (Some(log), Ok(live)) => {
                let opened = fstat(log)?;
                if log.metadata()?.is_file()
                    && opened.st_nlink == 1
                    && live.st_nlink == 1
                    && (opened.st_dev, opened.st_ino) == (live.st_dev, live.st_ino)
                {
                    Ok(())
                } else {
                    Err(changed())
                }
            }
            _ => Err(changed()),
        }
    }

    pub(super) fn append(self, read: &RepositoryRead<'_>, line: &[u8]) -> io::Result<()> {
        self.verify(read)?;
        let mut log = match self.existing {
            Some(log) => log,
            None => File::from(openat(
                &self.logs,
                HEAD,
                APPEND_FLAGS | OFlags::CREATE | OFlags::EXCL,
                Mode::from_raw_mode(0o666),
            )?),
        };
        log.write_all(line)?;
        log.sync_data()
    }
}

pub(super) fn line(
    previous: Option<ObjectId>,
    current: ObjectId,
    committer: SignatureRef<'_>,
    subject: &str,
) -> io::Result<Vec<u8>> {
    let previous = previous.unwrap_or_else(|| current.kind().null());
    let mut line = Vec::new();
    write!(line, "{previous} {current} ")?;
    committer.trim().write_to(&mut line)?;
    writeln!(line, "\t{subject}")?;
    Ok(line)
}

fn changed() -> io::Error {
    io::Error::new(io::ErrorKind::WouldBlock, "Git HEAD reflog changed")
}
