#![cfg(unix)]

use cate_engine::EngineConfig;
use cate_protocol::Message;
use cate_test_support::TestRun;
use cate_transport::{Frame, FrameReader, FrameWriter, connect_local};
use std::{
    fs,
    future::Future,
    io,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
};

fn run(test: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .unwrap()
        .block_on(async {
            tokio::time::timeout(std::time::Duration::from_secs(5), test)
                .await
                .expect("endpoint test deadline");
        });
}

fn fixture() -> (TestRun, PathBuf, PathBuf) {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let workspace = fixture.root().join("project");
    fs::create_dir(&workspace).unwrap();
    let data = fixture.root().join("d");
    (fixture, workspace, data)
}

#[test]
fn acquisition_prepares_private_paths_and_binds_the_derived_endpoint() {
    run(async {
        let (_fixture, workspace, data) = fixture();
        let config = EngineConfig::new(&workspace, &data).unwrap();
        assert!(!data.exists(), "construction must remain read-only");
        let endpoint = config.acquire_local_endpoint().unwrap();
        assert_eq!(endpoint.paths(), &config.runtime);
        for path in [&data, &data.join("workspaces"), config.runtime.directory()] {
            assert_eq!(
                fs::metadata(path).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
        let socket = config.runtime.socket();
        let peer = connect_local(&socket).await.unwrap();
        let server = endpoint.accept().await.unwrap();
        let expected = Frame::Control(Message::Cancel { id: 12 });
        let mut writer = FrameWriter::new(peer);
        writer.enqueue(&expected).unwrap();
        writer.flush().await.unwrap();
        let mut reader = FrameReader::new(server);
        assert_eq!(reader.next_frame().await.unwrap(), Some(expected));
        assert!(
            !config.runtime.status_file().exists(),
            "acquisition must not claim services started"
        );
        drop(reader);
        drop(writer);
        drop(endpoint);
        assert!(!socket.exists());
        assert!(
            config.runtime.directory().exists(),
            "workspace data outlives the endpoint"
        );
    });
}

#[test]
fn duplicate_acquisition_keeps_existing_runtime_state_and_allows_later_reacquisition() {
    run(async {
        let (_fixture, workspace, data) = fixture();
        let config = EngineConfig::new(&workspace, &data).unwrap();
        let first = config.acquire_local_endpoint().unwrap();
        let status = config.runtime.status_file();
        fs::write(&status, b"retained state").unwrap();
        assert!(
            matches!(config.acquire_local_endpoint(), Err(error) if matches!(error.kind(), io::ErrorKind::AddrInUse | io::ErrorKind::AlreadyExists))
        );
        assert_eq!(fs::read(&status).unwrap(), b"retained state");
        drop(first);
        let _second = config.acquire_local_endpoint().unwrap();
        assert_eq!(fs::read(&status).unwrap(), b"retained state");
        assert!(fs::read_dir(&workspace).unwrap().next().is_none());
    });
}

#[test]
fn refuses_public_runtime_data_without_repairing_or_writing_it() {
    run(async {
        let (_fixture, workspace, data) = fixture();
        fs::create_dir(&data).unwrap();
        fs::set_permissions(&data, fs::Permissions::from_mode(0o755)).unwrap();
        let config = EngineConfig::new(&workspace, &data).unwrap();
        assert!(
            matches!(config.acquire_local_endpoint(), Err(error) if error.kind() == io::ErrorKind::PermissionDenied)
        );
        assert_eq!(
            fs::metadata(&data).unwrap().permissions().mode() & 0o777,
            0o755
        );
        assert!(fs::read_dir(data).unwrap().next().is_none());
    });
}

#[test]
fn detects_data_path_retargeted_after_configuration_before_creating_state() {
    run(async {
        let (fixture, workspace, data) = fixture();
        let config = EngineConfig::new(&workspace, &data).unwrap();
        let other = fixture.root().join("other");
        fs::create_dir(&other).unwrap();
        symlink(&other, &data).unwrap();
        assert!(
            matches!(config.acquire_local_endpoint(), Err(error) if error.kind() == io::ErrorKind::InvalidInput)
        );
        assert!(fs::read_dir(other).unwrap().next().is_none());
        assert!(!config.runtime.directory().exists());
    });
}

#[test]
fn concurrent_configurations_acquire_exactly_one_workspace_endpoint() {
    use std::sync::{
        Arc, Barrier,
        atomic::{AtomicUsize, Ordering},
    };
    let (_fixture, workspace, data) = fixture();
    let barrier = Arc::new(Barrier::new(2));
    let winners = Arc::new(AtomicUsize::new(0));
    let threads: Vec<_> = (0..2)
        .map(|_| {
            let config = EngineConfig::new(&workspace, &data).unwrap();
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
                        Err(error) => assert!(matches!(
                            error.kind(),
                            io::ErrorKind::AddrInUse
                                | io::ErrorKind::AlreadyExists
                                | io::ErrorKind::WouldBlock
                        )),
                    }
                })
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    assert_eq!(winners.load(Ordering::Relaxed), 1);
    let config = EngineConfig::new(&workspace, &data).unwrap();
    assert!(!config.runtime.socket().exists());
    assert!(!config.runtime.status_file().exists());
}

#[test]
fn acquired_endpoint_negotiates_versions_over_its_real_socket() {
    run(async {
        use cate_protocol::{Compatibility, VersionInfo};
        use cate_transport::NegotiatedConnection;
        let (_fixture, workspace, data) = fixture();
        let config = EngineConfig::new(&workspace, &data).unwrap();
        let endpoint = config.acquire_local_endpoint().unwrap();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
        let task = tokio::spawn(async move {
            let stream = endpoint.accept().await.unwrap();
            let connection = NegotiatedConnection::accept(stream, VersionInfo::default(), deadline)
                .await
                .unwrap();
            assert_eq!(connection.compatibility(), Compatibility::Compatible);
            assert!(!endpoint.paths().status_file().exists());
        });
        let stream = connect_local(&config.runtime.socket()).await.unwrap();
        let connection = NegotiatedConnection::connect(stream, VersionInfo::default(), deadline)
            .await
            .unwrap();
        assert_eq!(connection.compatibility(), Compatibility::Compatible);
        assert_eq!(connection.peer_version(), &VersionInfo::default());
        task.await.unwrap();
    });
}

#[test]
fn incompatible_peer_can_call_version_recovery_over_the_acquired_endpoint() {
    run(async {
        use cate_engine::VersionService;
        use cate_protocol::{Reply, RpcErrorCode, VersionInfo};
        use cate_transport::{Admission, NegotiatedConnection, RpcSession};
        let (_fixture, workspace, data) = fixture();
        let config = EngineConfig::new(&workspace, &data).unwrap();
        let endpoint = config.acquire_local_endpoint().unwrap();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
        let task = tokio::spawn(async move {
            let stream = endpoint.accept().await.unwrap();
            let connection = NegotiatedConnection::accept(stream, VersionInfo::default(), deadline)
                .await
                .unwrap();
            let session = RpcSession::new(
                connection,
                Admission::Pending,
                std::sync::Arc::new(VersionService),
            )
            .unwrap();
            session.serve().await.unwrap();
        });
        let stream = connect_local(&config.runtime.socket()).await.unwrap();
        let mut peer_version = VersionInfo::default();
        peer_version.compatibility += 1;
        let connection = NegotiatedConnection::connect(stream, peer_version, deadline)
            .await
            .unwrap();
        let (mut reader, mut writer) = connection.into_parts();
        writer
            .enqueue(&Frame::Control(Message::Request {
                id: 1,
                method: "version".into(),
                params: serde_json::Value::Null,
            }))
            .unwrap();
        writer.flush().await.unwrap();
        assert_eq!(
            reader.next_frame().await.unwrap(),
            Some(Frame::Control(Message::Response {
                id: 1,
                reply: Reply::Ok(serde_json::to_value(VersionInfo::default()).unwrap())
            }))
        );
        writer
            .enqueue(&Frame::Control(Message::Request {
                id: 2,
                method: "version".into(),
                params: serde_json::json!({"unexpected": true}),
            }))
            .unwrap();
        writer.flush().await.unwrap();
        match reader.next_frame().await.unwrap().unwrap() {
            Frame::Control(Message::Response {
                id: 2,
                reply: Reply::Error(error),
            }) => assert_eq!(error.code, RpcErrorCode::InvalidRequest),
            other => panic!("unexpected version response: {other:?}"),
        }
        drop(reader);
        drop(writer);
        task.await.unwrap();
        assert!(!config.runtime.status_file().exists());
    });
}
