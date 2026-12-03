use crate::{Result, output};
use cate_foundation::{FileLockMode, PrivateFileLock, prepare_private_directory};
use std::{io, path::Path, process::Command};

/// Both native runners target the user's physical console. Use the system's
/// per-user temporary directory so separate checkouts and TMPDIR overrides
/// cannot create separate locks for the same console.
pub(crate) fn acquire() -> Result<PrivateFileLock> {
    let directory = output(Command::new("/usr/bin/getconf").arg("DARWIN_USER_TEMP_DIR"))?;
    let directory = Path::new(directory.trim_end_matches('\n'));
    if !directory.is_absolute() {
        return Err("macOS did not report an absolute user temporary directory".into());
    }
    acquire_in(&directory.canonicalize()?).map_err(Into::into)
}

fn acquire_in(directory: &Path) -> io::Result<PrivateFileLock> {
    let directory = directory.join("cate-native-tests");
    prepare_private_directory(&directory)?;
    PrivateFileLock::try_acquire(&directory.join("console.lock"), FileLockMode::Exclusive).map_err(
        |error| {
            if error.kind() == io::ErrorKind::WouldBlock {
                io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "another Cate native test owns the macOS console",
                )
            } else {
                error
            }
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_foundation::retry_file_lock;
    use cate_test_support::TestRun;
    use std::time::Duration;

    #[test]
    fn contenders_fail_until_the_console_owner_releases_its_lease() {
        let fixture = TestRun::new().unwrap();
        let first = acquire_in(fixture.root()).unwrap();
        let error = acquire_in(fixture.root())
            .err()
            .expect("console lock is held");
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        drop(first);
        // A concurrently spawned test child can retain the descriptor until
        // exec closes it. Still require a real reacquisition after release.
        retry_file_lock(Duration::from_millis(250), || acquire_in(fixture.root())).unwrap();
    }
}
