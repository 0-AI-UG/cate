#![cfg(unix)]
use cate_foundation::{FileLockMode, PrivateFileLock};
use cate_test_support::TestRun;
use std::{
    fs, io,
    os::unix::fs::{PermissionsExt, symlink},
};

#[test]
fn shared_leases_exclude_an_exclusive_probe_until_every_lease_is_dropped() {
    let fixture = TestRun::new().unwrap();
    let path = fixture.root().join("activity.lock");
    let first = PrivateFileLock::try_acquire(&path, FileLockMode::Shared).unwrap();
    let second = PrivateFileLock::try_existing(&path, FileLockMode::Shared).unwrap();
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(
        matches!(PrivateFileLock::try_existing(&path, FileLockMode::Exclusive), Err(error) if error.kind() == io::ErrorKind::WouldBlock)
    );
    drop(first);
    assert!(
        matches!(PrivateFileLock::try_existing(&path, FileLockMode::Exclusive), Err(error) if error.kind() == io::ErrorKind::WouldBlock)
    );
    drop(second);
    let exclusive = PrivateFileLock::try_existing(&path, FileLockMode::Exclusive).unwrap();
    assert!(
        matches!(PrivateFileLock::try_existing(&path, FileLockMode::Shared), Err(error) if error.kind() == io::ErrorKind::WouldBlock)
    );
    drop(exclusive);
    assert!(path.exists(), "lock inodes remain persistent across owners");
}

#[test]
fn probing_never_creates_missing_files_and_refuses_unsafe_lock_inodes() {
    let fixture = TestRun::new().unwrap();
    let path = fixture.root().join("activity.lock");
    assert!(
        matches!(PrivateFileLock::try_existing(&path, FileLockMode::Exclusive), Err(error) if error.kind() == io::ErrorKind::NotFound)
    );
    assert!(!path.exists());
    drop(PrivateFileLock::try_acquire(&path, FileLockMode::Exclusive).unwrap());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(
        matches!(PrivateFileLock::try_acquire(&path, FileLockMode::Exclusive), Err(error) if error.kind() == io::ErrorKind::PermissionDenied)
    );
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o644
    );
    let alias = fixture.root().join("alias.lock");
    symlink(&path, &alias).unwrap();
    assert!(PrivateFileLock::try_acquire(&alias, FileLockMode::Exclusive).is_err());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    fs::remove_file(&alias).unwrap();
    fs::hard_link(&path, &alias).unwrap();
    assert!(PrivateFileLock::try_acquire(&alias, FileLockMode::Exclusive).is_err());
}

#[test]
fn concurrent_first_creation_has_one_exclusive_owner_and_no_missing_file_errors() {
    use std::sync::{Arc, Barrier};
    let fixture = TestRun::new().unwrap();
    for iteration in 0..16 {
        let path = fixture.root().join(format!("registry-{iteration}.lock"));
        let barrier = Arc::new(Barrier::new(8));
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let path = path.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    let result = PrivateFileLock::try_acquire(&path, FileLockMode::Exclusive);
                    barrier.wait();
                    match result {
                        Ok(_lease) => true,
                        Err(error) => {
                            assert_eq!(error.kind(), io::ErrorKind::WouldBlock, "{error}");
                            false
                        }
                    }
                })
            })
            .collect();
        let owners = threads
            .into_iter()
            .map(|thread| thread.join().unwrap())
            .filter(|owned| *owned)
            .count();
        assert_eq!(owners, 1);
        assert!(path.exists());
    }
}
