use cate_protocol::{
    BulkDescriptor, BulkHandle, BulkTicket, ClientDeclaration, Compatibility, Message, VersionInfo,
    tunnel_rpc::TunnelTicket,
};
use cate_transport::{Frame, NegotiatedConnection, encode};
use std::{
    future::Future,
    io,
    pin::pin,
    task::{Context, Poll, Waker},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::Instant,
};

fn run(test: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap()
        .block_on(async {
            tokio::time::pause();
            tokio::time::timeout(Duration::from_secs(30), test)
                .await
                .expect("negotiation test deadline");
        });
}

fn failure<S>(result: io::Result<NegotiatedConnection<S>>) -> io::Error {
    match result {
        Ok(_) => panic!("expected negotiation failure"),
        Err(error) => error,
    }
}

#[test]
fn machine_handshake_can_wait_for_remote_startup_within_its_deadline() {
    run(async {
        let (client, server) = tokio::io::duplex(4096);
        let deadline = Instant::now() + Duration::from_secs(10);
        let receiver = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(6)).await;
            NegotiatedConnection::accept(server, VersionInfo::default(), deadline)
                .await
                .unwrap()
        });
        let connection = NegotiatedConnection::connect_machine(
            client,
            VersionInfo::default(),
            cate_protocol::ClientDeclaration {
                kind: Default::default(),
                public_key: vec![9],
                name: "machine fixture".into(),
                features: vec![],
            },
            deadline,
        )
        .await
        .unwrap();
        assert_eq!(connection.compatibility(), Compatibility::Compatible);
        assert!(receiver.await.unwrap().peer_client().is_some());
    });
}

#[test]
fn tiny_stream_buffers_negotiate_without_symmetric_write_deadlock() {
    run(async {
        for capacity in [1, 7, 4096] {
            let (dialer, acceptor) = tokio::io::duplex(capacity);
            let deadline = Instant::now() + Duration::from_secs(3);
            let server_version = VersionInfo {
                product: "future-product".into(),
                ..VersionInfo::default()
            };
            let expected_server = server_version.clone();
            let server = tokio::spawn(async move {
                NegotiatedConnection::accept(acceptor, server_version, deadline)
                    .await
                    .unwrap()
            });
            let client = NegotiatedConnection::connect(dialer, VersionInfo::default(), deadline)
                .await
                .unwrap();
            let server = server.await.unwrap();
            assert_eq!(client.peer_version(), &expected_server);
            assert_eq!(server.peer_version(), &VersionInfo::default());
            assert_eq!(client.compatibility(), Compatibility::Compatible);
            assert_eq!(server.compatibility(), Compatibility::Compatible);
        }
    });
}

#[test]
fn client_declarations_survive_small_buffers_and_invalid_peer_declarations_fail() {
    run(async {
        let declaration = cate_protocol::ClientDeclaration {
            kind: Default::default(),
            public_key: vec![1, 2, 3],
            name: "fixture".into(),
            features: vec!["canvas".into(), "unknownFutureFeature".into()],
        };
        let (client, server) = tokio::io::duplex(1);
        let deadline = Instant::now() + Duration::from_secs(3);
        let task = tokio::spawn(NegotiatedConnection::accept(
            server,
            VersionInfo::default(),
            deadline,
        ));
        let connection = NegotiatedConnection::connect_client(
            client,
            VersionInfo::default(),
            declaration.clone(),
            deadline,
        )
        .await
        .unwrap();
        assert!(connection.peer_client().is_none());
        assert_eq!(
            task.await.unwrap().unwrap().peer_client(),
            Some(&declaration)
        );

        let (mut client, server) = tokio::io::duplex(4096);
        let mut invalid = declaration;
        invalid.name = "bad\nname".into();
        client
            .write_all(
                &encode(&Frame::Control(Message::Hello {
                    version: cate_protocol::HelloInfo {
                        version: VersionInfo::default(),
                        client: Some(invalid),
                        bulk: None,

                        caller: None,
                        tunnel: None,
                        workspace: None,
                        refused: None,
                    },
                }))
                .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            failure(NegotiatedConnection::accept(server, VersionInfo::default(), deadline).await)
                .kind(),
            io::ErrorKind::InvalidData
        );
    });
}

