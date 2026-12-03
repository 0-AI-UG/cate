use rustix::fs::{Mode, OFlags, open, openat, renameat};
use std::{fs::File, io, os::unix::fs::MetadataExt, path::Path};

const ACTIVE: &str = "runtime.log";
const PREVIOUS: &str = "runtime.log.previous";
const ROTATE_BYTES: u64 = 5 * 1024 * 1024;

/// The caller holds the runtime activity lease while opening the log.
pub(super) fn open_log(directory: &Path) -> io::Result<File> {
    let directory = File::from(open(
        directory,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    )?);
    let uid = rustix::process::geteuid().as_raw();
    let metadata = directory.metadata()?;
    if metadata.uid() != uid || metadata.mode() & 0o777 != 0o700 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "runtime log directory must be owner-private",
        ));
    }
    let flags = OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    if let Some(active) = existing(
        &directory,
        ACTIVE,
        flags | OFlags::WRONLY | OFlags::APPEND,
        uid,
    )? {
        if active.metadata()?.len() < ROTATE_BYTES {
            return Ok(active);
        }
        existing(&directory, PREVIOUS, flags | OFlags::RDONLY, uid)?;
        renameat(&directory, ACTIVE, &directory, PREVIOUS)?;
    }
    Ok(File::from(openat(
        &directory,
        ACTIVE,
        flags | OFlags::WRONLY | OFlags::APPEND | OFlags::CREATE | OFlags::EXCL,
        Mode::RUSR | Mode::WUSR,
    )?))
}

fn existing(directory: &File, name: &str, flags: OFlags, uid: u32) -> io::Result<Option<File>> {
    let file = match openat(directory, name, flags, Mode::empty()) {
        Ok(file) => File::from(file),
        Err(rustix::io::Errno::NOENT) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let metadata = file.metadata()?;
    if !metadata.is_file()
        || metadata.uid() != uid
        || metadata.mode() & 0o777 != 0o600
        || metadata.nlink() != 1
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "runtime log must be an owner-private regular file with one link",
        ));
    }
    Ok(Some(file))
}
