#![cfg(unix)]

#[path = "direct_runtime/connect.rs"]
mod connect;
#[path = "direct_runtime/desktop_join.rs"]
mod desktop_join;
#[path = "direct_runtime/device_push.rs"]
mod device_push;
#[path = "direct_runtime/discovery.rs"]
mod discovery;
#[path = "direct_runtime/manual_host.rs"]
mod manual_host;
#[path = "direct_runtime/mobile_push.rs"]
mod mobile_push;
#[path = "direct_runtime/mobile_workspace.rs"]
mod mobile_workspace;
#[path = "direct_runtime/phase2_runtime_pairing.rs"]
mod phase2_runtime_pairing;
#[path = "direct_runtime/phase2_transport_parity.rs"]
mod phase2_transport_parity;
#[path = "direct_runtime/portable_pairing.rs"]
mod portable_pairing;
#[path = "direct_runtime/tunnel.rs"]
mod tunnel;

use cate_client::ReconnectState;
use cate_desktop::{
    DeviceIdentity, LocalDocumentSession, LocalReconnectProgress, LocalReconnectSession,
    NetworkWorkspaceEndpoint,
};
use cate_engine::{DirectRuntimeAccess, EngineConfig};
use cate_foundation::{SigningKey, device_id, hmac_sha256};
use cate_model::{
    Batch, ClientId, DockId, Operation, Panel, PanelId, PanelKind, PlacementTarget, WindowId,
};
use cate_protocol::{
    BULK_WINDOW_BYTES, BulkControl, BulkHandle, ClientDeclaration, DocumentMutation,
    DocumentSnapshot, Message, OperationKey, Reply, RpcMethod, VersionInfo,
    document_rpc as document,
    file_rpc::{self as file, FilePath, FileReadRequest},
    runtime_rpc, trust_rpc as trust,
};
use cate_test_support::TestRun;
use cate_transport::{
    BulkChannel, BulkTransferLimits, DirectConnection, DirectDialer, DirectIdentity, DirectStream,
    Frame, FrameReader, FrameWriter, NegotiatedConnection, RelayRouteAdmission, RelayStream,
    connect_local, connect_relay, connect_relay_bulk, connect_relay_mux, forward_relay,
    open_relay_route, relay_mux,
};
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    net::SocketAddr,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadHalf, WriteHalf},
    net::{TcpListener, TcpStream, UdpSocket, UnixStream},
    sync::oneshot,
    task::JoinHandle,
    time::{Instant, timeout},
};

const WAIT: Duration = Duration::from_secs(5);

