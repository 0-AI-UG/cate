use super::*;
use crate::{Admission, Frame, FrameReader, FrameWriter, RpcRequest, RpcService, RpcSession};
use cate_foundation::SigningKey;
use cate_protocol::{Compatibility, Message, MethodScope, MethodSpec, Reply};
use serde_json::Value;
use std::{
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    time::Duration,
};

fn identity() -> DirectIdentity {
    let (key, secret) = SigningKey::generate().unwrap();
    let identity = DirectIdentity::from_pkcs8(secret.as_bytes()).unwrap();
    assert_eq!(identity.public_key(), key.public_key());
    identity
}

#[tokio::test]
async fn direct_source_filter_gates_workspace_and_pairing_before_tls() {
    let runtime = identity();
    let client = identity();
    let allowed = Arc::new(AtomicBool::new(false));
    let dialer = DirectDialer::bind(loopback(), &client, *runtime.public_key()).unwrap();
    let source = dialer.endpoint.local_addr().unwrap();
    let listener = DirectListener::bind_filtered(loopback(), &runtime, &[*client.public_key()], {
        let allowed = allowed.clone();
        move |remote| remote == source && allowed.load(Ordering::Relaxed)
    })
    .unwrap();
    let address = listener.local_addr().unwrap();
    let until = deadline();
    let (server, peer) = tokio::join!(
        listener.accept(VersionInfo::default(), until),
        dialer.connect(address, VersionInfo::default(), declaration(&client), until),
    );
    assert_eq!(
        server.err().unwrap().kind(),
        io::ErrorKind::PermissionDenied
    );
    assert!(peer.is_err());

    let mut pairing = listener.pairing_listener(client.public_key()).unwrap();
    let address = pairing.local_addr().unwrap();
    let until = deadline();
    let prove = |_: &[u8; 32]| -> [u8; 32] { panic!("rejected source passed pairing TLS") };
    let (server, peer) = tokio::join!(pairing.accept(until), dialer.pair(address, prove, until));
    assert_eq!(
        server.err().unwrap().kind(),
        io::ErrorKind::PermissionDenied
    );
    assert!(peer.is_err());
    drop(pairing);

    allowed.store(true, Ordering::Relaxed);
    listener
        .set_approved_clients(&[*client.public_key()])
        .unwrap();
    let until = deadline();
    let (server, peer) = tokio::join!(
        listener.accept(VersionInfo::default(), until),
        dialer.connect(
            listener.local_addr().unwrap(),
            VersionInfo::default(),
            declaration(&client),
            until
        ),
    );
    assert!(server.is_ok() && peer.is_ok());
}

fn loopback() -> SocketAddr {
    ([127, 0, 0, 1], 0).into()
}

fn declaration(client: &DirectIdentity) -> ClientDeclaration {
    ClientDeclaration {
        public_key: client.public_key().to_vec(),
        name: "Direct fixture".into(),
        features: vec!["canvas".into()],
    }
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(5)
}

#[derive(Default)]
struct FixtureWorkspace(AtomicUsize);

impl RpcService for FixtureWorkspace {
    fn methods(&self) -> &'static [MethodSpec] {
        &[MethodSpec {
            name: "workspace.fixture",
            scope: MethodScope::Workspace,
            timeout_ms: 1000,
        }]
    }

    async fn call(&self, request: RpcRequest) -> Reply {
        self.0.fetch_add(1, Ordering::Relaxed);
        Reply::Ok(request.params)
    }
}

