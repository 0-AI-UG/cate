#![cfg(unix)]

use cate_engine::EngineConfig;
use cate_foundation::{
    FileLockMode, PrivateFileLock, WorkspaceStartupRegistry, inspect_workspace_overlap,
};
use cate_test_support::TestRun;
use std::{
    fs,
    os::unix::{
        fs::{MetadataExt, PermissionsExt, symlink},
        net::UnixListener,
    },
    path::Path,
    process::{Command, Output},
};

fn run<T>(test: impl FnOnce() -> T) -> T {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .build()
        .unwrap();
    let _entered = runtime.enter();
    test()
}

fn fixture() -> (TestRun, EngineConfig) {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root().join("project");
    fs::create_dir(&root).unwrap();
    let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
    (fixture, config)
}

// Retain the actual bound inode past listener drop to exercise stale recovery.
// The cross-process nesting test also exercises an actual killed runtime.
fn leave_stale_socket(config: &EngineConfig) {
    let endpoint = config.acquire_local_endpoint().unwrap();
    let retained = config.runtime.directory().join("retained.sock");
    fs::rename(config.runtime.socket(), &retained).unwrap();
    drop(endpoint);
    fs::rename(retained, config.runtime.socket()).unwrap();
    // Renaming can update ctime. Restore a consistent registration fixture;
    // the killed-process test verifies recovery without modifying the record.
    let record = config.runtime.directory().join("workspace-root.json");
    let mut value: serde_json::Value = serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
    let socket = fs::symlink_metadata(config.runtime.socket()).unwrap();
    value["socket"]["changed_seconds"] = socket.ctime().into();
    value["socket"]["changed_nanos"] = socket.ctime_nsec().into();
    fs::write(record, serde_json::to_vec(&value).unwrap()).unwrap();
}

fn prune(config: &EngineConfig) -> Output {
    Command::new(env!("CARGO_BIN_EXE_cate-engine"))
        .arg("prune-workspace-staging")
        .arg(config.runtime.workspace())
        .arg("--data-root")
        .arg(config.runtime.data_root())
        .output()
        .unwrap()
}

fn prune_empty_runtime(config: &EngineConfig) -> Output {
    Command::new(env!("CARGO_BIN_EXE_cate-engine"))
        .arg("prune-empty-workspace-runtime")
        .arg(config.runtime.workspace())
        .arg("--data-root")
        .arg(config.runtime.data_root())
        .output()
        .unwrap()
}

fn check_empty_prune(config: &EngineConfig, removed: bool) {
    let reply = prune_empty_runtime(config);
    assert!(
        reply.status.success(),
        "{}",
        String::from_utf8_lossy(&reply.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&reply.stdout).unwrap(),
        serde_json::json!({ "removed": removed })
    );
}

