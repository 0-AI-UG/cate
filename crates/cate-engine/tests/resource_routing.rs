#![cfg(unix)]
use cate_engine::{BulkResources, BulkSession, EngineConfig, LocalClient, VersionService};
use cate_protocol::{
    BulkControl, BulkHandle, BulkTicket, ClientDeclaration, HelloInfo, Message, MethodScope,
    MethodSpec, Reply, RpcError, RpcErrorCode, VersionInfo,
};
use cate_test_support::TestRun;
use cate_transport::{
    BulkChannel, BulkTransferLimits, Frame, FrameReader, FrameWriter, NegotiatedConnection,
    RpcRequest, RpcService, connect_local,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    future::{Future, pending},
    io,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{ReadHalf, WriteHalf},
    net::UnixStream,
    sync::oneshot,
    task::JoinHandle,
    time::{Instant, timeout},
};

const DATA_BYTES: usize = 2 * 1024 * 1024 + 17;
struct Service {
    scope: Option<BulkSession>,
}
impl RpcService for Service {
    fn methods(&self) -> &'static [MethodSpec] {
        &[
            cate_protocol::api::VERSION_METHOD,
            MethodSpec {
                name: "fixture.capture",
                scope: MethodScope::Workspace,
                timeout_ms: 5000,
            },
            MethodSpec {
                name: "fixture.prepareUpload",
                scope: MethodScope::Workspace,
                timeout_ms: 5000,
            },
            MethodSpec {
                name: "fixture.uploaded",
                scope: MethodScope::Workspace,
                timeout_ms: 1000,
            },
            MethodSpec {
                name: "fixture.release",
                scope: MethodScope::Workspace,
                timeout_ms: 1000,
            },
        ]
    }
    async fn call(&self, request: RpcRequest) -> Reply {
        if request.method == "version" {
            return VersionService.call(request).await;
        }
        let publisher = self
            .scope
            .as_ref()
            .expect("admitted resource control scope")
            .publisher();
        match request.method {
            "fixture.capture" => Reply::Ok(
                serde_json::to_value(publisher.publish(vec![37; DATA_BYTES]).unwrap()).unwrap(),
            ),
            "fixture.prepareUpload" => {
                let (length, hash): (u64, [u8; 32]) =
                    serde_json::from_value(request.params).unwrap();
                Reply::Ok(
                    serde_json::to_value(publisher.reserve_upload(length, hash).unwrap()).unwrap(),
                )
            }
            "fixture.uploaded" => {
                let handle = serde_json::from_value(request.params).unwrap();
                match publisher.uploaded(&handle) {
                    Ok(bytes) => Reply::Ok(
                        json!({"length":bytes.bytes().len(),"sha256":<[u8;32]>::from(Sha256::digest(bytes.bytes()))}),
                    ),
                    Err(_) => Reply::Error(RpcError {
                        code: RpcErrorCode::Conflict,
                        message: "upload unavailable to this control owner".into(),
                    }),
                }
            }
            "fixture.release" => Reply::Ok(json!(
                publisher
                    .release(&serde_json::from_value(request.params).unwrap())
                    .unwrap()
            )),
            _ => Reply::Error(RpcError {
                code: RpcErrorCode::MethodNotFound,
                message: "unknown fixture method".into(),
            }),
        }
    }
}
struct Peer {
    reader: FrameReader<ReadHalf<UnixStream>>,
    writer: FrameWriter<WriteHalf<UnixStream>>,
    id: u64,
}
impl Peer {
    async fn call(&mut self, method: &str, params: Value) -> Reply {
        self.id += 1;
        self.writer
            .enqueue(&Frame::Control(Message::Request {
                id: self.id,
                method: method.into(),
                params,
            }))
            .unwrap();
        self.writer.flush().await.unwrap();
        match self.reader.next_frame().await.unwrap().unwrap() {
            Frame::Control(Message::Response { id, reply }) => {
                assert_eq!(id, self.id);
                reply
            }
            other => panic!("unexpected control reply: {other:?}"),
        }
    }
    async fn capture(&mut self) -> BulkHandle {
        let Reply::Ok(value) = self.call("fixture.capture", Value::Null).await else {
            panic!("capture failed")
        };
        serde_json::from_value(value).unwrap()
    }
}
struct Fixture {
    _run: TestRun,
    config: EngineConfig,
    resources: BulkResources,
    calls: Arc<AtomicUsize>,
    stop: oneshot::Sender<()>,
    server: JoinHandle<io::Result<cate_engine::LocalServeReport>>,
}
fn declaration(key: u8) -> ClientDeclaration {
    ClientDeclaration {
        kind: Default::default(),
        public_key: vec![key],
        name: format!("fixture-{key}"),
        features: vec![],
    }
}
impl Fixture {
    async fn new(resource_mode: bool) -> Self {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().join("project");
        fs::create_dir(&root).unwrap();
        let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
        let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
        let registry = endpoint.clone().open_local_devices().await.unwrap();
        let resources = endpoint.clone().open_bulk_resources().unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let (stop, stopped) = oneshot::channel();
        let server = if resource_mode {
            tokio::spawn(endpoint.serve_local_resources(
                registry,
                resources.clone(),
                move |_, scope| {
                    count.fetch_add(1, Ordering::SeqCst);
                    Arc::new(Service { scope })
                },
                async {
                    let _ = stopped.await;
                },
            ))
        } else {
            let owner = resources.clone();
            tokio::spawn(endpoint.serve_local_devices(
                registry,
                move |client: Option<LocalClient>| {
                    count.fetch_add(1, Ordering::SeqCst);
                    let scope = client.as_ref().map(|client| owner.session(client).unwrap());
                    Arc::new(Service { scope })
                },
                async {
                    let _ = stopped.await;
                },
            ))
        };
        Self {
            _run: fixture,
            config,
            resources,
            calls,
            stop,
            server,
        }
    }
    async fn control(&self, key: u8) -> Peer {
        let stream = connect_local(&self.config.runtime.socket()).await.unwrap();
        let connection = NegotiatedConnection::connect_client(
            stream,
            VersionInfo::default(),
            declaration(key),
            Instant::now() + Duration::from_secs(3),
        )
        .await
        .unwrap();
        let (reader, writer) = connection.into_parts();
        Peer {
            reader,
            writer,
            id: 0,
        }
    }
    async fn resource(
        &self,
        key: u8,
        handle: BulkHandle,
    ) -> io::Result<NegotiatedConnection<UnixStream>> {
        let stream = connect_local(&self.config.runtime.socket()).await?;
        NegotiatedConnection::connect_bulk(
            stream,
            VersionInfo::default(),
            declaration(key),
            handle,
            Instant::now() + Duration::from_secs(3),
        )
        .await
    }
    async fn download(&self, key: u8, handle: BulkHandle) -> io::Result<Vec<u8>> {
        let connection = self.resource(key, handle.clone()).await?;
        let (reader, writer) = connection.into_parts();
        BulkChannel::from_parts(reader, writer)?
            .receive(
                Vec::new(),
                handle.descriptor,
                BulkTransferLimits {
                    max_bytes: 20 * 1024 * 1024,
                    idle_timeout: Duration::from_secs(5),
                },
                pending(),
            )
            .await
    }
    async fn denied(&self, key: u8, handle: BulkHandle) {
        let connection = self.resource(key, handle).await.unwrap();
        let (mut reader, _writer) = connection.into_parts();
        assert_eq!(
            timeout(Duration::from_secs(6), reader.next_frame())
                .await
                .expect("denied resource must close before offering bytes")
                .unwrap(),
            None
        );
    }
    async fn stop(self) {
        self.stop.send(()).unwrap();
        self.server.await.unwrap().unwrap();
        assert_eq!(self.resources.usage().unwrap().sessions, 0);
        assert_eq!(self.resources.usage().unwrap().resources, 0);
        drop(self.resources);
        assert!(!self.config.runtime.socket().exists());
    }
}
fn run(test: impl Future<Output = ()>) {
    run_with_budget(Duration::from_secs(30), test);
}
fn run_with_budget(budget: Duration, test: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .unwrap()
        .block_on(async {
            timeout(budget, test).await.unwrap();
        });
}