#[tokio::test]
async fn pinned_peers_use_workspace_rpc_and_duplicate_request_ids_close_the_stream() {
    let runtime = identity();
    let client = identity();
    let listener = DirectListener::bind(loopback(), &runtime, &[*client.public_key()]).unwrap();
    let dialer = DirectDialer::bind(loopback(), &client, *runtime.public_key()).unwrap();
    let declaration = declaration(&client);
    let until = deadline();
    let (server, client) = tokio::join!(
        listener.accept(VersionInfo::default(), until),
        dialer.connect(
            listener.local_addr().unwrap(),
            VersionInfo::default(),
            declaration.clone(),
            until
        ),
    );
    let server = server.unwrap();
    let client = client.unwrap();
    assert_eq!(server.peer_client(), Some(&declaration));
    assert_eq!(server.compatibility(), Compatibility::Compatible);
    assert_eq!(client.compatibility(), Compatibility::Compatible);

    let workspace = Arc::new(FixtureWorkspace::default());
    let server =
        RpcSession::new(server, Admission::WorkspaceClient, Arc::clone(&workspace)).unwrap();
    let server = tokio::spawn(server.serve());
    let (mut reader, mut writer) = client.into_parts();
    // This exceeds the QUIC stream window, so the whole frame requires flow control.
    let params = Value::String("x".repeat(STREAM_WINDOW as usize + 1024));
    let request = Frame::Control(Message::Request {
        id: 1,
        method: "workspace.fixture".into(),
        params: params.clone(),
    });
    writer.enqueue(&request).unwrap();
    writer.flush().await.unwrap();
    let reply = timeout_at(until, reader.next_frame())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        reply,
        Some(Frame::Control(Message::Response {
            id: 1,
            reply: Reply::Ok(params)
        }))
    );
    writer.enqueue(&request).unwrap();
    writer.flush().await.unwrap();
    assert_eq!(
        timeout_at(until, server)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidData
    );
    assert_eq!(workspace.0.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn wrong_runtime_and_unpaired_device_fail_tls() {
    let runtime = identity();
    let client = identity();
    let stranger = identity();
    let listener = DirectListener::bind(loopback(), &runtime, &[*client.public_key()]).unwrap();
    let address = listener.local_addr().unwrap();
    for (local, expected) in [
        (&client, stranger.public_key()),
        (&stranger, runtime.public_key()),
    ] {
        let dialer = DirectDialer::bind(loopback(), local, *expected).unwrap();
        let until = deadline();
        let (server, client) = tokio::join!(
            listener.accept(VersionInfo::default(), until),
            dialer.connect(address, VersionInfo::default(), declaration(local), until),
        );
        assert!(server.is_err());
        assert!(client.is_err());
    }
}

#[tokio::test]
async fn discovered_endpoints_require_the_runtime_pin_and_preserve_caller_errors() {
    let runtime = identity();
    let client = identity();
    let spoof = identity();
    let dialer = DirectDialer::bind(loopback(), &client, *runtime.public_key()).unwrap();
    let probe = |address, client, probe_deadline, until| {
        dialer.probe_discovered_session(
            address,
            VersionInfo::default(),
            client,
            probe_deadline,
            until,
        )
    };
    let spoofed = DirectListener::bind(loopback(), &spoof, &[*client.public_key()]).unwrap();
    let spoofed_address = spoofed.local_addr().unwrap();
    let until = deadline();
    let (rejected, missed) = tokio::join!(
        spoofed.accept(VersionInfo::default(), until),
        probe(spoofed_address, declaration(&client), until, until),
    );
    assert!(rejected.is_err());
    assert!(missed.unwrap().is_none());
    assert_eq!(
        probe(spoofed_address, declaration(&spoof), until, until)
            .await
            .err()
            .unwrap()
            .kind(),
        io::ErrorKind::InvalidInput
    );

    let silent = tokio::net::UdpSocket::bind(loopback()).await.unwrap();
    assert!(
        probe(
            silent.local_addr().unwrap(),
            declaration(&client),
            Instant::now() + Duration::from_millis(50),
            deadline(),
        )
        .await
        .unwrap()
        .is_none()
    );

    let listener = DirectListener::bind(loopback(), &runtime, &[*client.public_key()]).unwrap();
    let until = deadline();
    let (server, found) = tokio::join!(
        listener.accept(VersionInfo::default(), until),
        probe(
            listener.local_addr().unwrap(),
            declaration(&client),
            until,
            until
        ),
    );
    let (_, control) = found.unwrap().unwrap();
    assert_eq!(control.compatibility(), Compatibility::Compatible);
    assert_eq!(server.unwrap().peer_client(), Some(&declaration(&client)));
}

#[tokio::test]
async fn discovered_endpoint_foreign_hello_is_an_authenticated_error() {
    let runtime = identity();
    let client = identity();
    let listener = DirectListener::bind(loopback(), &runtime, &[*client.public_key()]).unwrap();
    let dialer = DirectDialer::bind(loopback(), &client, *runtime.public_key()).unwrap();
    let until = deadline();
    let foreign = async {
        let connection = listener
            .accept_incoming(until)
            .await
            .unwrap()
            .await
            .unwrap();
        let (send, recv) = connection.accept_bi().await.unwrap();
        let mut reader = FrameReader::new(recv);
        assert!(matches!(
            reader.next_frame().await.unwrap(),
            Some(Frame::Control(Message::Hello { .. })),
        ));
        let version = VersionInfo {
            protocol: "foreign".into(),
            ..VersionInfo::default()
        };
        let mut writer = FrameWriter::new(send);
        writer
            .enqueue(&Frame::Control(Message::Hello {
                version: version.into(),
            }))
            .unwrap();
        writer.flush().await.unwrap();
        (connection, writer)
    };
    let (_, result) = timeout_at(until, async {
        tokio::join!(
            foreign,
            dialer.probe_discovered_session(
                listener.local_addr().unwrap(),
                VersionInfo::default(),
                declaration(&client),
                until,
                until,
            )
        )
    })
    .await
    .unwrap();
    let error = result.err().unwrap();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert_eq!(error.to_string(), "foreign protocol");
}

#[tokio::test]
async fn a_valid_tls_peer_cannot_declare_another_paired_key() {
    let runtime = identity();
    let client = identity();
    let other = identity();
    let listener = DirectListener::bind(
        loopback(),
        &runtime,
        &[*client.public_key(), *other.public_key()],
    )
    .unwrap();
    let dialer = DirectDialer::bind(loopback(), &client, *runtime.public_key()).unwrap();
    let address = listener.local_addr().unwrap();
    let until = deadline();
    let forged_declaration = declaration(&other);
    assert!(
        dialer
            .connect(
                address,
                VersionInfo::default(),
                forged_declaration.clone(),
                until
            )
            .await
            .is_err()
    );

    // Bypass the dialer check, exercising the listener's TLS-to-hello binding.
    let (accepted, _) = tokio::join!(listener.accept(VersionInfo::default(), until), async {
        let connection = dialer
            .endpoint
            .connect(address, "cate.invalid")
            .unwrap()
            .await
            .unwrap();
        let (send, recv) = connection.open_bi().await.unwrap();
        NegotiatedConnection::connect_client(
            DirectStream { send, recv },
            VersionInfo::default(),
            forged_declaration,
            until,
        )
        .await
    });
    assert_eq!(
        accepted.err().unwrap().kind(),
        io::ErrorKind::PermissionDenied
    );
}

#[tokio::test]
async fn tls_without_a_workspace_hello_releases_the_handshake_slot_at_the_deadline() {
    let runtime = identity();
    let client = identity();
    let listener = DirectListener::bind(loopback(), &runtime, &[*client.public_key()]).unwrap();
    let dialer = DirectDialer::bind(loopback(), &client, *runtime.public_key()).unwrap();
    let address = listener.local_addr().unwrap();
    let (accepted, silent_peer) = tokio::join!(
        listener.accept(
            VersionInfo::default(),
            Instant::now() + Duration::from_secs(1)
        ),
        timeout_at(
            deadline(),
            dialer.endpoint.connect(address, "cate.invalid").unwrap()
        )
    );
    let _silent_peer = silent_peer.unwrap().unwrap();
    assert_eq!(accepted.err().unwrap().kind(), io::ErrorKind::TimedOut);
    assert_eq!(
        listener.handshakes.available_permits(),
        MAX_PENDING_HANDSHAKES
    );

    let until = deadline();
    let (server, client) = tokio::join!(
        listener.accept(VersionInfo::default(), until),
        dialer.connect(address, VersionInfo::default(), declaration(&client), until),
    );
    assert!(server.is_ok());
    assert!(client.is_ok());
}

#[tokio::test]
async fn pinned_workspace_hello_can_finish_after_the_address_probe_deadline() {
    let runtime = identity();
    let client = identity();
    let listener = DirectListener::bind(loopback(), &runtime, &[*client.public_key()]).unwrap();
    let dialer = DirectDialer::bind(loopback(), &client, *runtime.public_key()).unwrap();
    let probe = Instant::now() + Duration::from_millis(500);
    let until = deadline();
    let serve = async {
        let connection = listener
            .accept_incoming(until)
            .await
            .unwrap()
            .await
            .unwrap();
        tokio::time::sleep_until(probe + Duration::from_millis(50)).await;
        let (send, recv) = connection.accept_bi().await.unwrap();
        let hello = NegotiatedConnection::accept(
            DirectStream { send, recv },
            VersionInfo::default(),
            until,
        )
        .await
        .unwrap();
        (connection, hello)
    };
    let (server, result) = tokio::join!(
        serve,
        dialer.connect_session_with_probe_deadline(
            listener.local_addr().unwrap(),
            VersionInfo::default(),
            declaration(&client),
            probe,
            until,
        )
    );
    assert!(result.is_ok());
    assert_eq!(server.1.peer_client(), Some(&declaration(&client)));
}