struct Peer<S> {
    reader: FrameReader<ReadHalf<S>>,
    writer: FrameWriter<WriteHalf<S>>,
    id: u64,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Peer<S> {
    fn new(connection: NegotiatedConnection<S>) -> Self {
        let (reader, writer) = connection.into_parts();
        Self {
            reader,
            writer,
            id: 0,
        }
    }

    async fn send<M: RpcMethod>(&mut self, params: &M::Params) -> io::Result<()> {
        self.id += 1;
        self.writer
            .enqueue(&Frame::Control(M::request(self.id, params).unwrap()))?;
        self.writer.flush().await
    }

    async fn call<M: RpcMethod>(&mut self, params: &M::Params) -> M::Output {
        self.send::<M>(params).await.unwrap();
        let frame = timeout(WAIT, self.reader.next_frame())
            .await
            .unwrap()
            .unwrap();
        let Some(Frame::Control(Message::Response {
            id,
            reply: Reply::Ok(reply),
        })) = frame
        else {
            panic!(
                "{} requires an admitted workspace response, got {frame:?}",
                M::SPEC.name
            );
        };
        assert_eq!(id, self.id);
        M::decode_output(reply).unwrap()
    }

    async fn snapshot(&mut self) -> DocumentSnapshot {
        let document::DocumentRpcResult::Value(snapshot) =
            self.call::<document::Snapshot>(&()).await
        else {
            panic!("the small workspace document must fit in a control response");
        };
        snapshot
    }

    async fn closed(&mut self) {
        let observed = timeout(WAIT, self.reader.next_frame()).await.unwrap();
        assert!(
            matches!(observed, Ok(None) | Err(_)),
            "expected stream closure: {observed:?}"
        );
    }
}

/// The state without the times its devices were last seen.
fn untimed(mut access: runtime_rpc::DirectAccessSnapshot) -> runtime_rpc::DirectAccessSnapshot {
    for device in &mut access.devices {
        device.name.clear();
        device.last_seen_ms = None;
    }
    access
}

fn identity() -> DirectIdentity {
    let (public, secret) = SigningKey::generate().unwrap();
    let identity = DirectIdentity::from_pkcs8(secret.as_bytes()).unwrap();
    assert_eq!(identity.public_key(), public.public_key());
    identity
}

fn loopback() -> SocketAddr {
    ([127, 0, 0, 1], 0).into()
}

fn declare(identity: &DirectIdentity) -> ClientDeclaration {
    ClientDeclaration {
        public_key: identity.public_key().to_vec(),
        name: "Workspace fixture".into(),
        features: vec!["canvas".into()],
    }
}

async fn local(config: &EngineConfig, identity: &DirectIdentity) -> Peer<UnixStream> {
    Peer::new(
        NegotiatedConnection::connect_client(
            connect_local(&config.runtime.socket()).await.unwrap(),
            VersionInfo::default(),
            declare(identity),
            Instant::now() + WAIT,
        )
        .await
        .unwrap(),
    )
}

async fn direct(
    address: SocketAddr,
    runtime: &DirectIdentity,
    identity: &DirectIdentity,
) -> io::Result<(DirectDialer, Peer<DirectStream>)> {
    let dialer = DirectDialer::bind(loopback(), identity, *runtime.public_key())?;
    let peer = Peer::new(
        dialer
            .connect(
                address,
                VersionInfo::default(),
                declare(identity),
                Instant::now() + WAIT,
            )
            .await?,
    );
    Ok((dialer, peer))
}

async fn relay(
    access: &DirectRuntimeAccess,
    runtime: &DirectIdentity,
    client: &DirectIdentity,
) -> (
    io::Result<Peer<RelayStream<TcpStream>>>,
    JoinHandle<io::Result<(u64, u64)>>,
) {
    let (client_stream, runtime_stream, forwarding) = relay_pair().await;
    access.attach_relay(runtime_stream).unwrap();
    let control = connect_relay(
        client_stream,
        client,
        *runtime.public_key(),
        VersionInfo::default(),
        declare(client),
        Instant::now() + WAIT,
    )
    .await
    .map(Peer::new);
    (control, forwarding)
}

async fn relay_pair() -> (TcpStream, TcpStream, JoinHandle<io::Result<(u64, u64)>>) {
    let listener = TcpListener::bind(loopback()).await.unwrap();
    let address = listener.local_addr().unwrap();
    let client_stream = TcpStream::connect(address).await.unwrap();
    let (first, _) = listener.accept().await.unwrap();
    let runtime_stream = TcpStream::connect(address).await.unwrap();
    let (second, _) = listener.accept().await.unwrap();
    let forwarding = tokio::spawn(forward_relay(first, second, std::future::pending()));
    (client_stream, runtime_stream, forwarding)
}

async fn desktop_file(session: &mut LocalReconnectSession) -> Vec<u8> {
    while !matches!(session.state(), ReconnectState::Live { .. }) {
        let progress = session.step().await.unwrap();
        assert_ne!(
            progress,
            LocalReconnectProgress::ConnectionFailed,
            "{:?}",
            session.failure()
        );
    }
    session
        .read_file(
            FilePath::Utf8("network.bin".into()),
            file::MAX_FILE_READ_BYTES,
        )
        .unwrap();
    loop {
        if let Some(file) = session.take_file_result() {
            return file.result.unwrap().bytes;
        }
        assert_ne!(
            session.step().await.unwrap(),
            LocalReconnectProgress::ConnectionFailed,
            "{:?}",
            session.failure()
        );
    }
}

#[tokio::test]
async fn desktop_network_sessions_use_pinned_control_bound_bulk_and_reachability_only_fallback() {
    timeout(Duration::from_secs(35), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("project");
        fs::create_dir(&workspace).unwrap();
        let content: Vec<_> = (0..BULK_WINDOW_BYTES + 100)
            .map(|index| (index % 251) as u8)
            .collect();
        fs::write(workspace.join("network.bin"), &content).unwrap();
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let mut runtime = config.start_local_terminals().await.unwrap();
        let host = identity();
        let device = DeviceIdentity::open(fixture.root().join("device"))
            .await
            .unwrap();
        let access = Arc::new(runtime.configure_direct(loopback(), &host).await.unwrap());
        access.approve(device.public_key()).await.unwrap();
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));
        let relay_dials = Arc::new(AtomicUsize::new(0));
        let forwarding_tasks = Arc::new(Mutex::new(Vec::new()));
        let relay_identity = identity();
        let relay_pin = *relay_identity.public_key();
        let relay_listener = Arc::new(TcpListener::bind(loopback()).await.unwrap());
        let relay_address = relay_listener.local_addr().unwrap();
        let admission = Arc::new(RelayRouteAdmission::new(
            relay_identity,
            2.try_into().unwrap(),
        ));
        let relay = {
            let access = access.clone();
            let host = host.clone();
            let device = device.tls_identity();
            let relay_dials = relay_dials.clone();
            let forwarding_tasks = forwarding_tasks.clone();
            move |deadline: Instant| {
                let access = access.clone();
                let relay_dials = relay_dials.clone();
                let forwarding_tasks = forwarding_tasks.clone();
                let host = host.clone();
                let device = device.clone();
                let admission = admission.clone();
                let listener = relay_listener.clone();
                async move {
                    let attempt = relay_dials.fetch_add(1, Ordering::Relaxed);
                    let mut route = [0; 32];
                    route[..8].copy_from_slice(&(attempt as u64).to_be_bytes());
                    admission.register(
                        route,
                        [*host.public_key(), *device.public_key()],
                        deadline,
                    )?;
                    for _ in 0..2 {
                        let admission = admission.clone();
                        let listener = listener.clone();
                        let task = tokio::spawn(async move {
                            let (stream, _) = listener.accept().await?;
                            admission.serve(stream, deadline).await
                        });
                        forwarding_tasks.lock().unwrap().push(task);
                    }
                    let (client, runtime) = tokio::try_join!(
                        open_relay_route(relay_address, relay_pin, &device, route, deadline),
                        open_relay_route(relay_address, relay_pin, &host, route, deadline),
                    )?;
                    access.attach_relay_mux(runtime)?;
                    Ok(client)
                }
            }
        };
        let make_session = |endpoint| {
            LocalReconnectSession::network(
                LocalDocumentSession::new(device.client_id().clone()),
                endpoint,
                device
                    .declaration("Desktop network fixture".into(), vec![])
                    .unwrap(),
            )
        };
        let mut direct = make_session(
            NetworkWorkspaceEndpoint::direct_with_relay(
                loopback(),
                access.local_addr(),
                *host.public_key(),
                device.tls_identity(),
                relay.clone(),
            )
            .unwrap(),
        );
        assert_eq!(desktop_file(&mut direct).await, content);
        assert_eq!(relay_dials.load(Ordering::Relaxed), 0);
        drop(direct);