#[test]
fn admitted_ticket_downloads_use_dedicated_native_channels_without_creating_another_control_service()
 {
    run(async {
        let fixture = Fixture::new(true).await;
        let mut control = fixture.control(1).await;
        let handle = control.capture().await;
        assert_eq!(fixture.calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            fixture.download(1, handle.clone()).await.unwrap(),
            vec![37; DATA_BYTES]
        );
        assert_eq!(
            fixture.download(1, handle.clone()).await.unwrap(),
            vec![37; DATA_BYTES]
        );
        assert_eq!(fixture.calls.load(Ordering::SeqCst), 1);
        assert!(matches!(
            control.call("version", Value::Null).await,
            Reply::Ok(_)
        ));
        assert_eq!(
            control
                .call("fixture.release", serde_json::to_value(&handle).unwrap())
                .await,
            Reply::Ok(json!(true))
        );
        fixture.denied(1, handle).await;
        fixture.stop().await;
    });
}

#[test]
fn wrong_device_ticket_descriptor_version_or_missing_declaration_never_receives_resource_bytes() {
    run(async {
        let fixture = Fixture::new(true).await;
        let mut control = fixture.control(1).await;
        let handle = control.capture().await;
        fixture.denied(2, handle.clone()).await;
        let mut invalid = handle.clone();
        invalid.ticket = BulkTicket::from_bytes([0; 16]);
        fixture.denied(1, invalid).await;
        let mut invalid = handle.clone();
        invalid.descriptor.length += 1;
        fixture.denied(1, invalid).await;
        let stream = connect_local(&fixture.config.runtime.socket())
            .await
            .unwrap();
        let mut old = VersionInfo::default();
        old.compatibility -= 1;
        let result = NegotiatedConnection::connect_bulk(
            stream,
            old,
            declaration(1),
            handle.clone(),
            Instant::now() + Duration::from_secs(3),
        )
        .await;
        assert!(matches!(result,Err(error) if error.kind()==io::ErrorKind::Unsupported));
        let stream = connect_local(&fixture.config.runtime.socket())
            .await
            .unwrap();
        let (read, write) = tokio::io::split(stream);
        let mut reader = FrameReader::new(read);
        let mut writer = FrameWriter::new(write);
        writer
            .enqueue(&Frame::Control(Message::Hello {
                version: HelloInfo {
                    version: VersionInfo::default(),
                    client: None,
                    bulk: Some(Box::new(handle.clone())),

                    caller: None,
                    tunnel: None,
                    workspace: None,
                    refused: None,
                },
            }))
            .unwrap();
        writer.flush().await.unwrap();
        assert_eq!(reader.next_frame().await.unwrap(), None);
        assert_eq!(fixture.calls.load(Ordering::SeqCst), 1);
        assert_eq!(fixture.resources.usage().unwrap().resources, 1);
        assert_eq!(fixture.download(1, handle).await.unwrap().len(), DATA_BYTES);
        fixture.stop().await;
    });
}

