#![cfg(unix)]

use cate_foundation::SigningKey;
use cate_protocol::{ClientDeclaration, Message, MethodScope, MethodSpec, Reply, VersionInfo};
use cate_test_support::TestRun;
use cate_transport::{
    Admission, DirectDialer, DirectIdentity, DirectListener, Frame, LocalListener,
    NegotiatedConnection, RelayRouteAdmission, RpcRequest, RpcService, RpcSession, connect_local,
    open_relay_route,
};
use serde_json::json;
use std::{io, net::SocketAddr, num::NonZeroUsize, path::Path, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::oneshot,
    time::{Instant, timeout_at},
};

struct Ping;

impl RpcService for Ping {
    fn methods(&self) -> &'static [MethodSpec] {
        &[MethodSpec {
            name: "fixture.ping",
            scope: MethodScope::Recovery,
            timeout_ms: 1000,
        }]
    }

    async fn call(&self, _request: RpcRequest) -> Reply {
        Reply::Ok(json!("pong"))
    }
}

#[tokio::test]
async fn local_connection_opened_before_acceptance_can_use_rpc_and_cannot_redial_after_close() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let path = fixture.root().join("runtime.sock");
    let listener = LocalListener::bind(&path).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    // The local kernel queues the connection before the sole acceptor starts.
    let queued = timeout_at(deadline, connect_local(&path))
        .await
        .unwrap()
        .unwrap();
    let client = NegotiatedConnection::connect(queued, VersionInfo::default(), deadline);
    let accept = async {
        let accepted = timeout_at(deadline, listener.accept())
            .await
            .unwrap()
            .unwrap();
        NegotiatedConnection::accept(accepted, VersionInfo::default(), deadline).await
    };
    let (client, accepted) = tokio::join!(client, accept);
    let (mut reader, mut writer) = client.unwrap().into_parts();
    let server = RpcSession::new(accepted.unwrap(), Admission::Pending, Arc::new(Ping)).unwrap();
    let request = async move {
        writer
            .enqueue(&Frame::Control(Message::Request {
                id: 1,
                method: "fixture.ping".into(),
                params: json!(null),
            }))
            .unwrap();
        writer.flush().await.unwrap();
        assert_eq!(
            reader.next_frame().await.unwrap(),
            Some(Frame::Control(Message::Response {
                id: 1,
                reply: Reply::Ok(json!("pong")),
            }))
        );
    };
    let (served, ()) = timeout_at(deadline, async { tokio::join!(server.serve(), request) })
        .await
        .unwrap();
    served.unwrap();

    drop(listener);
    assert!(!path.exists());
    assert!(connect_local(&path).await.is_err());
}

fn identity() -> DirectIdentity {
    let (_, secret) = SigningKey::generate().unwrap();
    DirectIdentity::from_pkcs8(secret.as_bytes()).unwrap()
}

#[tokio::test]
async fn relay_capacity_and_pending_connections_are_independent_of_the_direct_listener() {
    let deadline = Instant::now() + Duration::from_secs(8);
    timeout_at(deadline, async {
        let relay = identity();
        let runtime = identity();
        let device = identity();
        let peers = [*runtime.public_key(), *device.public_key()];
        let route = [1; 32];
        let loopback = SocketAddr::from(([127, 0, 0, 1], 0));
        let tcp = TcpListener::bind(loopback).await.unwrap();
        let relay_address = tcp.local_addr().unwrap();
        let relay_pin = *relay.public_key();
        let admission = RelayRouteAdmission::new(relay, NonZeroUsize::MIN);
        admission.register(route, peers, deadline).unwrap();
        assert_eq!(
            admission
                .register([2; 32], peers, deadline)
                .unwrap_err()
                .kind(),
            io::ErrorKind::WouldBlock
        );

        let direct = DirectListener::bind(loopback, &runtime, &[*device.public_key()]).unwrap();
        let dial = DirectDialer::bind(loopback, &device, *runtime.public_key()).unwrap();
        let declaration = ClientDeclaration {
            kind: Default::default(),
            public_key: device.public_key().to_vec(),
            name: "Transport isolation fixture".into(),
            features: vec![],
        };
        let (accepted, pending) = oneshot::channel();
        let serve_relay = async {
            let (first, _) = tcp.accept().await.unwrap();
            accepted.send(()).unwrap();
            let other_leg = async {
                let (second, _) = tcp.accept().await.unwrap();
                admission.serve(second, deadline).await.unwrap();
            };
            let (first, ()) = tokio::join!(admission.serve(first, deadline), other_leg);
            first.unwrap();
        };
        let use_relay = async {
            let finish_route = async {
                pending.await.unwrap();
                let (server, client) = tokio::join!(
                    direct.accept(VersionInfo::default(), deadline),
                    dial.connect(
                        direct.local_addr().unwrap(),
                        VersionInfo::default(),
                        declaration.clone(),
                        deadline,
                    ),
                );
                assert_eq!(server.unwrap().peer_client(), Some(&declaration));
                drop(client.unwrap());

                let wait = direct.accept(VersionInfo::default(), deadline);
                let close = async {
                    tokio::task::yield_now().await;
                    direct.close();
                };
                let (waiting, ()) = tokio::join!(wait, close);
                assert_eq!(waiting.err().unwrap().kind(), io::ErrorKind::NotConnected);
                open_relay_route(relay_address, relay_pin, &runtime, route, deadline).await
            };
            let (mut client, mut host) = tokio::try_join!(
                open_relay_route(relay_address, relay_pin, &device, route, deadline),
                finish_route,
            )
            .unwrap();
            client.write_all(b"relay alive").await.unwrap();
            client.flush().await.unwrap();
            let mut received = [0; 11];
            host.read_exact(&mut received).await.unwrap();
            assert_eq!(&received, b"relay alive");
            tokio::try_join!(client.shutdown(), host.shutdown()).unwrap();
        };
        tokio::join!(serve_relay, use_relay);
    })
    .await
    .expect("transport isolation fixture deadline");
}
