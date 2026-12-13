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

/// A process that starts on another thread holds copies of every descriptor
/// until it runs its program. A released lock must not wait for that.
#[test]
fn a_released_lock_is_free_while_other_threads_start_processes() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let fixture = TestRun::new().unwrap();
    let path = fixture.root().join("installation.lock");
    let done = AtomicBool::new(false);
    let held = std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                while !done.load(Ordering::Relaxed) {
                    let status = std::process::Command::new("/usr/bin/true").status();
                    assert!(status.unwrap().success());
                }
            });
        }
        let held = (0..20_000)
            .filter(
                |_| match PrivateFileLock::try_acquire(&path, FileLockMode::Exclusive) {
                    Ok(lock) => {
                        drop(lock);
                        false
                    }
                    Err(error) => {
                        assert_eq!(error.kind(), io::ErrorKind::WouldBlock, "{error}");
                        true
                    }
                },
            )
            .count();
        done.store(true, Ordering::Relaxed);
        held
    });
    assert_eq!(held, 0, "attempts refused although nobody held the lock");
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

/// Ends as a killed owner does between taking its new lock and storing state.
#[test]
#[ignore = "owned process fixture; invoked only by the interrupted setup test"]
fn setup_owner_fixture() {
    let path = std::env::var_os("CATE_TEST_SETUP_LOCK").expect("explicit lock path");
    let lease = PrivateFileLock::try_acquire_for_setup(path.as_ref()).unwrap();
    assert!(lease.in_setup());
    let _ = rustix::process::kill_process(rustix::process::getpid(), rustix::process::Signal::KILL);
    loop {
        std::thread::park();
    }
}

#[test]
fn a_killed_first_setup_is_resumed_until_it_was_finished_once() {
    use std::os::unix::process::ExitStatusExt;
    let fixture = TestRun::new().unwrap();
    let path = fixture.root().join("identity.lock");
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "setup_owner_fixture"])
        .env("CATE_TEST_SETUP_LOCK", &path)
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap();
    assert_eq!(
        status.signal(),
        Some(rustix::process::Signal::KILL.as_raw())
    );

    let mut lease = PrivateFileLock::try_acquire_for_setup(&path).unwrap();
    assert!(lease.in_setup());
    lease.finish_setup().unwrap();
    assert!(!lease.in_setup());
    drop(lease);
    assert!(
        !PrivateFileLock::try_acquire_for_setup(&path)
            .unwrap()
            .in_setup()
    );
    assert_eq!(fs::read_dir(fixture.root()).unwrap().count(), 1);

    // A lock from before the mark existed stands for established state.
    let old = fixture.root().join("old.lock");
    drop(PrivateFileLock::try_acquire(&old, FileLockMode::Exclusive).unwrap());
    assert!(
        !PrivateFileLock::try_acquire_for_setup(&old)
            .unwrap()
            .in_setup()
    );
}

#[test]
fn concurrent_first_setup_has_one_owner() {
    use std::sync::{Arc, Barrier};
    let fixture = TestRun::new().unwrap();
    for iteration in 0..16 {
        let path = fixture.root().join(format!("identity-{iteration}.lock"));
        let barrier = Arc::new(Barrier::new(8));
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let (path, barrier) = (path.clone(), barrier.clone());
                std::thread::spawn(move || {
                    barrier.wait();
                    let result = PrivateFileLock::try_acquire_for_setup(&path);
                    barrier.wait();
                    match result {
                        Ok(lease) => {
                            assert!(lease.in_setup());
                            true
                        }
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
    }
    assert_eq!(fs::read_dir(fixture.root()).unwrap().count(), 16);
}
