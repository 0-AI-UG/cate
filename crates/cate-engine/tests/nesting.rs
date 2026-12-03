#![cfg(unix)]
use cate_engine::{EngineConfig, WorkspaceOverlap};
use cate_test_support::TestRun;
use std::{
    fs,
    future::Future,
    io,
    path::{Path, PathBuf},
    time::Duration,
};

fn run<T>(test: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .unwrap()
        .block_on(test)
}
fn fixture() -> (TestRun, PathBuf, PathBuf, PathBuf) {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let parent = fixture.root().join("project");
    let child = parent.join("nested");
    fs::create_dir_all(&child).unwrap();
    let data = fixture.root().join("d");
    (fixture, parent, child, data)
}
fn overlap(result: io::Result<cate_engine::RuntimeEndpoint>, active: &Path) {
    let error = match result {
        Ok(_) => panic!("nested root was admitted"),
        Err(error) => error,
    };
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    let conflict = error
        .get_ref()
        .unwrap()
        .downcast_ref::<WorkspaceOverlap>()
        .unwrap();
    assert_eq!(conflict.active, active.canonicalize().unwrap());
}

#[test]
fn active_parent_blocks_children_but_not_similarly_named_siblings() {
    run(async {
        let (fixture, parent, child, data) = fixture();
        let active = EngineConfig::new(&parent, &data)
            .unwrap()
            .acquire_local_endpoint()
            .unwrap();
        let child_config = EngineConfig::new(&child, &data).unwrap();
        overlap(child_config.acquire_local_endpoint(), &parent);
        assert!(!child_config.runtime.directory().exists());
        let sibling = fixture.root().join("project-other");
        fs::create_dir(&sibling).unwrap();
        let _sibling = EngineConfig::new(&sibling, &data)
            .unwrap()
            .acquire_local_endpoint()
            .unwrap();
        drop(active);
        let _child = child_config.acquire_local_endpoint().unwrap();
    });
}

#[test]
fn active_child_blocks_a_parent_and_drop_releases_nesting_exclusion() {
    run(async {
        let (_fixture, parent, child, data) = fixture();
        let active = EngineConfig::new(&child, &data)
            .unwrap()
            .acquire_local_endpoint()
            .unwrap();
        let parent_config = EngineConfig::new(&parent, &data).unwrap();
        overlap(parent_config.acquire_local_endpoint(), &child);
        drop(active);
        let _parent = parent_config.acquire_local_endpoint().unwrap();
    });
}