#[test]
fn explicitly_prune_only_an_empty_private_runtime_directory() {
    run(|| {
        let (_fixture, config) = fixture();
        let directory = config.runtime.directory();
        let registry = directory.parent().unwrap();

        check_empty_prune(&config, false);
        assert!(!config.runtime.data_root().exists());
        cate_foundation::prepare_private_directory(directory).unwrap();
        let guard = WorkspaceStartupRegistry::acquire(registry).unwrap();
        assert!(!prune_empty_runtime(&config).status.success());
        assert!(directory.is_dir());
        drop(guard);
        let registry_lock = registry.join("registry.lock");
        let registry_inode = fs::metadata(&registry_lock).unwrap().ino();

        let neighbor = registry.join("0123456789abcdef0123456789abcdef");
        cate_foundation::prepare_private_directory(&neighbor).unwrap();
        fs::remove_dir(directory).unwrap();
        symlink(&neighbor, directory).unwrap();
        assert!(!prune_empty_runtime(&config).status.success());
        assert_eq!(fs::read_link(directory).unwrap(), neighbor);
        fs::remove_file(directory).unwrap();

        fs::create_dir(directory).unwrap();
        fs::set_permissions(directory, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(!prune_empty_runtime(&config).status.success());
        assert!(directory.is_dir());
        fs::set_permissions(directory, fs::Permissions::from_mode(0o700)).unwrap();
        let retained = directory.join("unknown-evidence");
        fs::write(&retained, b"preserve").unwrap();
        check_empty_prune(&config, false);
        assert_eq!(fs::read(&retained).unwrap(), b"preserve");
        fs::remove_file(retained).unwrap();

        check_empty_prune(&config, true);
        assert!(!directory.exists());
        check_empty_prune(&config, false);
        assert!(neighbor.is_dir());
        assert_eq!(fs::metadata(registry_lock).unwrap().ino(), registry_inode);

        let active = config.acquire_local_endpoint().unwrap();
        let activity = directory.join("activity.lock");
        let inode = fs::metadata(&activity).unwrap().ino();
        check_empty_prune(&config, false);
        assert!(config.runtime.socket().exists());
        drop(active);
        check_empty_prune(&config, false);
        assert_eq!(fs::metadata(activity).unwrap().ino(), inode);
    });
}

#[test]
fn directories_left_before_activity_lock_creation_do_not_use_registration_slots() {
    run(|| {
        let (_fixture, config) = fixture();
        let registry = config.runtime.directory().parent().unwrap();
        cate_foundation::prepare_private_directory(registry).unwrap();
        for index in 0..4097 {
            cate_foundation::prepare_private_directory(&registry.join(format!("{index:032x}")))
                .unwrap();
        }

        let endpoint = config.acquire_local_endpoint().unwrap();
        let child = config.runtime.workspace().join("nested");
        fs::create_dir(&child).unwrap();
        let nested = EngineConfig::new(&child, config.runtime.data_root()).unwrap();
        let error = nested.acquire_local_endpoint().err().unwrap();
        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
        assert!(config.runtime.socket().exists());
        drop(endpoint);

        for index in 0..4095 {
            let directory = registry.join(format!("{index:032x}"));
            PrivateFileLock::try_acquire(&directory.join("activity.lock"), FileLockMode::Exclusive)
                .unwrap();
        }
        let activity = config.runtime.directory().join("activity.lock");
        let inode = fs::metadata(&activity).unwrap().ino();
        cate_foundation::prepare_private_directory(nested.runtime.directory()).unwrap();
        assert!(
            inspect_workspace_overlap(&nested.runtime)
                .unwrap()
                .is_none()
        );
        let error = nested.acquire_local_endpoint().err().unwrap();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(
            error.to_string(),
            "runtime registration limit reached; registry cleanup is required"
        );
        assert!(!nested.runtime.socket().exists());
        assert!(!nested.runtime.directory().join("activity.lock").exists());
        let reopened = config.acquire_local_endpoint().unwrap();
        assert_eq!(fs::metadata(&activity).unwrap().ino(), inode);
        drop(reopened);
    });
}

#[test]
fn unrelated_registry_entries_also_count_toward_the_scan_budget() {
    run(|| {
        let (fixture, config) = fixture();
        let registry = config.runtime.directory().parent().unwrap();
        cate_foundation::prepare_private_directory(registry).unwrap();
        for index in 0..8190 {
            fs::File::create(registry.join(format!("unrelated-{index}"))).unwrap();
        }
        drop(config.acquire_local_endpoint().unwrap());
        let other = fixture.root().join("other");
        fs::create_dir(&other).unwrap();
        let other = EngineConfig::new(&other, config.runtime.data_root()).unwrap();
        assert!(inspect_workspace_overlap(&other.runtime).unwrap().is_none());
        let error = other.acquire_local_endpoint().err().unwrap();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(
            error.to_string(),
            "runtime registry scan entry limit reached"
        );
        assert!(!other.runtime.directory().exists());
        drop(config.acquire_local_endpoint().unwrap());

        let extra = registry.join("one-more-unrelated-entry");
        fs::File::create(&extra).unwrap();
        let error = inspect_workspace_overlap(&config.runtime).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(
            error.to_string(),
            "runtime registry scan entry limit reached"
        );
        assert!(extra.is_file());
    });
}

fn abandoned_stage(config: &EngineConfig) -> std::path::PathBuf {
    let path = config.runtime.directory().join(".cate-state.tmp-abc-0");
    fs::write(&path, b"unpublished state").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    path
}

#[test]
fn offline_staging_prune_keeps_registration_and_workspace_writer_locks() {
    run(|| {
        let (_fixture, config) = fixture();
        let active = config.acquire_local_endpoint().unwrap();
        let stage = abandoned_stage(&config);
        let directory = config.runtime.directory();
        let record = directory.join("workspace-root.json");
        let record_bytes = fs::read(&record).unwrap();
        let registry = config.runtime.data_root().join("workspaces/registry.lock");
        let activity = directory.join("activity.lock");
        let registry_inode = fs::metadata(&registry).unwrap().ino();
        let activity_inode = fs::metadata(&activity).unwrap().ino();
        let document = directory.join("document.json");
        fs::write(&document, b"committed state").unwrap();
        let retained = directory.join("document.json.corrupt-abc-1");
        fs::write(&retained, b"quarantined evidence").unwrap();
        let other_stage = directory.join(".other-state.tmp-abc-0");
        fs::write(&other_stage, b"other store stage").unwrap();
        let work_file = config.runtime.workspace().join(".cate-state.tmp-abc-0");
        fs::write(&work_file, b"workspace content").unwrap();
        let aliased_stage = directory.join(".cate-state.tmp-abc-1");
        symlink(&work_file, &aliased_stage).unwrap();

        let denied = prune(&config);
        assert!(!denied.status.success());
        assert!(denied.stdout.is_empty());
        assert!(config.runtime.socket().exists());
        assert!(stage.exists());
        drop(active);
        assert!(!config.runtime.socket().exists());

        for count in [1, 0] {
            let pruned = prune(&config);
            assert!(
                pruned.status.success(),
                "{}",
                String::from_utf8_lossy(&pruned.stderr)
            );
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&pruned.stdout).unwrap(),
                serde_json::json!({ "removed": count })
            );
        }
        assert!(!stage.exists());
        assert!(!config.runtime.socket().exists());
        assert_eq!(fs::metadata(registry).unwrap().ino(), registry_inode);
        assert_eq!(fs::metadata(activity).unwrap().ino(), activity_inode);
        assert_eq!(fs::read(record).unwrap(), record_bytes);
        assert_eq!(fs::read(document).unwrap(), b"committed state");
        assert_eq!(fs::read(retained).unwrap(), b"quarantined evidence");
        assert_eq!(fs::read(other_stage).unwrap(), b"other store stage");
        assert_eq!(fs::read(&work_file).unwrap(), b"workspace content");
        assert_eq!(fs::read_link(aliased_stage).unwrap(), work_file);
        let _next = config.acquire_local_endpoint().unwrap();
    });
}