        let stranger = identity();
        let mut wrong_pin = make_session(
            NetworkWorkspaceEndpoint::direct_with_relay(
                loopback(),
                access.local_addr(),
                *stranger.public_key(),
                device.tls_identity(),
                relay.clone(),
            )
            .unwrap(),
        );
        assert_eq!(
            wrong_pin.step().await.unwrap(),
            LocalReconnectProgress::AttemptStarted
        );
        assert_eq!(
            wrong_pin.step().await.unwrap(),
            LocalReconnectProgress::ConnectionFailed
        );
        assert!(matches!(wrong_pin.state(), ReconnectState::Blocked { .. }));
        assert_eq!(relay_dials.load(Ordering::Relaxed), 0);

        let silent_udp = UdpSocket::bind(loopback()).await.unwrap();
        let mut fallback = make_session(
            NetworkWorkspaceEndpoint::direct_with_relay(
                loopback(),
                silent_udp.local_addr().unwrap(),
                *host.public_key(),
                device.tls_identity(),
                relay,
            )
            .unwrap(),
        );
        assert_eq!(desktop_file(&mut fallback).await, content);
        assert_eq!(relay_dials.load(Ordering::Relaxed), 1);
        fallback.retry().unwrap();
        assert_eq!(desktop_file(&mut fallback).await, content);
        assert_eq!(relay_dials.load(Ordering::Relaxed), 2);
        drop(fallback);
        let forwarding = std::mem::take(&mut *forwarding_tasks.lock().unwrap());
        for task in forwarding {
            let _ = task.await.unwrap();
        }
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .unwrap();
}

async fn multiplexed_relay(
    access: &DirectRuntimeAccess,
    runtime: &DirectIdentity,
    client: &DirectIdentity,
) -> (
    relay_mux::Connection,
    Peer<relay_mux::Substream>,
    JoinHandle<io::Result<(u64, u64)>>,
) {
    let (client_stream, runtime_stream, forwarding) = relay_pair().await;
    access.attach_relay_mux(runtime_stream).unwrap();
    let (connection, control) = connect_relay_mux(
        client_stream,
        client,
        *runtime.public_key(),
        VersionInfo::default(),
        declare(client),
        Instant::now() + WAIT,
    )
    .await
    .unwrap();
    (connection, Peer::new(control), forwarding)
}

#[tokio::test]
async fn relay_workspace_rpc_uses_live_network_grants_and_preserves_local_service() {
    use tokio::io::AsyncReadExt;

    timeout(Duration::from_secs(30), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("project");
        fs::create_dir(&workspace).unwrap();
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let mut runtime = config.start_local_terminals().await.unwrap();
        let host = identity();
        let device = identity();
        let other = identity();
        let local_only = identity();
        let access = runtime.configure_direct(loopback(), &host).await.unwrap();
        assert!(access.approve(device.public_key()).await.unwrap());
        assert!(access.approve(other.public_key()).await.unwrap());
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));

        let (control, forwarding) = relay(&access, &host, &device).await;
        let mut control = control.unwrap();
        assert_eq!(
            control
                .call::<runtime_rpc::StopReadiness>(&())
                .await
                .clients,
            1
        );
        assert!(!control.call::<trust::Snapshot>(&()).await.trusted);
        let snapshot = control.snapshot().await;
        let mut local = local(&config, &local_only).await;
        assert_eq!(local.snapshot().await, snapshot);
        let (denied, unapproved) = relay(&access, &host, &local_only).await;
        assert!(denied.is_err());
        let _ = unapproved.await.unwrap();

        let panel = PanelId::new("relay-panel").unwrap();
        let mutation = DocumentMutation {
            epoch: snapshot.epoch,
            base_sequence: snapshot.sequence,
            key: OperationKey {
                client: ClientId::new("relay-fixture").unwrap(),
                counter: 1,
            },
            batch: Batch {
                operations: vec![Operation::CreatePanel {
                    id: panel.clone(),
                    panel: Panel {
                        kind: PanelKind::Terminal,
                        title: "Created through the relay".into(),
                        canvas: None,
                        worktree: None,
                        fields: Default::default(),
                    },
                    target: PlacementTarget::Window {
                        window: WindowId::main(),
                        stack: DockId::new("relay-stack").unwrap(),
                    },
                }],
                discard: Default::default(),
            },
        };
        assert!(matches!(
            control.call::<document::Apply>(&mutation).await,
            document::DocumentRpcResult::Value(ack) if ack.sequence == 1
        ));
        assert!(matches!(
            control.call::<document::Flush>(&()).await,
            document::DocumentRpcResult::Value(1)
        ));
        let updated = local.snapshot().await;
        assert_eq!(
            updated.document.panels[&panel].title,
            "Created through the relay"
        );
        let (_direct_dialer, mut direct_peer) =
            direct(access.local_addr(), &host, &device).await.unwrap();
        assert_eq!(direct_peer.snapshot().await, updated);
        let (other_control, other_forwarding) = relay(&access, &host, &other).await;
        let mut other_control = other_control.unwrap();
        assert_eq!(other_control.snapshot().await, updated);

        let trust = control.call::<trust::Snapshot>(&()).await;
        control
            .send::<trust::Poll>(&trust::TrustPoll {
                after: Some(trust.cursor),
            })
            .await
            .unwrap();
        assert!(access.revoke(device.public_key()).await.unwrap());
        control.closed().await;
        direct_peer.closed().await;
        drop(control);
        forwarding.await.unwrap().unwrap();
        let (denied, revoked) = relay(&access, &host, &device).await;
        assert!(denied.is_err());
        let _ = revoked.await.unwrap();
        assert_eq!(local.snapshot().await, updated);
        assert_eq!(other_control.snapshot().await, updated);
        assert!(access.approve(device.public_key()).await.unwrap());
        let (reopened, reopened_forwarding) = relay(&access, &host, &device).await;
        let mut reopened = reopened.unwrap();
        assert_eq!(reopened.snapshot().await, updated);

        // Keep both transport services and an unopened relay leg live during
        // one runtime-wide shutdown.
        let (_direct_dialer, mut reopened_direct) =
            direct(access.local_addr(), &host, &device).await.unwrap();
        assert_eq!(reopened_direct.snapshot().await, updated);
        let (mut pending_client, pending_runtime, pending_forwarding) = relay_pair().await;
        access.attach_relay(pending_runtime).unwrap();

        stop.send(()).unwrap();
        tokio::join!(
            reopened.closed(),
            other_control.closed(),
            reopened_direct.closed(),
            local.closed(),
        );
        assert_eq!(pending_client.read(&mut [0]).await.unwrap(), 0);
        drop((reopened, other_control, pending_client));
        reopened_forwarding.await.unwrap().unwrap();
        other_forwarding.await.unwrap().unwrap();
        pending_forwarding.await.unwrap().unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .unwrap();
}