#[test]
fn concurrent_parent_child_startups_have_only_one_winner() {
    use std::sync::{
        Arc, Barrier,
        atomic::{AtomicUsize, Ordering},
    };
    let (_fixture, parent, child, data) = fixture();
    let barrier = Arc::new(Barrier::new(2));
    let winners = Arc::new(AtomicUsize::new(0));
    let threads: Vec<_> = [parent, child]
        .into_iter()
        .map(|root| {
            let config = EngineConfig::new(&root, &data).unwrap();
            let barrier = barrier.clone();
            let winners = winners.clone();
            std::thread::spawn(move || {
                run(async {
                    barrier.wait();
                    let result = config.acquire_local_endpoint();
                    barrier.wait();
                    match result {
                        Ok(_endpoint) => {
                            winners.fetch_add(1, Ordering::Relaxed);
                        }
                        Err(error) => assert!(
                            matches!(
                                error.kind(),
                                io::ErrorKind::WouldBlock | io::ErrorKind::AlreadyExists
                            ),
                            "unexpected startup error: {error:?}"
                        ),
                    }
                })
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    assert_eq!(winners.load(Ordering::Relaxed), 1);
}

#[test]
fn malformed_active_registration_fails_closed_without_quarantining_another_owner() {
    run(async {
        let (_fixture, parent, child, data) = fixture();
        let active = EngineConfig::new(&parent, &data)
            .unwrap()
            .acquire_local_endpoint()
            .unwrap();
        let record = active.paths().directory().join("workspace-root.json");
        fs::write(&record, b"{corrupt").unwrap();
        let config = EngineConfig::new(&child, &data).unwrap();
        assert!(config.acquire_local_endpoint().is_err());
        assert_eq!(fs::read(&record).unwrap(), b"{corrupt");
        assert!(!config.runtime.directory().exists());
    });
}

#[test]
fn independent_injected_namespaces_do_not_interfere() {
    run(async {
        let (fixture, parent, child, data) = fixture();
        let _parent = EngineConfig::new(&parent, &data)
            .unwrap()
            .acquire_local_endpoint()
            .unwrap();
        let _child = EngineConfig::new(&child, &fixture.root().join("e"))
            .unwrap()
            .acquire_local_endpoint()
            .unwrap();
    });
}

#[test]
fn another_process_blocks_parent_until_exit_even_with_a_stale_child_socket() {
    use std::{
        io::{BufRead, Read, Write},
        process::{Child, Command, Stdio},
        sync::mpsc,
        time::Duration,
    };
    const TEST: &str = "another_process_blocks_parent_until_exit_even_with_a_stale_child_socket";
    if let Some(root) = std::env::var_os("CATE_TEST_NESTING_ROOT") {
        let data = std::env::var_os("CATE_TEST_NESTING_DATA").unwrap();
        run(async {
            let _endpoint = EngineConfig::new(Path::new(&root), Path::new(&data))
                .unwrap()
                .acquire_local_endpoint()
                .unwrap();
            println!("ready");
            io::stdout().flush().unwrap();
            let _ = io::stdin().read(&mut [0]);
        });
        return;
    }
    struct Process(Child);
    impl Drop for Process {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let (_fixture, parent, child, data) = fixture();
    let mut process = Process(
        Command::new(std::env::current_exe().unwrap())
            .args(["--exact", TEST, "--nocapture"])
            .env("CATE_TEST_NESTING_ROOT", &child)
            .env("CATE_TEST_NESTING_DATA", &data)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap(),
    );
    let stdout = process.0.stdout.take().unwrap();
    let (sender, receiver) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in io::BufReader::new(stdout).lines() {
            if line.unwrap() == "ready" {
                let _ = sender.send(());
                return;
            }
        }
    });
    receiver.recv_timeout(Duration::from_secs(10)).unwrap();
    reader.join().unwrap();
    run(async {
        let parent_config = EngineConfig::new(&parent, &data).unwrap();
        overlap(parent_config.acquire_local_endpoint(), &child);
        let child_config = EngineConfig::new(&child, &data).unwrap();
        process.0.kill().unwrap();
        assert!(!process.0.wait().unwrap().success());
        assert!(child_config.runtime.socket().exists());
        let parent = parent_config.acquire_local_endpoint().unwrap();
        assert!(child_config.runtime.socket().exists());
        drop(parent);
        let retained = child_config.runtime.directory().join("retained-state");
        fs::write(&retained, b"workspace data").unwrap();
        let recovered = child_config.acquire_local_endpoint().unwrap();
        assert_eq!(fs::read(retained).unwrap(), b"workspace data");
        assert!(recovered.paths().socket().exists());
        tokio::time::timeout(Duration::from_secs(5), async {
            use cate_protocol::Message;
            use cate_transport::{Frame, FrameReader, FrameWriter, connect_local};
            let client = connect_local(&recovered.paths().socket()).await.unwrap();
            let server = recovered.accept().await.unwrap();
            let expected = Frame::Control(Message::Cancel { id: 7 });
            let mut writer = FrameWriter::new(client);
            writer.enqueue(&expected).unwrap();
            writer.flush().await.unwrap();
            let mut reader = FrameReader::new(server);
            assert_eq!(reader.next_frame().await.unwrap(), Some(expected));
        })
        .await
        .expect("recovered endpoint must carry framed traffic");
    });
}

#[test]
fn registry_lock_contention_is_explicit_and_generated_directory_aliases_are_refused() {
    run(async {
        use cate_foundation::{FileLockMode, PrivateFileLock, prepare_private_directory};
        use std::os::unix::fs::symlink;
        let (fixture, parent, _child, data) = fixture();
        let config = EngineConfig::new(&parent, &data).unwrap();
        prepare_private_directory(&data).unwrap();
        prepare_private_directory(&data.join("workspaces")).unwrap();
        let guard = PrivateFileLock::try_acquire(
            &data.join("workspaces/registry.lock"),
            FileLockMode::Exclusive,
        )
        .unwrap();
        assert!(
            matches!(config.acquire_local_endpoint(), Err(error) if error.kind() == io::ErrorKind::WouldBlock)
        );
        assert!(!config.runtime.socket().exists());
        drop(guard);
        let outside = fixture.root().join("outside");
        prepare_private_directory(&outside).unwrap();
        symlink(&outside, config.runtime.directory()).unwrap();
        let aliased = EngineConfig::new(&parent, &data).unwrap();
        assert!(
            matches!(aliased.acquire_local_endpoint(), Err(error) if error.kind() == io::ErrorKind::InvalidInput)
        );
        assert!(fs::read_dir(outside).unwrap().next().is_none());
    });
}

#[test]
fn service_start_waits_for_registry_contention_and_binds_after_release() {
    run(async {
        use cate_foundation::{FileLockMode, PrivateFileLock, prepare_private_directory};
        let (_fixture, project, _child, data) = fixture();
        let config = EngineConfig::new(&project, &data).unwrap();
        let registry = data.join("workspaces");
        prepare_private_directory(&registry).unwrap();
        let guard =
            PrivateFileLock::try_acquire(&registry.join("registry.lock"), FileLockMode::Exclusive)
                .unwrap();
        let mut startup = Box::pin(config.start_local_terminals());
        assert!(
            tokio::time::timeout(Duration::from_millis(10), &mut startup)
                .await
                .is_err()
        );
        assert!(!config.runtime.socket().exists());
        drop(guard);
        let runtime = startup.await.unwrap();
        assert!(runtime.endpoint().paths().socket().exists());
        runtime.serve(std::future::ready(())).await.unwrap();
    });
}