#[test]
fn offline_staging_prune_leaves_a_proven_stale_endpoint_and_rejects_a_replacement() {
    run(|| {
        let (_fixture, config) = fixture();
        leave_stale_socket(&config);
        let stage = abandoned_stage(&config);
        let socket = config.runtime.socket();
        let stale_inode = fs::symlink_metadata(&socket).unwrap().ino();
        assert_eq!(
            WorkspaceStartupRegistry::prune_inactive_state(&config.runtime).unwrap(),
            1
        );
        assert!(!stage.exists());
        assert_eq!(fs::symlink_metadata(&socket).unwrap().ino(), stale_inode);
        let recovered = config.acquire_local_endpoint().unwrap();
        let original = config.runtime.directory().join("original.sock");
        fs::rename(&socket, original).unwrap();
        let replacement = UnixListener::bind(&socket).unwrap();
        fs::set_permissions(&socket, fs::Permissions::from_mode(0o600)).unwrap();
        drop(recovered);

        let stage = abandoned_stage(&config);
        let replacement_inode = fs::symlink_metadata(&socket).unwrap().ino();
        assert!(WorkspaceStartupRegistry::prune_inactive_state(&config.runtime).is_err());
        assert!(stage.exists());
        assert_eq!(
            fs::symlink_metadata(&socket).unwrap().ino(),
            replacement_inode
        );
        drop(replacement);
    });
}

#[test]
fn startup_registry_guard_rejects_paths_from_a_different_namespace() {
    run(|| {
        let (_fixture, config) = fixture();
        let (_other_fixture, other) = fixture();
        let _other_endpoint = other.acquire_local_endpoint().unwrap();
        let other_registry = other.runtime.data_root().join("workspaces");
        leave_stale_socket(&config);
        let socket = config.runtime.socket();
        let inode = fs::symlink_metadata(&socket).unwrap().ino();
        let guard = WorkspaceStartupRegistry::acquire(&other_registry).unwrap();
        assert!(matches!(
            guard.check(&config.runtime),
            Err(error) if error.kind() == std::io::ErrorKind::InvalidInput
        ));
        assert!(matches!(
            guard.register(&config.runtime),
            Err(error) if error.kind() == std::io::ErrorKind::InvalidInput
        ));
        assert!(matches!(
            guard.recover_stale_endpoint(&config.runtime),
            Err(error) if error.kind() == std::io::ErrorKind::InvalidInput
        ));
        drop(guard);

        let stage = abandoned_stage(&config);
        let alias = other_registry.join(config.runtime.runtime_id());
        symlink(config.runtime.directory(), &alias).unwrap();
        let aliased =
            EngineConfig::new(config.runtime.workspace(), other.runtime.data_root()).unwrap();
        assert!(matches!(
            WorkspaceStartupRegistry::while_inactive::<()>(&aliased.runtime, || {
                panic!("a foreign runtime directory must not receive a maintenance grant")
            }),
            Err(error) if error.kind() == std::io::ErrorKind::InvalidInput
        ));
        assert!(!prune(&aliased).status.success());
        assert_eq!(fs::symlink_metadata(socket).unwrap().ino(), inode);
        assert_eq!(fs::read_link(alias).unwrap(), config.runtime.directory());
        assert!(stage.exists());
    });
}