async fn resource(
    connection: &DirectConnection,
    handle: &BulkHandle,
) -> NegotiatedConnection<DirectStream> {
    connection
        .connect_bulk(handle.clone(), Instant::now() + WAIT)
        .await
        .unwrap()
}

async fn no_resource<S: AsyncRead + AsyncWrite + Unpin>(connection: NegotiatedConnection<S>) {
    let (mut reader, _writer) = connection.into_parts();
    let result = timeout(WAIT, reader.next_frame()).await.unwrap();
    assert!(
        matches!(result, Ok(None) | Err(_)),
        "unexpected resource: {result:?}"
    );
}

async fn relay_resource(
    connection: &mut relay_mux::Connection,
    client: ClientDeclaration,
    handle: &BulkHandle,
) -> NegotiatedConnection<relay_mux::Substream> {
    connect_relay_bulk(
        connection,
        VersionInfo::default(),
        client,
        handle.clone(),
        Instant::now() + WAIT,
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn multiplexed_relay_resources_share_live_control_and_require_the_issuing_session() {
    timeout(Duration::from_secs(30), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("project");
        fs::create_dir(&workspace).unwrap();
        let content: Vec<u8> = (0..BULK_WINDOW_BYTES + 100)
            .map(|index| (index % 251) as u8)
            .collect();
        fs::write(workspace.join("large.bin"), &content).unwrap();
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let mut runtime = config.start_local_terminals().await.unwrap();
        let host = identity();
        let device = identity();
        let access = runtime.configure_direct(loopback(), &host).await.unwrap();
        access.approve(device.public_key()).await.unwrap();
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));
        let mut local = local(&config, &device).await;
        let (mut owner, mut control, forwarding) = multiplexed_relay(&access, &host, &device).await;
        let (mut other, mut other_control, other_forwarding) =
            multiplexed_relay(&access, &host, &device).await;
        let request = FileReadRequest {
            read: 1,
            path: FilePath::Utf8("large.bin".into()),
            max_bytes: content.len() as u32,
            observed: None,
        };
        let first = control.call::<file::Read>(&request).await;
        no_resource(relay_resource(&mut other, declare(&device), &first).await).await;
        let mut forged = declare(&device);
        forged.name = "Another declaration under the same key".into();
        no_resource(relay_resource(&mut owner, forged, &first).await).await;
        let (mut paused, _writer) = relay_resource(&mut owner, declare(&device), &first)
            .await
            .into_parts();
        assert_eq!(
            paused.next_frame().await.unwrap(),
            Some(Frame::Control(Message::Bulk {
                control: BulkControl::Offer {
                    descriptor: first.descriptor.clone()
                },
            })),
        );

        let snapshot = control.snapshot().await;
        assert_eq!(other_control.snapshot().await, snapshot);
        let upload = serde_json::to_vec(&DocumentMutation {
            epoch: snapshot.epoch,
            base_sequence: snapshot.sequence,
            key: OperationKey {
                client: ClientId::new("relay-bulk-fixture").unwrap(),
                counter: 1,
            },
            batch: Batch {
                operations: vec![Operation::CreatePanel {
                    id: PanelId::new("relay-upload").unwrap(),
                    panel: Panel {
                        kind: PanelKind::Terminal,
                        title: "Created from relay bulk".into(),
                        canvas: None,
                        worktree: None,
                        fields: Default::default(),
                    },
                    target: PlacementTarget::Window {
                        window: WindowId::main(),
                        stack: DockId::new("relay-stack").unwrap(),
                    },
                }],
                discard: Default::default(),
            },
        })
        .unwrap();
        let document::DocumentRpcResult::Value(upload_handle) = control
            .call::<document::PrepareUpload>(&document::DocumentUploadRequest {
                upload: 1,
                length: upload.len() as u64,
                sha256: Sha256::digest(&upload).into(),
            })
            .await
        else {
            panic!("relay control should prepare an upload");
        };
        let limits = BulkTransferLimits {
            max_bytes: upload.len() as u64,
            idle_timeout: WAIT,
        };
        let (reader, writer) = relay_resource(&mut owner, declare(&device), &upload_handle)
            .await
            .into_parts();
        let sent = BulkChannel::from_parts(reader, writer)
            .unwrap()
            .send(
                upload.as_slice(),
                upload_handle.descriptor.clone(),
                limits,
                std::future::pending(),
            )
            .await
            .unwrap();
        assert_eq!(sent, upload.len() as u64);
        assert!(matches!(
            control.call::<document::ApplyUpload>(&upload_handle).await,
            document::DocumentRpcResult::Value(ack) if ack.sequence == 1
        ));

        assert!(access.revoke(device.public_key()).await.unwrap());
        assert!(matches!(
            timeout(WAIT, paused.next_frame()).await.unwrap(),
            Ok(None) | Err(_)
        ));
        control.closed().await;
        other_control.closed().await;
        drop((owner, other, control, other_control));
        let _ = forwarding.await.unwrap();
        let _ = other_forwarding.await.unwrap();
        // The same device's local connection ends with its removal too.
        local.closed().await;

        assert!(access.approve(device.public_key()).await.unwrap());
        let (mut owner, mut control, forwarding) = multiplexed_relay(&access, &host, &device).await;
        no_resource(relay_resource(&mut owner, declare(&device), &first).await).await;
        let handle = control.call::<file::Read>(&request).await;
        let (reader, writer) = relay_resource(&mut owner, declare(&device), &handle)
            .await
            .into_parts();
        let limits = BulkTransferLimits {
            max_bytes: content.len() as u64,
            idle_timeout: WAIT,
        };
        let actual = BulkChannel::from_parts(reader, writer)
            .unwrap()
            .receive(
                Vec::new(),
                handle.descriptor,
                limits,
                std::future::pending(),
            )
            .await
            .unwrap();
        assert_eq!(actual, content);
        assert_eq!(control.snapshot().await.sequence, 1);
        stop.send(()).unwrap();
        control.closed().await;
        drop((owner, control));
        let _ = forwarding.await.unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn direct_resource_streams_bind_to_control_and_run_independently_until_revoked() {
    timeout(Duration::from_secs(30), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("project");
        fs::create_dir(&workspace).unwrap();
        let content: Vec<u8> = (0..BULK_WINDOW_BYTES + 100)
            .map(|index| (index % 251) as u8)
            .collect();
        fs::write(workspace.join("large.bin"), &content).unwrap();
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let mut runtime = config.start_local_terminals().await.unwrap();
        let host = identity();
        let device = identity();
        let access = runtime.configure_direct(loopback(), &host).await.unwrap();
        access.approve(device.public_key()).await.unwrap();
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));

        let dialer = DirectDialer::bind(loopback(), &device, *host.public_key()).unwrap();
        let connect = || {
            dialer.connect_session(
                access.local_addr(),
                VersionInfo::default(),
                declare(&device),
                Instant::now() + WAIT,
            )
        };
        let (owner, control) = connect().await.unwrap();
        let mut control = Peer::new(control);
        let (other, other_control) = connect().await.unwrap();
        let mut other_control = Peer::new(other_control);
        let mut local_control = local(&config, &device).await;
        let read = |id| FileReadRequest {
            read: id,
            path: FilePath::Utf8("large.bin".into()),
            max_bytes: content.len() as u32,
            observed: None,
        };
        let first = control.call::<file::Read>(&read(1)).await;
        let local_handle = local_control.call::<file::Read>(&read(1)).await;
        no_resource(resource(&other, &first).await).await;
        no_resource(resource(&owner, &local_handle).await).await;
        no_resource(
            NegotiatedConnection::connect_bulk(
                connect_local(&config.runtime.socket()).await.unwrap(),
                VersionInfo::default(),
                declare(&device),
                first.clone(),
                Instant::now() + WAIT,
            )
            .await
            .unwrap(),
        )
        .await;

        let (mut paused, mut credit) = resource(&owner, &first).await.into_parts();
        assert_eq!(
            timeout(WAIT, paused.next_frame()).await.unwrap().unwrap(),
            Some(Frame::Control(Message::Bulk {
                control: BulkControl::Offer {
                    descriptor: first.descriptor.clone()
                },
            })),
        );
        credit
            .enqueue(&Frame::Control(Message::Bulk {
                control: BulkControl::Ready {
                    id: first.descriptor.id,
                    window_bytes: 1,
                },
            }))
            .unwrap();
        credit.flush().await.unwrap();
        assert!(matches!(
            timeout(WAIT, paused.next_frame()).await.unwrap().unwrap(),
            Some(Frame::Binary(_))
        ));
        let snapshot = control.snapshot().await;
        assert_eq!(snapshot, other_control.snapshot().await);
        let upload = serde_json::to_vec(&DocumentMutation {
            epoch: snapshot.epoch,
            base_sequence: snapshot.sequence,
            key: OperationKey {
                client: ClientId::new("direct-fixture").unwrap(),
                counter: 1,
            },
            batch: Batch {
                operations: vec![Operation::CreatePanel {
                    id: PanelId::new("uploaded").unwrap(),
                    panel: Panel {
                        kind: PanelKind::Terminal,
                        title: "Created from an uploaded mutation".into(),
                        canvas: None,
                        worktree: None,
                        fields: Default::default(),
                    },
                    target: PlacementTarget::Window {
                        window: WindowId::main(),
                        stack: DockId::new("direct-stack").unwrap(),
                    },
                }],
                discard: Default::default(),
            },
        })
        .unwrap();
        let document::DocumentRpcResult::Value(upload_handle) = control
            .call::<document::PrepareUpload>(&document::DocumentUploadRequest {
                upload: 1,
                length: upload.len() as u64,
                sha256: Sha256::digest(&upload).into(),
            })
            .await
        else {
            panic!("admitted control should be able to prepare an upload");
        };
        let (reader, writer) = resource(&owner, &upload_handle).await.into_parts();
        let sent = BulkChannel::from_parts(reader, writer)
            .unwrap()
            .send(
                upload.as_slice(),
                upload_handle.descriptor.clone(),
                BulkTransferLimits {
                    max_bytes: upload.len() as u64,
                    idle_timeout: WAIT,
                },
                std::future::pending(),
            )
            .await
            .unwrap();
        assert_eq!(sent, upload.len() as u64);
        let applied = control.call::<document::ApplyUpload>(&upload_handle).await;
        assert!(
            matches!(&applied, document::DocumentRpcResult::Value(ack) if ack.sequence == 1),
            "uploaded mutation was not applied: {applied:?}"
        );
        assert_eq!(other_control.snapshot().await.sequence, 1);
        assert!(access.revoke(device.public_key()).await.unwrap());
        assert!(matches!(
            timeout(WAIT, paused.next_frame()).await.unwrap(),
            Ok(None) | Err(_)
        ));
        control.closed().await;
        other_control.closed().await;
        // The same device's local connection ends with its removal too.
        local_control.closed().await;

        assert!(access.approve(device.public_key()).await.unwrap());
        let (owner, control) = connect().await.unwrap();
        let mut control = Peer::new(control);
        no_resource(resource(&owner, &first).await).await;
        let parent = FilePath::Utf8(".".into());
        let page = control
            .call::<file::List>(&file::FileListRequest {
                listing: 1,
                path: parent.clone(),
                after: None,
            })
            .await;
        let entry = page
            .entries
            .iter()
            .find(|entry| {
                entry.name == FilePath::UnixBytes(b"large.bin".to_vec())
                    && entry.kind == file::FileEntryKind::File
            })
            .expect("the new Direct control observed the fixture file");
        let download = control
            .call::<file::Read>(&FileReadRequest {
                path: parent.join_name(&entry.name).unwrap(),
                observed: Some(file::FileSourcePage {
                    listing: page.listing,
                    page: page.page,
                }),
                ..read(1)
            })
            .await;
        let (reader, writer) = resource(&owner, &download).await.into_parts();
        let actual = BulkChannel::from_parts(reader, writer)
            .unwrap()
            .receive(
                Vec::new(),
                download.descriptor,
                BulkTransferLimits {
                    max_bytes: content.len() as u64,
                    idle_timeout: WAIT,
                },
                std::future::pending(),
            )
            .await
            .unwrap();
        assert_eq!(actual, content);
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn direct_workspace_rpc_shares_document_and_revocation_leaves_other_devices_live() {
    timeout(Duration::from_secs(30), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("project");
        fs::create_dir(&workspace).unwrap();
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let mut runtime = config.start_local_terminals().await.unwrap();
        let host = identity();
        let first = identity();
        let second = identity();
        let local_only = identity();
        let access = runtime.configure_direct(loopback(), &host).await.unwrap();
        assert!(matches!(runtime.configure_direct(loopback(), &host).await, Err(error) if error.kind() == io::ErrorKind::AlreadyExists));
        assert!(access.approve(first.public_key()).await.unwrap());
        assert!(!access.approve(first.public_key()).await.unwrap());
        let address = access.local_addr();
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));

        // Even a durable OS-user registration cannot confer direct access.
        let mut unpaired = local(&config, &local_only).await;
        let local_snapshot = unpaired.snapshot().await;
        assert!(direct(address, &host, &local_only).await.is_err());
        let mut same_device_local = local(&config, &first).await;
        assert_eq!(same_device_local.snapshot().await.epoch, local_snapshot.epoch);

        let (_first_dialer, mut first_peer) = direct(address, &host, &first).await.unwrap();
        assert!(direct(address, &host, &second).await.is_err());
        assert!(access.approve(second.public_key()).await.unwrap());
        let (_second_dialer, mut second_peer) = direct(address, &host, &second).await.unwrap();
        let snapshot = first_peer.snapshot().await;
        assert_eq!(snapshot, local_snapshot);
        let panel = PanelId::new("direct-terminal").unwrap();
        let change = DocumentMutation {
            epoch: snapshot.epoch.clone(),
            base_sequence: snapshot.sequence,
            key: OperationKey { client: ClientId::new("direct-fixture").unwrap(), counter: 1 },
            batch: Batch {
                operations: vec![Operation::CreatePanel {
                    id: panel.clone(),
                    panel: Panel {
                        kind: PanelKind::Terminal,
                        title: "Created over QUIC".into(),
                        canvas: None,
                        worktree: None,
                        fields: Default::default(),
                    },
                    target: PlacementTarget::Window {
                        window: WindowId::main(),
                        stack: DockId::new("direct-stack").unwrap(),
                    },
                }],
                discard: Default::default(),
            },
        };
        assert!(matches!(first_peer.call::<document::Apply>(&change).await, document::DocumentRpcResult::Value(_)));
        assert!(matches!(first_peer.call::<document::Flush>(&()).await, document::DocumentRpcResult::Value(1)));
        let changed = second_peer.snapshot().await;
        assert_eq!(changed.document.panels[&panel].title, "Created over QUIC");
        assert_eq!(changed, same_device_local.snapshot().await);

        let trust = first_peer.call::<trust::Snapshot>(&()).await;
        assert_eq!(trust.cursor.epoch, snapshot.epoch);
        assert!(!trust.trusted, "device approval does not grant project execution trust");
        first_peer.send::<trust::Poll>(&trust::TrustPoll { after: Some(trust.cursor) }).await.unwrap();
        assert!(access.revoke(first.public_key()).await.unwrap());
        assert!(!access.revoke(first.public_key()).await.unwrap());
        first_peer.closed().await;
        assert!(direct(address, &host, &first).await.is_err());

        // Its local connection ends too, and its record goes. As a user of the
        // machine it comes back when it connects again.
        same_device_local.closed().await;
        assert_eq!(changed, second_peer.snapshot().await);
        assert_eq!(changed, unpaired.snapshot().await);
        let devices: serde_json::Value = serde_json::from_slice(
            &fs::read(config.runtime.directory().join("devices.json")).unwrap(),
        ).unwrap();
        assert!(devices["devices"][device_id(first.public_key())].is_null());
        assert!(devices["devices"][device_id(second.public_key())].is_object());
        let mut same_device_local = local(&config, &first).await;
        assert_eq!(changed, same_device_local.snapshot().await);
        assert!(direct(address, &host, &first).await.is_err());

        stop.send(()).unwrap();
        second_peer.closed().await;
        same_device_local.closed().await;
        serving.await.unwrap().unwrap();
        assert!(matches!(access.approve(first.public_key()).await, Err(error) if error.kind() == io::ErrorKind::BrokenPipe));

        let mut restarted = config.start_local_terminals().await.unwrap();
        let unrelated_host = identity();
        assert!(matches!(restarted.configure_direct(loopback(), &unrelated_host).await, Err(error) if error.kind() == io::ErrorKind::InvalidData));
        let restarted_access = restarted.configure_direct(loopback(), &host).await.unwrap();
        let address = restarted_access.local_addr();
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(restarted.serve(async { stopped.await.unwrap() }));

        let (_dialer, mut retained) = direct(address, &host, &second).await.unwrap();
        let resumed = retained.snapshot().await;
        assert_ne!(resumed.epoch, changed.epoch);
        assert_eq!(resumed.document.panels[&panel].title, "Created over QUIC");
        assert!(direct(address, &host, &first).await.is_err());
        assert!(direct(address, &host, &local_only).await.is_err());
        assert_eq!(local(&config, &first).await.snapshot().await, resumed);
        assert!(matches!(access.revoke(second.public_key()).await, Err(error) if error.kind() == io::ErrorKind::BrokenPipe));

        // Approval is an explicit administrative act, even after restart.
        assert!(restarted_access.approve(first.public_key()).await.unwrap());
        let (_dialer, mut reapproved) = direct(address, &host, &first).await.unwrap();
        assert_eq!(reapproved.snapshot().await, resumed);
        let path = config.runtime.directory().join("direct-devices.json");
        let record = fs::read(&path).unwrap();
        fs::write(&path, b"damaged registry").unwrap();
        assert!(restarted_access.revoke(first.public_key()).await.is_err());
        retained.closed().await;
        reapproved.closed().await;
        assert_eq!(fs::read(&path).unwrap(), b"damaged registry");
        assert_eq!(local(&config, &first).await.snapshot().await, resumed);
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();

        let mut damaged = config.start_local_terminals().await.unwrap();
        assert!(damaged.configure_direct(loopback(), &host).await.is_err());
        assert_eq!(fs::read(&path).unwrap(), b"damaged registry");
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(damaged.serve(async { stopped.await.unwrap() }));
        assert_eq!(local(&config, &first).await.snapshot().await.document.panels[&panel].title, "Created over QUIC");
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();

        let other_workspace = fixture.root().join("other");
        fs::create_dir(&other_workspace).unwrap();
        let other = EngineConfig::new(&other_workspace, &fixture.root().join("d")).unwrap();
        let mut other_runtime = other.start_local_terminals().await.unwrap();
        let copied = other.runtime.directory().join("direct-devices.json");
        fs::write(&copied, &record).unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&copied, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(matches!(other_runtime.configure_direct(loopback(), &host).await, Err(error) if error.kind() == io::ErrorKind::InvalidData));
        assert_eq!(fs::read(&copied).unwrap(), record);
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(other_runtime.serve(async { stopped.await.unwrap() }));
        assert!(local(&other, &first).await.snapshot().await.document.panels.is_empty());
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    }).await.unwrap();
}

