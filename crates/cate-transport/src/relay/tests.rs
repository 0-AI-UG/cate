use super::*;
use crate::{Admission, Frame, RpcRequest, RpcService, RpcSession};
use cate_foundation::SigningKey;
use cate_protocol::{Compatibility, Message, MethodScope, MethodSpec, Reply};
use serde_json::json;
use std::{
    future::pending,
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, duplex, split},
    net::{TcpListener, TcpStream},
    sync::oneshot,
    task::JoinHandle,
    time::timeout,
};
use tokio_rustls::{TlsConnector, client};

const WAIT: Duration = Duration::from_secs(5);

pub(super) fn identity() -> DirectIdentity {
    let (_, secret) = SigningKey::generate().unwrap();
    DirectIdentity::from_pkcs8(secret.as_bytes()).unwrap()
}

type Forwarding = JoinHandle<io::Result<(u64, u64)>>;

pub(super) async fn loopback_relay() -> (TcpStream, TcpStream, Forwarding) {
    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .unwrap();
    let address = listener.local_addr().unwrap();
    let client = TcpStream::connect(address).await.unwrap();
    let (first, _) = listener.accept().await.unwrap();
    let runtime = TcpStream::connect(address).await.unwrap();
    let (second, _) = listener.accept().await.unwrap();
    let forwarding = tokio::spawn(forward_relay(first, second, pending()));
    (client, runtime, forwarding)
}

async fn client_tls(
    stream: TcpStream,
    client: &DirectIdentity,
    runtime_pin: [u8; 44],
) -> io::Result<client::TlsStream<TcpStream>> {
    let config = client.client_tls(runtime_pin, ALPN)?;
    TlsConnector::from(Arc::new(config))
        .connect("cate.invalid".try_into().unwrap(), stream)
        .await
}

fn declaration(identity: &DirectIdentity) -> ClientDeclaration {
    ClientDeclaration {
        kind: Default::default(),
        public_key: identity.public_key().to_vec(),
        name: "Relay fixture".into(),
        features: vec![],
    }
}

struct Echo;

impl RpcService for Echo {
    fn methods(&self) -> &'static [MethodSpec] {
        &[MethodSpec {
            name: "workspace.fixture",
            scope: MethodScope::Workspace,
            timeout_ms: 1_000,
        }]
    }

    async fn call(&self, request: RpcRequest) -> Reply {
        Reply::Ok(request.params)
    }
}

#[derive(Default)]
struct ObservedEcho(AtomicUsize);

impl RpcService for ObservedEcho {
    fn methods(&self) -> &'static [MethodSpec] {
        Echo.methods()
    }

    async fn call(&self, request: RpcRequest) -> Reply {
        self.0.fetch_add(1, Ordering::SeqCst);
        Echo.call(request).await
    }
}

