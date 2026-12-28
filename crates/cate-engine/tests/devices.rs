#![cfg(unix)]
use cate_engine::{EngineConfig, LocalClient, LocalServeReport, VersionService};
use cate_protocol::{
    ClientDeclaration, ClientFeature, Message, MethodScope, MethodSpec, Reply, RpcErrorCode,
    VersionInfo,
};
use cate_test_support::TestRun;
use cate_transport::{
    Frame, FrameReader, FrameWriter, NegotiatedConnection, RpcRequest, RpcService, connect_local,
};
use std::{
    fs,
    future::Future,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{ReadHalf, WriteHalf},
    net::UnixStream,
    sync::oneshot,
    task::JoinHandle,
    time::{Instant, timeout},
};
type Peer = (
    FrameReader<ReadHalf<UnixStream>>,
    FrameWriter<WriteHalf<UnixStream>>,
);
fn run(test: impl Future<Output = ()>) {
    run_within(Duration::from_secs(30), test);
}
fn run_within(hung: Duration, test: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .unwrap()
        .block_on(async {
            timeout(hung, test).await.unwrap();
        });
}
fn fixture() -> (TestRun, EngineConfig) {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root().join("project");
    fs::create_dir(&root).unwrap();
    let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
    (fixture, config)
}
fn declaration(key: u16) -> ClientDeclaration {
    ClientDeclaration {
        kind: Default::default(),
        public_key: key.to_be_bytes().to_vec(),
        name: format!("fixture-{key}"),
        features: vec!["canvas".into(), "futureFeature".into()],
    }
}
struct Service {
    client: Option<LocalClient>,
    record: PathBuf,
}
impl RpcService for Service {
    fn methods(&self) -> &'static [MethodSpec] {
        &[
            MethodSpec {
                name: "version",
                scope: MethodScope::Recovery,
                timeout_ms: 1000,
            },
            MethodSpec {
                name: "workspace",
                scope: MethodScope::Workspace,
                timeout_ms: 1000,
            },
        ]
    }
    async fn call(&self, request: RpcRequest) -> Reply {
        if request.method == "version" {
            return VersionService.call(request).await;
        }
        let client = self
            .client
            .as_ref()
            .expect("workspace dispatch requires admission");
        let stored: serde_json::Value =
            serde_json::from_slice(&fs::read(&self.record).unwrap()).unwrap();
        assert!(
            stored["devices"][client.device_id()].is_object(),
            "registration must exist before dispatch"
        );
        Reply::Ok(
            serde_json::json!({"device": client.device_id(), "canvas":client.features().contains(&ClientFeature::Canvas), "features":client.features().len()}),
        )
    }
}
async fn serve(
    config: &EngineConfig,
) -> (
    oneshot::Sender<()>,
    JoinHandle<std::io::Result<LocalServeReport>>,
) {
    let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
    let registry = endpoint.clone().open_local_devices().await.unwrap();
    let record = endpoint.paths().directory().join("devices.json");
    let (stop, stopped) = oneshot::channel();
    let task = tokio::spawn(endpoint.serve_local_devices(
        registry,
        move |client| {
            Arc::new(Service {
                client,
                record: record.clone(),
            })
        },
        async {
            let _ = stopped.await;
        },
    ));
    (stop, task)
}
async fn peer(
    config: &EngineConfig,
    declaration: Option<ClientDeclaration>,
    incompatible: bool,
) -> Peer {
    let stream = connect_local(&config.runtime.socket()).await.unwrap();
    let mut version = VersionInfo::default();
    if incompatible {
        version.compatibility -= 1;
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    let connection = match declaration {
        Some(declaration) => {
            NegotiatedConnection::connect_client(stream, version, declaration, deadline).await
        }
        None => NegotiatedConnection::connect(stream, version, deadline).await,
    }
    .unwrap();
    connection.into_parts()
}
async fn request(peer: &mut Peer, method: &str) -> Option<Reply> {
    peer.1
        .enqueue(&Frame::Control(Message::Request {
            id: 1,
            method: method.into(),
            params: serde_json::Value::Null,
        }))
        .unwrap();
    if peer.1.flush().await.is_err() {
        return None;
    }
    match peer.0.next_frame().await {
        Ok(Some(Frame::Control(Message::Response { reply, .. }))) => Some(reply),
        Ok(None) | Err(_) => None,
        other => panic!("unexpected response: {other:?}"),
    }
}

#[test]
fn declared_local_devices_are_persisted_before_dispatch_and_reconnect_with_current_features() {
    run(async {
        let (_fixture, config) = fixture();
        let (stop, server) = serve(&config).await;
        let mut admitted = peer(&config, Some(declaration(7)), false).await;
        let Some(Reply::Ok(first)) = request(&mut admitted, "workspace").await else {
            panic!("local admission failed")
        };
        assert_eq!(first["canvas"], true);
        assert_eq!(first["features"], 1);
        let mut public = peer(&config, None, false).await;
        assert!(
            matches!(request(&mut public, "workspace").await, Some(Reply::Error(error)) if error.code == RpcErrorCode::Unauthorized)
        );
        let mut old = peer(&config, Some(declaration(8)), true).await;
        assert!(matches!(
            request(&mut old, "version").await,
            Some(Reply::Ok(_))
        ));
        stop.send(()).unwrap();
        server.await.unwrap().unwrap();
        let record = config.runtime.directory().join("devices.json");
        let stored: serde_json::Value =
            serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
        assert_eq!(stored["devices"].as_object().unwrap().len(), 1);
        assert_eq!(
            fs::metadata(&record).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let (stop, server) = serve(&config).await;
        let mut changed = declaration(7);
        changed.name = "renamed".into();
        changed.features.clear();
        let mut reconnected = peer(&config, Some(changed), false).await;
        let Some(Reply::Ok(second)) = request(&mut reconnected, "workspace").await else {
            panic!("reconnect failed")
        };
        assert_eq!(second["device"], first["device"]);
        assert_eq!(second["canvas"], false);
        stop.send(()).unwrap();
        server.await.unwrap().unwrap();
        let stored: serde_json::Value = serde_json::from_slice(&fs::read(record).unwrap()).unwrap();
        let device = &stored["devices"][first["device"].as_str().unwrap()];
        assert_eq!(device["name"], "renamed");
        assert!(device.get("features").is_none());
    });
}

#[test]
fn corrupt_or_unsafe_security_state_is_never_quarantined_into_fresh_admissions() {
    run(async {
        for bytes in [
            b"{broken".as_slice(),
            b"{\"format\":99,\"devices\":{}}",
            b"{\"format\":1,\"devices\":{}}",
        ] {
            let (_fixture, config) = fixture();
            let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
            let record = config.runtime.directory().join("devices.json");
            fs::write(&record, bytes).unwrap();
            let mode = if bytes.ends_with(b"1,\"devices\":{}}") {
                0o644
            } else {
                0o600
            };
            fs::set_permissions(&record, fs::Permissions::from_mode(mode)).unwrap();
            assert!(endpoint.clone().open_local_devices().await.is_err());
            assert!(endpoint.clone().open_local_devices().await.is_err());
            assert_eq!(fs::read(&record).unwrap(), bytes);
            assert!(
                !fs::read_dir(config.runtime.directory())
                    .unwrap()
                    .any(|entry| entry
                        .unwrap()
                        .file_name()
                        .to_string_lossy()
                        .contains("quarantine"))
            );
        }
    });
}

#[test]
fn external_security_edits_block_new_admissions_while_public_recovery_still_works() {
    run(async {
        let (_fixture, config) = fixture();
        let (stop, server) = serve(&config).await;
        let mut admitted = peer(&config, Some(declaration(1)), false).await;
        assert!(matches!(
            request(&mut admitted, "workspace").await,
            Some(Reply::Ok(_))
        ));
        let record = config.runtime.directory().join("devices.json");
        let valid = fs::read(&record).unwrap();
        fs::write(&record, b"{external-edit").unwrap();
        let mut rejected = peer(&config, Some(declaration(2)), false).await;
        assert!(request(&mut rejected, "workspace").await.is_none());
        assert_eq!(fs::read(&record).unwrap(), b"{external-edit");
        fs::write(&record, valid).unwrap();
        let mut still_blocked = peer(&config, Some(declaration(2)), false).await;
        assert!(request(&mut still_blocked, "workspace").await.is_none());
        let mut recovery = peer(&config, None, false).await;
        assert!(matches!(
            request(&mut recovery, "version").await,
            Some(Reply::Ok(_))
        ));
        stop.send(()).unwrap();
        server.await.unwrap().unwrap();
    });
}

#[test]
fn device_writer_is_single_owner_and_cannot_be_attached_to_another_endpoint() {
    run(async {
        let (_fixture, config) = fixture();
        let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
        let registry = endpoint.clone().open_local_devices().await.unwrap();
        assert!(!config.runtime.directory().join("devices.json").exists());
        assert!(endpoint.clone().open_local_devices().await.is_err());
        let (_other_fixture, other_config) = fixture();
        let other = Arc::new(other_config.acquire_local_endpoint().unwrap());
        assert!(
            other
                .serve_local_devices(
                    registry.clone(),
                    |_| Arc::new(VersionService),
                    std::future::pending()
                )
                .await
                .is_err()
        );
        drop(registry);
        let _reopened = endpoint.open_local_devices().await.unwrap();
    });
}

#[test]
fn device_capacity_rejects_new_identities_without_blocking_existing_devices() {
    // 256 devices are each written to disk, which takes long on a busy machine.
    run_within(Duration::from_secs(300), async {
        let (_fixture, config) = fixture();
        let (stop, server) = serve(&config).await;
        for key in 0..256 {
            let mut client = peer(&config, Some(declaration(key)), false).await;
            assert!(matches!(
                request(&mut client, "workspace").await,
                Some(Reply::Ok(_))
            ));
        }
        let mut excess = peer(&config, Some(declaration(256)), false).await;
        assert!(request(&mut excess, "workspace").await.is_none());
        let mut existing = peer(&config, Some(declaration(0)), false).await;
        assert!(matches!(
            request(&mut existing, "workspace").await,
            Some(Reply::Ok(_))
        ));
        stop.send(()).unwrap();
        server.await.unwrap().unwrap();
    });
}
