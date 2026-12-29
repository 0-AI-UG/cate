use crate::{FileLockMode, PrivateFileLock, prepare_private_directory};
use std::{fs, io, os::unix::fs::MetadataExt, path::Path};

const LOCK: &str = "running.lock";

/// The running app's guard, held until the desktop has drained its worker.
pub struct ManagedAppLease {
    _running: PrivateFileLock,
}

/// Acquire a running lease for a bundled app in the updater's private
/// directory, which keeps the bundle from being exchanged under it.
pub fn managed_app_launch(executable: &Path, state: &Path) -> io::Result<Option<ManagedAppLease>> {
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
    let entry = fs::symlink_metadata(&executable)?;
    prepare_private_directory(state)?;
    let running = PrivateFileLock::try_acquire(&state.join(LOCK), FileLockMode::Shared)?;
    let current = fs::symlink_metadata(executable)?;
    if !current.is_file() || (current.dev(), current.ino()) != (entry.dev(), entry.ino()) {
        return Err(io::Error::other(
            "managed app executable moved during launch",
        ));
    }
    Ok(Some(ManagedAppLease { _running: running }))
}

/// Exclude app launches during an atomic bundle exchange.
pub fn managed_app_exchange(state: &Path) -> io::Result<PrivateFileLock> {
    PrivateFileLock::try_acquire(&state.join(LOCK), FileLockMode::Exclusive).map_err(|error| {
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
