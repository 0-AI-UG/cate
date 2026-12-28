use crate::{FileLockMode, PrivateFileLock};
use std::{fs, io, os::unix::fs::MetadataExt, path::Path};

const LOCK: &str = ".cate-app-running.lock";
const STAGED_LOCK: &str = ".cate-app-staged-running.lock";

/// Running bundle guards held until the desktop has drained its worker.
pub struct ManagedAppLease {
    _installation: PrivateFileLock,
    _staged: Option<PrivateFileLock>,
}

/// Acquire a running lease for a managed bundle in an owner-private installation.
pub fn managed_app_launch(executable: &Path) -> io::Result<Option<ManagedAppLease>> {
    let executable = executable.canonicalize()?;
    let Some(bundle) = executable.ancestors().nth(3) else {
        return Ok(None);
    };
    if !matches!(
        bundle.file_name().and_then(|name| name.to_str()),
        Some(crate::APP_BUNDLE | crate::STAGED_APP_BUNDLE)
    ) || executable != bundle.join("Contents/MacOS/cate-desktop")
    {
        return Ok(None);
    }
    let Some(root) = bundle.parent() else {
        return Ok(None);
    };
    let metadata = fs::metadata(root)?;
    if metadata.uid() != rustix::process::geteuid().as_raw() || metadata.mode() & 0o7777 != 0o700 {
        return Ok(None);
    }
    let entry = fs::symlink_metadata(&executable)?;
    let installation = PrivateFileLock::try_acquire(&root.join(LOCK), FileLockMode::Shared)?;
    let staged = if bundle
        .file_name()
        .is_some_and(|name| name == crate::STAGED_APP_BUNDLE)
    {
        Some(PrivateFileLock::try_acquire(
            &root.join(STAGED_LOCK),
            FileLockMode::Shared,
        )?)
    } else {
        None
    };
    let current = fs::metadata(root)?;
    if (current.dev(), current.ino()) != (metadata.dev(), metadata.ino()) {
        return Err(io::Error::other(
            "managed app installation root moved during launch",
        ));
    }
    let current_entry = fs::symlink_metadata(executable)?;
    if !current_entry.is_file()
        || (current_entry.dev(), current_entry.ino()) != (entry.dev(), entry.ino())
    {
        return Err(io::Error::other(
            "managed app executable moved during launch",
        ));
    }
    Ok(Some(ManagedAppLease {
        _installation: installation,
        _staged: staged,
    }))
}

#[cfg(target_os = "macos")]
pub(crate) fn managed_staged_app_exchange(root: &Path) -> io::Result<PrivateFileLock> {
    PrivateFileLock::try_acquire(&root.join(STAGED_LOCK), FileLockMode::Exclusive).map_err(
        |error| {
            if error.kind() == io::ErrorKind::WouldBlock {
                io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "the staged Cate app is still running",
                )
            } else {
                error
            }
        },
    )
}

/// Exclude managed app launches during an atomic bundle exchange.
pub fn managed_app_exchange(root: &Path) -> io::Result<PrivateFileLock> {
    PrivateFileLock::try_acquire(&root.join(LOCK), FileLockMode::Exclusive).map_err(|error| {
        if error.kind() == io::ErrorKind::WouldBlock {
            io::Error::new(
                io::ErrorKind::WouldBlock,
                "a managed Cate app is still running",
            )
        } else {
            error
        }
    })
}
