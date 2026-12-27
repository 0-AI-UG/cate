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

    let mut pairing = listener.pairing_listener().unwrap();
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

#[tokio::test]
async fn a_pairing_listener_reports_the_unpinned_guest_key_bound_to_its_proof() {
    let runtime = identity();
    let guest = identity();
    let listener = DirectListener::bind(loopback(), &runtime, &[]).unwrap();
    let mut pairing = listener.pairing_listener().unwrap();
    let address = pairing.local_addr().unwrap();
    let dialer = DirectDialer::bind(loopback(), &guest, *runtime.public_key()).unwrap();
    let until = deadline();
    let (server, peer) = tokio::join!(
        async {
            let attempt = pairing.accept(until).await?;
            assert_eq!(attempt.device(), guest.public_key());
            let (binding, proof) = attempt.proof();
            assert_eq!(proof, binding);
            attempt.acknowledge().await
        },
        dialer.pair(address, |binding| *binding, until),
    );
    server.unwrap();
    peer.unwrap();

    // The workspace listener still refuses the key it has not approved.
    let until = deadline();
    let (server, peer) = tokio::join!(
        listener.accept(VersionInfo::default(), until),
        dialer.connect(
            listener.local_addr().unwrap(),
            VersionInfo::default(),
            declaration(&guest),
            until
        ),
    );
    assert!(server.is_err() && peer.is_err());
}

fn loopback() -> SocketAddr {
    ([127, 0, 0, 1], 0).into()
}