#[test]
fn native_protocol_version_mismatch_retains_a_recovery_only_channel() {
    run(async {
        let (dialer, acceptor) = tokio::io::duplex(1024);
        let deadline = Instant::now() + Duration::from_secs(1);
        let mut newer = VersionInfo::default();
        newer.compatibility += 1;
        let server = tokio::spawn(async move {
            NegotiatedConnection::accept(acceptor, newer, deadline)
                .await
                .unwrap()
        });
        let client = NegotiatedConnection::connect(dialer, VersionInfo::default(), deadline)
            .await
            .unwrap();
        assert_eq!(client.compatibility(), Compatibility::RecoveryOnly);
        assert_eq!(
            server.await.unwrap().compatibility(),
            Compatibility::RecoveryOnly
        );
    });
}

#[test]
fn preserves_coalesced_post_hello_bytes_for_dispatch() {
    run(async {
        let (mut peer, stream) = tokio::io::duplex(4096);
        let mut bytes = encode(&Frame::Control(Message::Hello {
            version: VersionInfo::default().into(),
        }))
        .unwrap()
        .to_vec();
        let expected = Frame::Control(Message::Cancel { id: 9 });
        bytes.extend_from_slice(&encode(&expected).unwrap());
        peer.write_all(&bytes).await.unwrap();
        let connection = NegotiatedConnection::accept(
            stream,
            VersionInfo::default(),
            Instant::now() + Duration::from_secs(1),
        )
        .await
        .unwrap();
        let (mut reader, _) = connection.into_parts();
        assert_eq!(reader.next_frame().await.unwrap(), Some(expected));
    });
}

#[test]
fn rejects_non_hello_foreign_protocol_and_oversized_version_before_replying() {
    run(async {
        let foreign = VersionInfo {
            protocol: "legacy".into(),
            ..VersionInfo::default()
        };
        let oversized = VersionInfo {
            product: "x".repeat(129),
            ..VersionInfo::default()
        };
        let mut invalid_build = VersionInfo::default();
        invalid_build.build.as_mut().unwrap().id = Some("x".repeat(81));
        for frame in [
            Frame::Control(Message::Cancel { id: 1 }),
            Frame::Binary(bytes::Bytes::new()),
            Frame::Control(Message::Hello {
                version: foreign.into(),
            }),
            Frame::Control(Message::Hello {
                version: oversized.into(),
            }),
            Frame::Control(Message::Hello {
                version: invalid_build.into(),
            }),
        ] {
            let (mut peer, stream) = tokio::io::duplex(4096);
            peer.write_all(&encode(&frame).unwrap()).await.unwrap();
            let result = NegotiatedConnection::accept(
                stream,
                VersionInfo::default(),
                Instant::now() + Duration::from_secs(1),
            )
            .await;
            assert_eq!(failure(result).kind(), io::ErrorKind::InvalidData);
            let mut reply = Vec::new();
            peer.read_to_end(&mut reply).await.unwrap();
            assert!(
                reply.is_empty(),
                "acceptor must not reply to an invalid hello"
            );
        }
    });
}