#[test]
fn closing_control_revokes_an_active_download_and_all_future_claims() {
    run(async {
        let fixture = Fixture::new(true).await;
        let mut control = fixture.control(1).await;
        let handle = control.capture().await;
        let connection = fixture.resource(1, handle.clone()).await.unwrap();
        let (mut reader, _writer) = connection.into_parts();
        assert!(matches!(
            reader.next_frame().await.unwrap(),
            Some(Frame::Control(Message::Bulk {
                control: BulkControl::Offer { .. }
            }))
        ));
        // Do not grant receive credit: this is an observed active resource send.
        drop(control);
        assert_eq!(
            timeout(Duration::from_secs(1), reader.next_frame())
                .await
                .unwrap()
                .unwrap(),
            None
        );
        timeout(Duration::from_secs(1), async {
            while fixture.resources.usage().unwrap().resources != 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        fixture.denied(1, handle).await;
        fixture.stop().await;
    });
}

#[test]
fn normal_rpc_mode_refuses_resource_requests_even_for_an_existing_valid_ticket() {
    run(async {
        let fixture = Fixture::new(false).await;
        let mut control = fixture.control(1).await;
        let handle = control.capture().await;
        fixture.denied(1, handle).await;
        assert_eq!(fixture.calls.load(Ordering::SeqCst), 1);
        assert!(matches!(
            control.call("version", Value::Null).await,
            Reply::Ok(_)
        ));
        fixture.stop().await;
    });
}

#[test]
fn server_stop_interrupts_resource_io_and_drains_all_control_scopes() {
    run(async {
        let fixture = Fixture::new(true).await;
        let mut control = fixture.control(1).await;
        let handle = control.capture().await;
        let connection = fixture.resource(1, handle).await.unwrap();
        let (mut reader, _writer) = connection.into_parts();
        assert!(matches!(
            reader.next_frame().await.unwrap(),
            Some(Frame::Control(Message::Bulk {
                control: BulkControl::Offer { .. }
            }))
        ));
        timeout(Duration::from_secs(1), fixture.stop())
            .await
            .expect("stop must interrupt the resource credit wait");
        assert_eq!(reader.next_frame().await.unwrap(), None);
    });
}

#[test]
fn resource_mode_drives_idle_ticket_expiry_without_another_claim() {
    run_with_budget(Duration::from_secs(120), async {
        let fixture = Fixture::new(true).await;
        let mut control = fixture.control(1).await;
        let handle = control.capture().await;
        // Native admission/RPC is finished; only expiry scheduling uses simulated time.
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(61)).await;
        for _ in 0..128 {
            if fixture.resources.usage().unwrap().resources == 0 {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert_eq!(fixture.resources.usage().unwrap().resources, 0);
        tokio::time::resume();
        fixture.denied(1, handle).await;
        fixture.stop().await;
    });
}

#[test]
fn resource_listener_rejects_a_registry_from_another_runtime_before_starting() {
    run(async {
        let fixture = Fixture::new(true).await;
        let other = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = other.root().join("project");
        fs::create_dir(&root).unwrap();
        let config = EngineConfig::new(&root, &other.root().join("d")).unwrap();
        let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
        let registry = endpoint.clone().open_local_devices().await.unwrap();
        let result = endpoint
            .clone()
            .serve_local_resources(
                registry,
                fixture.resources.clone(),
                |_, _| Arc::new(VersionService),
                pending(),
            )
            .await;
        assert!(matches!(result,Err(error) if error.kind()==io::ErrorKind::InvalidInput));
        drop(endpoint.clone().open_local_devices().await.unwrap());
        drop(endpoint);
        assert!(!config.runtime.socket().exists());
        assert_eq!(fixture.calls.load(Ordering::SeqCst), 0);
        fixture.stop().await;
    });
}

#[test]
fn native_upload_is_verified_and_ready_before_sender_success_without_another_control_service() {
    run(async {
        let fixture = Fixture::new(true).await;
        let mut control = fixture.control(1).await;
        let data = vec![43; DATA_BYTES];
        let digest: [u8; 32] = Sha256::digest(&data).into();
        let Reply::Ok(value) = control
            .call("fixture.prepareUpload", json!((data.len() as u64, digest)))
            .await
        else {
            panic!("reserve failed")
        };
        let handle: BulkHandle = serde_json::from_value(value).unwrap();
        assert_eq!(fixture.resources.usage().unwrap().bytes, data.len());
        assert!(matches!(
            control
                .call("fixture.uploaded", serde_json::to_value(&handle).unwrap())
                .await,
            Reply::Error(_)
        ));
        let connection = fixture.resource(1, handle.clone()).await.unwrap();
        let (reader, writer) = connection.into_parts();
        BulkChannel::from_parts(reader, writer)
            .unwrap()
            .send(
                data.as_slice(),
                handle.descriptor.clone(),
                BulkTransferLimits {
                    max_bytes: 20 * 1024 * 1024,
                    idle_timeout: Duration::from_secs(5),
                },
                pending(),
            )
            .await
            .unwrap();
        // No server-task join or settling sleep: Complete implies owner readiness.
        let Reply::Ok(stored) = control
            .call("fixture.uploaded", serde_json::to_value(&handle).unwrap())
            .await
        else {
            panic!("acknowledged upload was not ready")
        };
        assert_eq!(stored, json!({"length":data.len(),"sha256":digest}));
        assert_eq!(fixture.calls.load(Ordering::SeqCst), 1);
        let mut second = fixture.control(1).await;
        assert!(matches!(
            second
                .call("fixture.uploaded", serde_json::to_value(&handle).unwrap())
                .await,
            Reply::Error(_)
        ));
        assert_eq!(
            control
                .call("fixture.release", serde_json::to_value(&handle).unwrap())
                .await,
            Reply::Ok(json!(true))
        );
        assert_eq!(fixture.resources.usage().unwrap().bytes, 0);
        drop(second);
        drop(control);
        fixture.stop().await;
    });
}