#[test]
fn stale_startup_guard_refuses_a_replaced_registry() {
    run(|| {
        let (_fixture, config) = fixture();
        let directory = config.runtime.directory();
        let registry = directory.parent().unwrap();
        cate_foundation::prepare_private_directory(registry).unwrap();
        let stale = WorkspaceStartupRegistry::acquire(registry).unwrap();
        let retired = registry.with_file_name("retired-workspaces");
        fs::rename(registry, &retired).unwrap();

        leave_stale_socket(&config);
        let current = WorkspaceStartupRegistry::acquire(registry).unwrap();
        let lock = "registry.lock";
        assert_ne!(
            fs::metadata(retired.join(lock)).unwrap().ino(),
            fs::metadata(registry.join(lock)).unwrap().ino()
        );
        let activity = directory.join("activity.lock");
        let activity_inode = fs::metadata(&activity).unwrap().ino();
        let record = directory.join("workspace-root.json");
        let registration = fs::read(&record).unwrap();
        let socket_inode = fs::symlink_metadata(config.runtime.socket()).unwrap().ino();

        for error in [
            stale.check(&config.runtime).unwrap_err(),
            stale.register(&config.runtime).err().unwrap(),
            stale.recover_stale_endpoint(&config.runtime).unwrap_err(),
        ] {
            assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        }
        assert_eq!(fs::metadata(&activity).unwrap().ino(), activity_inode);
        assert_eq!(fs::read(&record).unwrap(), registration);
        assert_eq!(
            fs::symlink_metadata(config.runtime.socket()).unwrap().ino(),
            socket_inode
        );
        current.check(&config.runtime).unwrap();
        current.recover_stale_endpoint(&config.runtime).unwrap();
        assert!(!config.runtime.socket().exists());
    });
}

#[test]
fn recovery_publishes_the_new_socket_identity_and_a_fresh_epoch() {
    run(|| {
        let (_fixture, config) = fixture();
        leave_stale_socket(&config);
        let record = config.runtime.directory().join("workspace-root.json");
        let endpoint = config.acquire_local_endpoint().unwrap();
        let current = fs::read(&record).unwrap();
        let identity: serde_json::Value = serde_json::from_slice(&current).unwrap();
        let metadata = fs::symlink_metadata(config.runtime.socket()).unwrap();
        assert_eq!(identity["format"], 2);
        assert_eq!(identity["socket"]["device"], metadata.dev());
        assert_eq!(identity["socket"]["inode"], metadata.ino());
        let epoch = endpoint.epoch().clone();
        drop(endpoint);
        assert_ne!(config.acquire_local_endpoint().unwrap().epoch(), &epoch);
    });
}

#[test]
fn missing_or_invalid_proof_keeps_the_socket_and_registration_evidence() {
    run(|| {
        for corruption in ["record", "missing-record", "activity", "legacy", "root"] {
            let (_fixture, config) = fixture();
            leave_stale_socket(&config);
            let record = config.runtime.directory().join("workspace-root.json");
            let mut value: serde_json::Value =
                serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
            match corruption {
                "record" => fs::write(&record, b"{broken").unwrap(),
                "missing-record" => fs::remove_file(&record).unwrap(),
                "activity" => {
                    fs::remove_file(config.runtime.directory().join("activity.lock")).unwrap();
                }
                "legacy" => {
                    value["format"] = 1.into();
                    value.as_object_mut().unwrap().remove("socket");
                    fs::write(&record, serde_json::to_vec(&value).unwrap()).unwrap();
                }
                "root" => {
                    value["root"] = serde_json::json!([47]);
                    fs::write(&record, serde_json::to_vec(&value).unwrap()).unwrap();
                }
                _ => unreachable!(),
            }
            let evidence = fs::read(&record).ok();
            let inode = fs::symlink_metadata(config.runtime.socket()).unwrap().ino();
            assert!(config.acquire_local_endpoint().is_err(), "{corruption}");
            assert_eq!(fs::read(&record).ok(), evidence);
            assert_eq!(
                fs::symlink_metadata(config.runtime.socket()).unwrap().ino(),
                inode
            );
        }
    });
}