#[tokio::test]
async fn direct_invitation_binds_the_key_that_proves_the_secret_on_the_current_connection() {
    timeout(Duration::from_secs(40), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("project");
        fs::create_dir(&workspace).unwrap();
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let mut runtime = config.start_local_terminals().await.unwrap();
        let host = identity();
        let invited = identity();
        let stranger = identity();
        let access = runtime.configure_direct(loopback(), &host).await.unwrap();
        std::thread::scope(|scope| {
            let outside_runtime = scope.spawn(|| access.invite());
            assert!(outside_runtime.join().unwrap().is_err());
        });
        let invite = access.invite().unwrap();
        assert_ne!(invite.address, access.local_addr());
        assert_eq!(invite.runtime_key, *host.public_key());
        assert!(matches!(access.invite(), Err(error) if error.kind() == io::ErrorKind::WouldBlock));
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));

        let deadline = || Instant::now() + WAIT;
        let prove = |binding: &[u8; 32]| hmac_sha256(&invite.secret, binding);
        // A wrong code is refused and consumes nothing.
        let guesser = DirectDialer::bind(loopback(), &stranger, invite.runtime_key).unwrap();
        assert!(
            guesser
                .pair(
                    invite.address,
                    |binding| hmac_sha256(&[9; 32], binding),
                    deadline()
                )
                .await
                .is_err()
        );
        let wrong_runtime =
            DirectDialer::bind(loopback(), &invited, *stranger.public_key()).unwrap();
        assert!(
            wrong_runtime
                .pair(invite.address, prove, deadline())
                .await
                .is_err()
        );
        let recipient = DirectDialer::bind(loopback(), &invited, invite.runtime_key).unwrap();
        let mut replay = None;
        assert!(
            recipient
                .pair(
                    invite.address,
                    |binding| {
                        replay = Some(prove(binding));
                        [0; 32]
                    },
                    deadline()
                )
                .await
                .is_err()
        );
        assert!(
            recipient
                .pair(invite.address, |_| replay.unwrap(), deadline())
                .await
                .is_err()
        );
        assert!(direct(invite.address, &host, &invited).await.is_err());
        assert!(direct(access.local_addr(), &host, &invited).await.is_err());
        assert!(
            !config
                .runtime
                .directory()
                .join("direct-devices.json")
                .exists()
        );

        let other_workspace = fixture.root().join("other");
        fs::create_dir(&other_workspace).unwrap();
        let other_config = EngineConfig::new(&other_workspace, &fixture.root().join("d")).unwrap();
        let mut other = other_config.start_local_terminals().await.unwrap();
        let other_access = other.configure_direct(loopback(), &host).await.unwrap();
        let other_invite = other_access.invite().unwrap();
        assert!(
            recipient
                .pair(other_invite.address, prove, deadline())
                .await
                .is_err()
        );
        assert!(
            !other_config
                .runtime
                .directory()
                .join("direct-devices.json")
                .exists()
        );
        other.serve(async {}).await.unwrap();

        recipient
            .pair(invite.address, prove, deadline())
            .await
            .unwrap();
        // The grant binds only the key that redeemed the code.
        assert!(direct(access.local_addr(), &host, &stranger).await.is_err());
        let (_dialer, mut paired) = direct(access.local_addr(), &host, &invited).await.unwrap();
        assert_eq!(
            paired
                .call::<runtime_rpc::WorkspaceLocation>(&())
                .await
                .as_deref(),
            config.runtime.workspace().to_str()
        );
        assert_eq!(
            paired.snapshot().await,
            local(&config, &host).await.snapshot().await
        );
        // The code works once, for any device.
        assert!(
            recipient
                .pair(
                    invite.address,
                    prove,
                    Instant::now() + Duration::from_millis(300)
                )
                .await
                .is_err()
        );
        let dialer = DirectDialer::bind(loopback(), &stranger, invite.runtime_key).unwrap();
        assert!(
            dialer
                .pair(
                    invite.address,
                    prove,
                    Instant::now() + Duration::from_millis(300)
                )
                .await
                .is_err()
        );
        assert!(direct(access.local_addr(), &host, &stranger).await.is_err());

        // An approved device cannot spend a fresh local invitation.
        let unspent = access.invite().unwrap();
        assert!(
            recipient
                .pair(
                    unspent.address,
                    |binding| hmac_sha256(&unspent.secret, binding),
                    Instant::now() + Duration::from_millis(300)
                )
                .await
                .is_err()
        );
        assert!(matches!(access.invite(), Err(error) if error.kind() == io::ErrorKind::WouldBlock));

        stop.send(()).unwrap();
        paired.closed().await;
        serving.await.unwrap().unwrap();
        let mut restarted = config.start_local_terminals().await.unwrap();
        let restarted_access = restarted.configure_direct(loopback(), &host).await.unwrap();
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(restarted.serve(async { stopped.await.unwrap() }));
        let (_dialer, mut retained) = direct(restarted_access.local_addr(), &host, &invited)
            .await
            .unwrap();
        assert!(retained.snapshot().await.document.panels.is_empty());
        assert!(
            direct(restarted_access.local_addr(), &host, &stranger)
                .await
                .is_err()
        );

        let uncommitted = restarted_access.invite().unwrap();
        let registry = config.runtime.directory().join("direct-devices.json");
        fs::write(&registry, b"damaged registry").unwrap();
        assert!(
            dialer
                .pair(
                    uncommitted.address,
                    |binding| hmac_sha256(&uncommitted.secret, binding),
                    deadline()
                )
                .await
                .is_err()
        );
        retained.closed().await;
        assert_eq!(fs::read(registry).unwrap(), b"damaged registry");
        assert!(
            local(&config, &host)
                .await
                .snapshot()
                .await
                .document
                .panels
                .is_empty()
        );
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn an_expired_invitation_admits_nobody_after_a_replacement_opens() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let workspace = fixture.root().join("project");
    fs::create_dir(&workspace).unwrap();
    let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
    let mut runtime = config.start_local_terminals().await.unwrap();
    let host = identity();
    let expired = identity();
    let access = runtime.configure_direct(loopback(), &host).await.unwrap();
    tokio::time::pause();
    let invite = access.invite().unwrap();
    tokio::time::advance(invite.expires_at - Instant::now()).await;
    tokio::task::yield_now().await;
    let _replacement = access.invite().unwrap();
    tokio::time::resume();
    let dialer = DirectDialer::bind(loopback(), &expired, invite.runtime_key).unwrap();
    assert!(
        dialer
            .pair(
                invite.address,
                |binding| hmac_sha256(&invite.secret, binding),
                Instant::now() + Duration::from_millis(300),
            )
            .await
            .is_err()
    );
    assert!(
        !config
            .runtime
            .directory()
            .join("direct-devices.json")
            .exists()
    );
    runtime.serve(async {}).await.unwrap();
}