#[tokio::test]
async fn corrupted_inner_tls_bytes_close_relay_control_without_delivering_a_request() {
    timeout(WAIT, async {
        let client = identity();
        let runtime = identity();
        let (client_io, relay_client) = duplex(16_384);
        let (relay_runtime, runtime_io) = duplex(16_384);
        let corrupt_next = Arc::new(AtomicBool::new(false));
        let forward = tokio::spawn({
            let corrupt_next = Arc::clone(&corrupt_next);
            async move {
                let (mut client_read, mut client_write) = split(relay_client);
                let (mut runtime_read, mut runtime_write) = split(relay_runtime);
                let client_to_runtime = async {
                    let mut bytes = [0; 8192];
                    loop {
                        let count = client_read.read(&mut bytes).await.unwrap();
                        if count == 0 {
                            return;
                        }
                        if corrupt_next.swap(false, Ordering::SeqCst) {
                            bytes[count - 1] ^= 0x80;
                        }
                        runtime_write.write_all(&bytes[..count]).await.unwrap();
                    }
                };
                tokio::select! {
                    _ = client_to_runtime => {}
                    _ = tokio::io::copy(&mut runtime_read, &mut client_write) => {}
                }
            }
        });
        let approved = [*client.public_key()];
        let deadline = Instant::now() + WAIT;
        let (dialed, accepted) = tokio::try_join!(
            connect_relay(
                client_io,
                &client,
                *runtime.public_key(),
                VersionInfo::default(),
                declaration(&client),
                deadline
            ),
            accept_relay(
                runtime_io,
                &runtime,
                &approved,
                VersionInfo::default(),
                deadline
            ),
        )
        .unwrap();
        assert_eq!(accepted.peer_client(), Some(&declaration(&client)));
        let observed = Arc::new(ObservedEcho::default());
        let session =
            RpcSession::new(accepted, Admission::WorkspaceClient, Arc::clone(&observed)).unwrap();
        let serving = tokio::spawn(session.serve());
        let (mut reader, mut writer) = dialed.into_parts();
        let call = |id| {
            Frame::Control(Message::Request {
                id,
                method: "workspace.fixture".into(),
                params: json!({"fixture": "private"}),
            })
        };
        writer.enqueue(&call(1)).unwrap();
        writer.flush().await.unwrap();
        assert_eq!(
            reader.next_frame().await.unwrap(),
            Some(Frame::Control(Message::Response {
                id: 1,
                reply: Reply::Ok(json!({"fixture": "private"})),
            }))
        );
        assert_eq!(observed.0.load(Ordering::SeqCst), 1);
        corrupt_next.store(true, Ordering::SeqCst);
        writer.enqueue(&call(2)).unwrap();
        writer.flush().await.unwrap();
        let error = serving.await.unwrap().unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("decrypt"), "{error}");
        assert!(!corrupt_next.load(Ordering::SeqCst));
        assert_eq!(observed.0.load(Ordering::SeqCst), 1);
        forward.abort();
        let _ = forward.await;
    })
    .await
    .expect("isolated relay integrity deadline");
}