fn declaration(client: &DirectIdentity) -> ClientDeclaration {
    ClientDeclaration {
        kind: Default::default(),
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
async fn admitted_direct_session_frees_the_only_pending_slot_while_a_silent_peer_holds_it() {
    let runtime = identity();
    let client = identity();
    let listener = DirectListener::bind(loopback(), &runtime, &[*client.public_key()]).unwrap();
    let dialer = DirectDialer::bind(loopback(), &client, *runtime.public_key()).unwrap();
    let address = listener.local_addr().unwrap();
    let _reserved = listener
        .handshakes
        .try_acquire_many(u32::try_from(MAX_PENDING_HANDSHAKES - 1).unwrap())
        .unwrap();
    let (server, (connected, _control)) =
        connect_for_liveness(&listener, &dialer, address, &client).await;
    assert_eq!(server.1.peer_client(), Some(&declaration(&client)));
    assert_eq!(listener.handshakes.available_permits(), 1);

    let waiting = listener.accept_session(VersionInfo::default(), deadline());
    tokio::pin!(waiting);
    let incoming = dialer.endpoint.connect(address, "cate.invalid").unwrap();
    let silent = tokio::select! {
        result = timeout_at(deadline(), incoming) => result.unwrap().unwrap(),
        _ = &mut waiting => panic!("a TLS-only peer completed workspace admission"),
    };
    assert_eq!(listener.handshakes.available_permits(), 0);
    assert!(listener.handshakes.try_acquire().is_err());
    assert!(connected.connection.close_reason().is_none());
    assert!(silent.close_reason().is_none());

    silent.close(0u32.into(), b"fixture disconnect");
    assert!(timeout_at(deadline(), &mut waiting).await.unwrap().is_err());
    assert_eq!(listener.handshakes.available_permits(), 1);
    assert!(connected.connection.close_reason().is_none());
}

#[tokio::test]
async fn closing_direct_retires_both_admitted_and_hello_pending_peers() {
    let runtime = identity();
    let client = identity();
    let listener = DirectListener::bind(loopback(), &runtime, &[*client.public_key()]).unwrap();
    let dialer = DirectDialer::bind(loopback(), &client, *runtime.public_key()).unwrap();
    let address = listener.local_addr().unwrap();
    let (_server, (connected, _control)) =
        connect_for_liveness(&listener, &dialer, address, &client).await;

    let until = deadline();
    let waiting = listener.accept_session(VersionInfo::default(), until);
    tokio::pin!(waiting);
    let incoming = dialer.endpoint.connect(address, "cate.invalid").unwrap();
    let silent = tokio::select! {
        result = timeout_at(until, incoming) => result.unwrap().unwrap(),
        _ = &mut waiting => panic!("a TLS-only peer completed workspace admission"),
    };
    assert_eq!(
        listener.handshakes.available_permits(),
        MAX_PENDING_HANDSHAKES - 1
    );
    assert!(connected.connection.close_reason().is_none());
    assert!(silent.close_reason().is_none());

    listener.close();
    let (waiting, admitted_closed, pending_closed) = timeout_at(until, async {
        tokio::join!(&mut waiting, connected.connection.closed(), silent.closed())
    })
    .await
    .expect("closing Direct must retire peers before their admission deadline");
    assert!(waiting.is_err());
    assert!(matches!(
        admitted_closed,
        quinn::ConnectionError::ApplicationClosed(_)
    ));
    assert!(
        matches!(
            pending_closed,
            quinn::ConnectionError::ApplicationClosed(_)
                | quinn::ConnectionError::ConnectionClosed(_)
        ),
        "pending peer should receive a close from the server, got {pending_closed:?}"
    );
    assert_eq!(
        listener.handshakes.available_permits(),
        MAX_PENDING_HANDSHAKES
    );
    assert_eq!(
        listener
            .accept(VersionInfo::default(), until)
            .await
            .err()
            .unwrap()
            .kind(),
        io::ErrorKind::NotConnected
    );
}

#[tokio::test]
#[ignore = "gap: direct-pending-admission-lacks-per-source-limit"]
async fn direct_refuses_a_fifth_pending_admission_from_the_same_address() {
    let runtime = identity();
    let client = identity();
    let listener =
        Arc::new(DirectListener::bind(loopback(), &runtime, &[*client.public_key()]).unwrap());
    let dialer = DirectDialer::bind(loopback(), &client, *runtime.public_key()).unwrap();
    let address = listener.local_addr().unwrap();
    let until = deadline();
    let mut accepting = tokio::task::JoinSet::new();
    let mut waiting = Vec::new();

    for _ in 0..4 {
        let listener = listener.clone();
        accepting.spawn(async move { listener.accept(VersionInfo::default(), until).await });
        let incoming = dialer.endpoint.connect(address, "cate.invalid").unwrap();
        waiting.push(timeout_at(until, incoming).await.unwrap().unwrap());
    }

    accepting.spawn({
        let listener = listener.clone();
        async move { listener.accept(VersionInfo::default(), until).await }
    });
    // Reuse the same UDP endpoint so all five pending peers share their source.
    let incoming = dialer.endpoint.connect(address, "cate.invalid").unwrap();
    let refused = match timeout_at(until, incoming).await {
        Ok(Err(_)) => true,
        Ok(Ok(peer)) => tokio::time::timeout(Duration::from_millis(500), peer.closed())
            .await
            .is_ok(),
        Err(_) => false,
    };
    let earlier_remained_open = waiting.iter().all(|peer| peer.close_reason().is_none());
    listener.close();
    accepting.shutdown().await;
    assert!(
        earlier_remained_open,
        "the first four peers should retain their slots"
    );
    assert!(
        refused,
        "Direct kept a fifth pending admission from the same address"
    );
}

#[tokio::test]
async fn pinned_direct_negotiation_closes_an_over_limit_control_frame_before_admission() {
    let runtime = identity();
    let client = identity();
    let listener = DirectListener::bind(loopback(), &runtime, &[*client.public_key()]).unwrap();
    let dialer = DirectDialer::bind(loopback(), &client, *runtime.public_key()).unwrap();
    let address = listener.local_addr().unwrap();
    let until = deadline();
    let premature_open = async {
        let connection = dialer
            .endpoint
            .connect(address, "cate.invalid")
            .unwrap()
            .await
            .unwrap();
        let (mut send, mut receive) = connection.open_bi().await.unwrap();
        // The payload is sized from the public wire limit. Only its header
        // is needed to prove that acceptance does not wait for the body.
        let valid = crate::encode(&Frame::Control(Message::Hello {
            version: VersionInfo::default().into(),
        }))
        .unwrap();
        let advertised = u32::try_from(cate_protocol::MAX_CONTROL_BYTES + 1).unwrap();
        let mut header = valid[..5].to_vec();
        header[1..].copy_from_slice(&advertised.to_be_bytes());
        send.write_all(&header).await.unwrap();
        let response = timeout_at(until, receive.read(&mut [0])).await.unwrap();
        assert!(
            matches!(
                response,
                Ok(None)
                    | Err(quinn::ReadError::Reset(_))
                    | Err(quinn::ReadError::ConnectionLost(
                        quinn::ConnectionError::ApplicationClosed(_)
                    ))
            ),
            "rejected frame must close before a workspace response: {response:?}"
        );
    };
    let (result, ()) = tokio::join!(
        listener.accept_session(VersionInfo::default(), until),
        premature_open
    );
    let error = result
        .err()
        .expect("over-limit opening must not admit a workspace session");
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert_eq!(
        error
            .get_ref()
            .and_then(|source| source.downcast_ref::<crate::FrameError>()),
        Some(&crate::FrameError::TooLarge)
    );
    assert_eq!(
        listener.handshakes.available_permits(),
        MAX_PENDING_HANDSHAKES
    );

    let ((admitted, control), _) = connect_for_liveness(&listener, &dialer, address, &client).await;
    assert_eq!(control.peer_client(), Some(&declaration(&client)));
    assert!(admitted.connection.close_reason().is_none());
}

#[tokio::test]
async fn pinned_direct_requires_a_device_hello_and_closes_other_openings() {
    let runtime = identity();
    let client = identity();
    let listener = DirectListener::bind(loopback(), &runtime, &[*client.public_key()]).unwrap();
    let dialer = DirectDialer::bind(loopback(), &client, *runtime.public_key()).unwrap();
    let address = listener.local_addr().unwrap();
    let mut caller: cate_protocol::HelloInfo = VersionInfo::default().into();
    caller.caller = Some(cate_protocol::CallerToken::new(&"0".repeat(32), [7; 32]).unwrap());

    for (opening, kind, diagnostic) in [
        (
            Message::Hello { version: caller },
            io::ErrorKind::PermissionDenied,
            "direct workspace hello did not match the authenticated device",
        ),
        (
            Message::Cancel { id: 1 },
            io::ErrorKind::InvalidData,
            "expected protocol hello",
        ),
    ] {
        let until = deadline();
        let rejected_peer = async {
            let connection = dialer
                .endpoint
                .connect(address, "cate.invalid")
                .unwrap()
                .await
                .unwrap();
            let (send, receive) = connection.open_bi().await.unwrap();
            let mut writer = FrameWriter::new(send);
            let mut reader = FrameReader::new(receive);
            writer.enqueue(&Frame::Control(opening)).unwrap();
            writer.flush().await.unwrap();
            let first = timeout_at(until, reader.next_frame()).await.unwrap();
            let closed = if matches!(first, Ok(Some(Frame::Control(Message::Hello { .. })))) {
                timeout_at(until, reader.next_frame()).await.unwrap()
            } else {
                first
            };
            assert!(
                matches!(closed, Ok(None) | Err(_)),
                "refused opening delivered a workspace frame: {closed:?}"
            );
        };
        let (accepted, ()) = tokio::join!(
            listener.accept_session(VersionInfo::default(), until),
            rejected_peer
        );
        let error = accepted
            .err()
            .expect("only a device hello can admit a peer");
        assert_eq!(error.kind(), kind);
        assert_eq!(error.to_string(), diagnostic);
    }

    let ((admitted, control), _) = connect_for_liveness(&listener, &dialer, address, &client).await;
    assert_eq!(control.peer_client(), Some(&declaration(&client)));
    assert!(admitted.connection.close_reason().is_none());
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

type LivenessSession = (DirectConnection, NegotiatedConnection<DirectStream>);

async fn connect_for_liveness(
    listener: &DirectListener,
    dialer: &DirectDialer,
    address: SocketAddr,
    client: &DirectIdentity,
) -> (LivenessSession, LivenessSession) {
    let until = deadline();
    let (server, client) = tokio::join!(
        listener.accept_session(VersionInfo::default(), until),
        dialer.connect_session(address, VersionInfo::default(), declaration(client), until)
    );
    (server.unwrap(), client.unwrap())
}

#[tokio::test]
async fn established_direct_session_times_out_after_a_silent_network_loss() {
    use tokio::net::UdpSocket;

    let host = identity();
    let client = identity();
    let listener = DirectListener::bind(loopback(), &host, &[*client.public_key()]).unwrap();
    let dialer = DirectDialer::bind(loopback(), &client, *host.public_key()).unwrap();
    let host_addr = listener.local_addr().unwrap();
    let client_addr = dialer.endpoint.local_addr().unwrap();
    let proxy = UdpSocket::bind(loopback()).await.unwrap();
    let proxy_addr = proxy.local_addr().unwrap();
    let forwarding = Arc::new(AtomicBool::new(true));
    let mut tasks = tokio::task::JoinSet::new();
    tasks.spawn({
        let forwarding = forwarding.clone();
        async move {
            let mut datagram = [0; 65536];
            loop {
                let (size, from) = proxy.recv_from(&mut datagram).await.unwrap();
                if forwarding.load(Ordering::Acquire) {
                    let to = if from == host_addr {
                        client_addr
                    } else {
                        assert_eq!(from, client_addr);
                        host_addr
                    };
                    proxy.send_to(&datagram[..size], to).await.unwrap();
                }
            }
        }
    });
    let (_server, (connected, _control)) =
        connect_for_liveness(&listener, &dialer, proxy_addr, &client).await;
    assert!(connected.connection.close_reason().is_none());
    forwarding.store(false, Ordering::Release);
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(36), connected.connection.closed())
            .await
            .expect("silently lost authenticated network did not expire"),
        quinn::ConnectionError::TimedOut
    );
    tasks.shutdown().await;
}

#[tokio::test]
async fn legacy_healthy_pinned_direct_session_survives_without_application_traffic() {
    let host = identity();
    let client = identity();
    let listener = DirectListener::bind(loopback(), &host, &[*client.public_key()]).unwrap();
    let dialer = DirectDialer::bind(loopback(), &client, *host.public_key()).unwrap();
    let (_server, (connected, _control)) =
        connect_for_liveness(&listener, &dialer, listener.local_addr().unwrap(), &client).await;
    let ended = tokio::time::timeout(Duration::from_secs(35), connected.connection.closed()).await;
    assert!(
        ended.is_err(),
        "healthy idle Direct session ended: {ended:?}"
    );
}

#[tokio::test]
async fn closing_direct_listener_retires_its_established_and_pending_connections() {
    let host = identity();
    let client = identity();
    let listener = DirectListener::bind(loopback(), &host, &[*client.public_key()]).unwrap();
    let dialer = DirectDialer::bind(loopback(), &client, *host.public_key()).unwrap();
    let (_server, (connected, _control)) =
        connect_for_liveness(&listener, &dialer, listener.local_addr().unwrap(), &client).await;
    let accepting = listener.accept_session(VersionInfo::default(), deadline());
    tokio::pin!(accepting);
    let incoming = dialer
        .endpoint
        .connect(listener.local_addr().unwrap(), "cate.invalid")
        .unwrap();
    let _pending = tokio::select! {
        result = incoming => result.unwrap(),
        _ = &mut accepting => panic!("a pending connection finished before workspace hello"),
    };
    assert_eq!(
        listener.handshakes.available_permits(),
        MAX_PENDING_HANDSHAKES - 1
    );

    listener.close();
    assert!(
        timeout_at(deadline(), &mut accepting)
            .await
            .unwrap()
            .is_err()
    );
    assert!(matches!(
        timeout_at(deadline(), connected.connection.closed()).await,
        Ok(quinn::ConnectionError::ApplicationClosed(_))
    ));
    let error = listener
        .accept_session(VersionInfo::default(), deadline())
        .await
        .err()
        .unwrap();
    assert_eq!(error.kind(), io::ErrorKind::NotConnected);
    assert_eq!(
        listener.handshakes.available_permits(),
        MAX_PENDING_HANDSHAKES
    );
}