#[test]
fn caller_deadline_and_five_second_cap_close_silent_peers() {
    run(async {
        for seconds in [1, 60] {
            let (stream, mut peer) = tokio::io::duplex(1024);
            let start = Instant::now();
            let result = NegotiatedConnection::accept(
                stream,
                VersionInfo::default(),
                start + Duration::from_secs(seconds),
            )
            .await;
            assert_eq!(failure(result).kind(), io::ErrorKind::TimedOut);
            let elapsed = Instant::now() - start;
            let expected = Duration::from_secs(seconds.min(5));
            // Tokio's timer wheel rounds deadlines to millisecond ticks.
            assert!(elapsed >= expected && elapsed <= expected + Duration::from_millis(2));
            assert_eq!(peer.read(&mut [0]).await.unwrap(), 0);
        }
        let (stream, mut peer) = tokio::io::duplex(1024);
        let result =
            NegotiatedConnection::connect(stream, VersionInfo::default(), Instant::now()).await;
        assert_eq!(failure(result).kind(), io::ErrorKind::TimedOut);
        assert_eq!(
            peer.read(&mut [0]).await.unwrap(),
            0,
            "expired dial must not write a hello"
        );
    });
}

#[test]
fn cancellation_drops_the_connection_instead_of_leaving_a_partial_handshake() {
    run(async {
        let (stream, mut peer) = tokio::io::duplex(1);
        {
            let mut future = pin!(NegotiatedConnection::connect(
                stream,
                VersionInfo::default(),
                Instant::now() + Duration::from_secs(1)
            ));
            let mut context = Context::from_waker(Waker::noop());
            assert!(matches!(future.as_mut().poll(&mut context), Poll::Pending));
        }
        let mut bytes = Vec::new();
        peer.read_to_end(&mut bytes).await.unwrap();
        assert_eq!(
            bytes.len(),
            1,
            "one partial hello byte was written before cancellation"
        );
    });
}

#[test]
fn eof_or_truncated_hello_is_never_negotiated() {
    run(async {
        for input in [b"".as_slice(), b"\x01\x00"] {
            let (mut peer, stream) = tokio::io::duplex(1024);
            peer.write_all(input).await.unwrap();
            peer.shutdown().await.unwrap();
            let result = NegotiatedConnection::accept(
                stream,
                VersionInfo::default(),
                Instant::now() + Duration::from_secs(1),
            )
            .await;
            assert_eq!(failure(result).kind(), io::ErrorKind::UnexpectedEof);
        }
    });
}

#[test]
fn caller_hellos_are_redacted_distinct_from_device_and_bulk_declarations() {
    run(async {
        let token = cate_protocol::CallerToken::new(&"0".repeat(32), [7; 32]).unwrap();
        let (client, server) = tokio::io::duplex(4096);
        let deadline = Instant::now() + Duration::from_secs(2);
        let task = tokio::spawn(NegotiatedConnection::accept(
            server,
            VersionInfo::default(),
            deadline,
        ));
        let connection = NegotiatedConnection::connect_caller(
            client,
            VersionInfo::default(),
            token.clone(),
            deadline,
        )
        .await
        .unwrap();
        assert!(connection.peer_caller().is_none());
        let accepted = task.await.unwrap().unwrap();
        assert!(accepted.peer_client().is_none());
        assert!(accepted.peer_bulk().is_none());
        assert!(accepted.peer_caller().unwrap().as_str() == token.as_str());
        for bulk in [false, true] {
            let (mut peer, server) = tokio::io::duplex(4096);
            let hello = cate_protocol::HelloInfo {
                version: VersionInfo::default(),
                client: Some(cate_protocol::ClientDeclaration {
                    kind: Default::default(),
                    public_key: vec![1],
                    name: "mixed".into(),
                    features: vec![],
                }),
                bulk: if bulk {
                    Some(Box::new(cate_protocol::BulkHandle {
                        ticket: cate_protocol::BulkTicket::from_bytes([0; 16]),
                        descriptor: cate_protocol::BulkDescriptor {
                            id: 1,
                            length: 0,
                            sha256: [0; 32],
                        },
                    }))
                } else {
                    None
                },
                caller: Some(token.clone()),
                tunnel: None,
                workspace: None,
                refused: None,
            };
            assert!(!format!("{hello:?}").contains(token.as_str()));
            peer.write_all(&encode(&Frame::Control(Message::Hello { version: hello })).unwrap())
                .await
                .unwrap();
            assert_eq!(
                failure(
                    NegotiatedConnection::accept(server, VersionInfo::default(), deadline).await
                )
                .kind(),
                io::ErrorKind::InvalidData
            );
        }
    });
}