#[tokio::test]
async fn relay_forwards_negotiated_workspace_rpc_over_inner_pinned_tls() {
    timeout(WAIT, async {
        let client = identity();
        let runtime = identity();
        let (client_socket, runtime_socket, forwarding) = loopback_relay().await;
        let approved = [*client.public_key()];
        let declaration = declaration(&client);
        let deadline = Instant::now() + WAIT;
        let (client_connection, runtime_connection) = tokio::try_join!(
            connect_relay(
                client_socket,
                &client,
                *runtime.public_key(),
                VersionInfo::default(),
                declaration.clone(),
                deadline
            ),
            accept_relay(
                runtime_socket,
                &runtime,
                &approved,
                VersionInfo::default(),
                deadline
            ),
        )
        .unwrap();
        assert_eq!(runtime_connection.peer_client(), Some(&declaration));
        assert_eq!(
            runtime_connection.compatibility(),
            Compatibility::Compatible
        );
        let session = RpcSession::new(
            runtime_connection,
            Admission::WorkspaceClient,
            Arc::new(Echo),
        )
        .unwrap();
        let session = tokio::spawn(session.serve());
        let (mut reader, mut writer) = client_connection.into_parts();
        let params = json!({"message": "x".repeat(BUFFER_BYTES * 3)});
        writer
            .enqueue(&Frame::Control(Message::Request {
                id: 1,
                method: "workspace.fixture".into(),
                params: params.clone(),
            }))
            .unwrap();
        writer.flush().await.unwrap();
        assert_eq!(
            reader.next_frame().await.unwrap(),
            Some(Frame::Control(Message::Response {
                id: 1,
                reply: Reply::Ok(params),
            }))
        );
        drop((reader, writer));
        if let Err(error) = session.await.unwrap() {
            assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
        }
        let (sent, received) = forwarding.await.unwrap().unwrap();
        assert!(sent > (BUFFER_BYTES * 3) as u64);
        assert!(received > (BUFFER_BYTES * 3) as u64);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn relay_preserves_rejection_of_wrong_runtime_and_wrong_client_pins() {
    timeout(WAIT, async {
        let client = identity();
        let runtime = identity();
        let wrong = identity();
        let (client_socket, runtime_socket, forwarding) = loopback_relay().await;
        let approved = [*client.public_key()];
        let deadline = Instant::now() + WAIT;
        let (dialled, accepted) = tokio::join!(
            connect_relay(
                client_socket,
                &client,
                *wrong.public_key(),
                VersionInfo::default(),
                declaration(&client),
                deadline
            ),
            accept_relay(
                runtime_socket,
                &runtime,
                &approved,
                VersionInfo::default(),
                deadline
            ),
        );
        assert!(dialled.is_err());
        assert!(accepted.is_err());
        let _ = forwarding.await.unwrap();

        let (client_socket, runtime_socket, forwarding) = loopback_relay().await;
        let approved = [*wrong.public_key()];
        let deadline = Instant::now() + WAIT;
        let (dialled, accepted) = tokio::join!(
            connect_relay(
                client_socket,
                &client,
                *runtime.public_key(),
                VersionInfo::default(),
                declaration(&client),
                deadline
            ),
            accept_relay(
                runtime_socket,
                &runtime,
                &approved,
                VersionInfo::default(),
                deadline
            ),
        );
        assert!(dialled.is_err());
        assert!(accepted.is_err());
        let _ = forwarding.await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn relay_rejects_a_valid_tls_peer_declaring_another_approved_key() {
    timeout(WAIT, async {
        let client = identity();
        let runtime = identity();
        let other = identity();
        let approved = [*client.public_key(), *other.public_key()];
        let (client_socket, runtime_socket, forwarding) = loopback_relay().await;
        let deadline = Instant::now() + WAIT;
        let (claimed, accepted) = tokio::join!(
            async {
                let stream = client_tls(client_socket, &client, *runtime.public_key())
                    .await
                    .unwrap();
                assert_eq!(
                    stream.get_ref().1.protocol_version(),
                    Some(rustls::ProtocolVersion::TLSv1_3)
                );
                assert_eq!(stream.get_ref().1.alpn_protocol(), Some(ALPN));
                NegotiatedConnection::connect_client(
                    stream,
                    VersionInfo::default(),
                    declaration(&other),
                    deadline,
                )
                .await
            },
            accept_relay(
                runtime_socket,
                &runtime,
                &approved,
                VersionInfo::default(),
                deadline
            ),
        );
        assert_eq!(
            accepted
                .err()
                .expect("the claimed identity must be rejected")
                .kind(),
            io::ErrorKind::PermissionDenied,
        );
        drop(claimed);
        let _ = forwarding.await.unwrap();

        let (client_socket, runtime_socket, forwarding) = loopback_relay().await;
        let mismatch = connect_relay(
            client_socket,
            &client,
            *runtime.public_key(),
            VersionInfo::default(),
            declaration(&other),
            Instant::now() + WAIT,
        )
        .await;
        assert_eq!(
            mismatch
                .err()
                .expect("the dialer's declaration must match its TLS key")
                .kind(),
            io::ErrorKind::InvalidInput,
        );
        drop(runtime_socket);
        let _ = forwarding.await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn relay_times_out_stalled_tls_and_workspace_hello() {
    timeout(WAIT, async {
        let client = identity();
        let runtime = identity();
        let approved = [*client.public_key()];
        let budget = Duration::from_millis(250);
        let (mut stalled, runtime_socket, forwarding) = loopback_relay().await;
        let accepted = accept_relay(
            runtime_socket,
            &runtime,
            &approved,
            VersionInfo::default(),
            Instant::now() + budget,
        )
        .await;
        assert_eq!(
            accepted.err().expect("TLS handshake must time out").kind(),
            io::ErrorKind::TimedOut,
        );
        assert_eq!(stalled.read(&mut [0; 1]).await.unwrap(), 0);
        drop(stalled);
        forwarding.await.unwrap().unwrap();

        let (client_socket, runtime_socket, forwarding) = loopback_relay().await;
        let (stalled, accepted) = tokio::join!(
            client_tls(client_socket, &client, *runtime.public_key()),
            accept_relay(
                runtime_socket,
                &runtime,
                &approved,
                VersionInfo::default(),
                Instant::now() + budget
            ),
        );
        let stalled = stalled.expect("the peers must complete TLS before the hello times out");
        assert_eq!(
            accepted
                .err()
                .expect("missing workspace hello must time out")
                .kind(),
            io::ErrorKind::TimedOut,
        );
        drop(stalled);
        forwarding.await.unwrap().unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn relay_backpressure_keeps_reverse_traffic_and_half_close_working() {
    timeout(WAIT, async {
        let (source, first) = duplex(16);
        let (second, mut sink) = duplex(16);
        let forwarding = tokio::spawn(forward_relay(first, second, pending()));
        let (mut source_read, mut source_write) = split(source);
        let payload = vec![123; BUFFER_BYTES * 2];
        let mut actual = vec![0; payload.len()];
        {
            let write = source_write.write_all(&payload);
            tokio::pin!(write);
            tokio::select! {
                biased;
                result = &mut write => panic!("stalled destination accepted an oversized write: {result:?}"),
                () = async {
                    sink.write_all(b"back").await.unwrap();
                    let mut reply = [0; 4];
                    source_read.read_exact(&mut reply).await.unwrap();
                    assert_eq!(&reply, b"back");
                } => {}
            }
            tokio::try_join!(&mut write, async { sink.read_exact(&mut actual).await.map(|_| ()) }).unwrap();
        }
        assert_eq!(actual, payload);
        source_write.shutdown().await.unwrap();
        assert_eq!(sink.read(&mut [0; 1]).await.unwrap(), 0);
        sink.write_all(b"after").await.unwrap();
        sink.shutdown().await.unwrap();
        let mut remaining = Vec::new();
        source_read.read_to_end(&mut remaining).await.unwrap();
        assert_eq!(remaining, b"after");
        assert_eq!(forwarding.await.unwrap().unwrap(), (payload.len() as u64, 9));
    }).await.unwrap();
}

#[tokio::test]
async fn relay_cancellation_closes_both_owned_streams() {
    timeout(WAIT, async {
        let (mut source, first) = duplex(16);
        let (second, mut sink) = duplex(16);
        let (cancel, cancelled) = oneshot::channel();
        let forwarding = tokio::spawn(forward_relay(first, second, async {
            let _ = cancelled.await;
        }));
        source.write_u8(31).await.unwrap();
        assert_eq!(sink.read_u8().await.unwrap(), 31);
        cancel.send(()).unwrap();
        let result = forwarding.await.unwrap().unwrap_err();
        assert_eq!(result.kind(), io::ErrorKind::Interrupted);
        assert_eq!(source.read(&mut [0; 1]).await.unwrap(), 0);
        assert_eq!(sink.read(&mut [0; 1]).await.unwrap(), 0);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn relay_mux_endpoints_drive_rpc_and_siblings_while_a_resource_is_stalled() {
    timeout(WAIT, async {
        let client = identity();
        let runtime = identity();
        let (client_socket, runtime_socket, forwarding) = loopback_relay().await;
        let approved = [*client.public_key()];
        let deadline = Instant::now() + WAIT;
        let ((mut client_mux, client_control), (mut runtime_mux, runtime_control)) = tokio::try_join!(
            connect_relay_mux(client_socket, &client, *runtime.public_key(), VersionInfo::default(), declaration(&client), deadline),
            accept_relay_mux(runtime_socket, &runtime, &approved, VersionInfo::default(), deadline),
        ).unwrap();
        assert_eq!(runtime_control.peer_client(), Some(&declaration(&client)));
        let control_task = tokio::spawn(
            RpcSession::new(runtime_control, Admission::WorkspaceClient, Arc::new(Echo)).unwrap().serve()
        );
        let (mut replies, mut requests) = client_control.into_parts();
        let mut slow = client_mux.open().await.unwrap();
        let mut peer_slow = runtime_mux.accept().await.unwrap();
        assert_eq!(slow.id(), 1);
        assert_eq!(peer_slow.id(), 1);
        slow.write_all(&vec![7; mux::WINDOW_BYTES as usize]).await.unwrap();
        slow.flush().await.unwrap();

        tokio::select! {
            biased;
            result = slow.write_u8(1) => panic!("stalled resource accepted another byte: {result:?}"),
            () = async {
                let mut fast = client_mux.open().await.unwrap();
                let mut peer_fast = runtime_mux.accept().await.unwrap();
                assert_eq!(fast.id(), 2);
                assert_eq!(peer_fast.id(), 2);
                let request = Frame::Control(Message::Request {
                    id: 1,
                    method: "workspace.fixture".into(),
                    params: json!("still responsive"),
                });
                requests.enqueue(&request).unwrap();
                requests.flush().await.unwrap();
                assert_eq!(replies.next_frame().await.unwrap(), Some(Frame::Control(Message::Response {
                    id: 1,
                    reply: Reply::Ok(json!("still responsive")),
                })));
                fast.write_all(b"side request").await.unwrap();
                fast.shutdown().await.unwrap();
                let mut bytes = Vec::new();
                peer_fast.read_to_end(&mut bytes).await.unwrap();
                assert_eq!(bytes, b"side request");
                peer_fast.write_all(b"side reply").await.unwrap();
                peer_fast.shutdown().await.unwrap();
                bytes.clear();
                fast.read_to_end(&mut bytes).await.unwrap();
                assert_eq!(bytes, b"side reply");
            } => {}
        }
        drop(slow);
        assert_eq!(peer_slow.read_to_end(&mut Vec::new()).await.unwrap_err().kind(), io::ErrorKind::ConnectionReset);
        let mut reopened = client_mux.open().await.unwrap();
        let mut peer_reopened = runtime_mux.accept().await.unwrap();
        assert_eq!(reopened.id(), 3);
        assert_eq!(peer_reopened.id(), 3);
        let mut occupying = client_mux.open().await.unwrap();
        let mut peer_occupying = runtime_mux.accept().await.unwrap();
        assert_eq!(occupying.id(), 4);
        peer_reopened.write_all(b"final reply").await.unwrap();
        peer_reopened.flush().await.unwrap();
        drop(peer_reopened);
        // With both slots full, this Open waits until the driver has applied
        // the peer's Reset. The earlier flushed bytes must still be readable.
        let replacement = client_mux.open().await.unwrap();
        assert_eq!(replacement.id(), 5);
        let mut last = [0; 11];
        reopened.read_exact(&mut last).await.unwrap();
        assert_eq!(&last, b"final reply");
        assert_eq!(reopened.read_u8().await.unwrap_err().kind(), io::ErrorKind::ConnectionReset);
        let mut peer_replacement = runtime_mux.accept().await.unwrap();
        assert_eq!(peer_replacement.id(), 5);
        occupying.write_all(b"done").await.unwrap();
        let mut last = [0; 4];
        peer_occupying.read_exact(&mut last).await.unwrap();
        assert_eq!(&last, b"done");
        drop(peer_occupying);
        let final_slot = client_mux.open().await.unwrap();
        assert_eq!(final_slot.id(), 6);
        let peer_final = runtime_mux.accept().await.unwrap();
        assert_eq!(peer_final.id(), 6);
        // A late flush can acknowledge data confirmed on wire before Reset.
        occupying.flush().await.unwrap();
        let (client_closed, runtime_closed) = tokio::join!(client_mux.close(), runtime_mux.close());
        client_closed.unwrap();
        runtime_closed.unwrap();
        assert_eq!(peer_replacement.read_u8().await.unwrap_err().kind(), io::ErrorKind::BrokenPipe);
        assert!(replies.next_frame().await.is_err());
        let _ = control_task.await.unwrap();
        if let Err(error) = forwarding.await.unwrap() {
            assert_eq!(error.kind(), io::ErrorKind::ConnectionReset);
        }
    }).await.unwrap();
}

#[tokio::test]
async fn relay_mux_alpn_rejects_the_single_control_stream_wire() {
    timeout(WAIT, async {
        let client = identity();
        let runtime = identity();
        let (client_socket, runtime_socket, forwarding) = loopback_relay().await;
        let approved = [*client.public_key()];
        let deadline = Instant::now() + WAIT;
        let (client, runtime) = tokio::join!(
            connect_relay(
                client_socket,
                &client,
                *runtime.public_key(),
                VersionInfo::default(),
                declaration(&client),
                deadline
            ),
            accept_relay_mux(
                runtime_socket,
                &runtime,
                &approved,
                VersionInfo::default(),
                deadline
            ),
        );
        assert!(client.is_err());
        assert!(runtime.is_err());
        let _ = forwarding.await.unwrap();
    })
    .await
    .unwrap();
}