#[test]
fn replacement_files_symlinks_and_sockets_are_never_removed() {
    run(|| {
        for replacement in ["file", "symlink", "socket", "public-socket"] {
            let (_fixture, config) = fixture();
            let endpoint = config.acquire_local_endpoint().unwrap();
            let original = config.runtime.directory().join("original.sock");
            fs::rename(config.runtime.socket(), &original).unwrap();
            let socket = config.runtime.socket();
            let listener = match replacement {
                "file" => {
                    fs::write(&socket, b"retained file").unwrap();
                    None
                }
                "symlink" => {
                    symlink(&original, &socket).unwrap();
                    None
                }
                "socket" | "public-socket" => {
                    let listener = UnixListener::bind(&socket).unwrap();
                    let mode = if replacement == "socket" {
                        0o600
                    } else {
                        0o666
                    };
                    fs::set_permissions(&socket, fs::Permissions::from_mode(mode)).unwrap();
                    Some(listener)
                }
                _ => unreachable!(),
            };
            drop(endpoint);
            let inode = fs::symlink_metadata(&socket).unwrap().ino();
            assert!(config.acquire_local_endpoint().is_err(), "{replacement}");
            assert_eq!(fs::symlink_metadata(&socket).unwrap().ino(), inode);
            drop(listener);
        }
    });
}

#[test]
fn competing_recoveries_have_one_winner_and_keep_the_winners_socket() {
    use std::sync::{Arc, Barrier};
    run(|| {
        let (_fixture, config) = fixture();
        leave_stale_socket(&config);
        let config = Arc::new(config);
        let barrier = Arc::new(Barrier::new(2));
        let threads: Vec<_> = (0..2)
            .map(|_| {
                let config = config.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    run(|| {
                        barrier.wait();
                        let result = config.acquire_local_endpoint();
                        barrier.wait();
                        if let Ok(endpoint) = result {
                            assert!(endpoint.paths().socket().exists());
                            true
                        } else {
                            false
                        }
                    })
                })
            })
            .collect();
        let winners = threads
            .into_iter()
            .map(|thread| thread.join().unwrap())
            .filter(|won| *won)
            .count();
        assert_eq!(winners, 1);
    });
}

#[test]
fn racing_recovery_keeps_an_unrelated_pid_from_old_status_alive() {
    use cate_test_support::FixtureProcess;
    use std::{sync::Barrier, time::Duration};
    use tokio::{net::UnixStream, time::timeout};

    let (_fixture, config) = fixture();
    run(|| leave_stale_socket(&config));
    let mut unrelated = FixtureProcess::spawn(Command::new("/bin/sleep").arg("30")).unwrap();
    fs::write(
        config.runtime.status_file(),
        serde_json::to_vec(&serde_json::json!({ "pid": unrelated.id() })).unwrap(),
    )
    .unwrap();
    let barrier = Barrier::new(2);
    let count = std::thread::scope(|scope| {
        let race = || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async {
                barrier.wait();
                let result = config.acquire_local_endpoint();
                barrier.wait();
                match result {
                    Ok(endpoint) => {
                        let (peer, accepted) = timeout(Duration::from_secs(2), async {
                            tokio::join!(
                                UnixStream::connect(config.runtime.socket()),
                                endpoint.accept()
                            )
                        })
                        .await
                        .unwrap();
                        assert!(peer.is_ok() && accepted.is_ok());
                        true
                    }
                    Err(error) => {
                        assert!(matches!(
                            error.kind(),
                            std::io::ErrorKind::WouldBlock
                                | std::io::ErrorKind::AddrInUse
                                | std::io::ErrorKind::AlreadyExists
                        ));
                        false
                    }
                }
            })
        };
        let first = scope.spawn(race);
        usize::from(race()) + usize::from(first.join().unwrap())
    });
    assert_eq!(count, 1);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    runtime.block_on(async {
        assert!(
            timeout(Duration::from_millis(100), unrelated.wait())
                .await
                .is_err()
        );
    });
}