#[test]
fn an_acceptor_reads_what_a_connection_asks_for_before_it_answers_or_refuses() {
    use cate_protocol::workspaces_rpc::WorkspaceRefusal;
    run(async {
        let workspace = "0123456789abcdef".repeat(2);
        let device = cate_protocol::ClientDeclaration {
            kind: Default::default(),
            public_key: vec![9],
            name: "workspace fixture".into(),
            features: vec![],
        };
        for refusal in [
            None,
            Some(WorkspaceRefusal::Nested {
                id: workspace.clone(),
                root: "/projects/app".into(),
                inside: true,
            }),
        ] {
            let (client, server) = tokio::io::duplex(4096);
            // Longer than a hello may take: opening a workspace is waited for.
            let deadline = Instant::now() + Duration::from_secs(30);
            let acceptor = async {
                let greeting =
                    cate_transport::Greeting::read(server, VersionInfo::default(), deadline)
                        .await
                        .unwrap();
                assert_eq!(greeting.hello().workspace.as_deref(), Some(&*workspace));
                tokio::time::sleep(Duration::from_secs(10)).await;
                match refusal.clone() {
                    None => {
                        greeting.answer(deadline).await.unwrap();
                    }
                    Some(refusal) => greeting.refuse(refusal, deadline).await.unwrap(),
                }
            };
            let dialer = NegotiatedConnection::connect_workspace(
                client,
                VersionInfo::default(),
                device.clone(),
                workspace.clone(),
                deadline,
            );
            let (connected, ()) = tokio::join!(dialer, acceptor);
            match &refusal {
                None => assert_eq!(
                    connected.unwrap().compatibility(),
                    Compatibility::Compatible
                ),
                Some(expected) => assert_eq!(
                    failure(connected)
                        .get_ref()
                        .and_then(|cause| cause.downcast_ref::<WorkspaceRefusal>()),
                    Some(expected)
                ),
            }
        }
    });
}

/// Every kind of stream of a workspace on a machine names it, so the machine
/// can route it.
#[test]
fn resource_streams_name_their_workspace_in_the_hello() {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let device = ClientDeclaration {
                kind: Default::default(),
                public_key: vec![5],
                name: "Laptop".into(),
                features: vec![],
            };
            let workspace = "0".repeat(32);
            let address = cate_transport::LocalAddress::workspace_of_machine(
                "/machine/runtime.sock".into(),
                workspace.clone(),
            );
            let handle = BulkHandle {
                ticket: BulkTicket::from_bytes([1; 16]),
                descriptor: BulkDescriptor {
                    id: 1,
                    length: 0,
                    sha256: [0; 32],
                },
            };
            let deadline = Instant::now() + Duration::from_secs(5);
            for bulk in [true, false] {
                let (client, server) = tokio::io::duplex(4096);
                let acceptor = async {
                    let greeting =
                        cate_transport::Greeting::read(server, VersionInfo::default(), deadline)
                            .await
                            .unwrap();
                    assert_eq!(greeting.hello().workspace.as_deref(), Some(&*workspace));
                    greeting.answer(deadline).await.unwrap();
                };
                let dialer = async {
                    if bulk {
                        NegotiatedConnection::connect_bulk(
                            client,
                            address.hello(),
                            device.clone(),
                            handle.clone(),
                            deadline,
                        )
                        .await
                    } else {
                        NegotiatedConnection::connect_tunnel(
                            client,
                            address.hello(),
                            device.clone(),
                            TunnelTicket::from_bytes([2; 16]),
                            deadline,
                        )
                        .await
                    }
                };
                let (connected, ()) = tokio::join!(dialer, acceptor);
                connected.unwrap();
            }
        });
}
