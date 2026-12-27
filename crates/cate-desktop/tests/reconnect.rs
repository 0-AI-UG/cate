#![cfg(unix)]
// Native driver contract fixtures. Actual engine restart is also exercised by
// process_recovery; these peers do not stand in for admission or persistence.
use cate_client::{ConnectionFailure, ReconnectState};
use cate_desktop::{
    LocalDocumentSession, LocalReconnectProgress as Progress, LocalReconnectSession,
};
use cate_model::{ClientId, Document, EpochId};
use cate_protocol::{
    ClientDeclaration, DocumentRpcResult, DocumentSnapshot, DocumentSubscribed, HelloInfo, Message,
    Reply, VersionInfo,
};
use cate_test_support::TestRun;
use cate_transport::{Frame, FrameReader, FrameWriter, LocalListener, NegotiatedConnection};
use std::{
    collections::BTreeMap, future::Future, os::unix::fs::PermissionsExt, path::Path, time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::oneshot,
    time::{Instant, timeout},
};
fn run(test: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            timeout(Duration::from_secs(10), test)
                .await
                .expect("native reconnect deadline");
        });
}
fn declaration() -> ClientDeclaration {
    ClientDeclaration {
        kind: Default::default(),
        public_key: vec![1],
        name: "reconnect fixture".into(),
        features: vec![],
    }
}
fn session() -> LocalDocumentSession {
    LocalDocumentSession::new(ClientId::new("client").unwrap())
}
async fn snapshot<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    read: &mut FrameReader<R>,
    write: &mut FrameWriter<W>,
) {
    let Some(Frame::Control(Message::Request { id, method, params })) =
        read.next_frame().await.unwrap()
    else {
        panic!("missing subscription");
    };
    assert_eq!(method, cate_protocol::document_rpc::SUBSCRIBE);
    let subscribed = DocumentSubscribed {
        subscription: params["subscription"].as_u64().unwrap(),
        snapshot: DocumentSnapshot {
            epoch: EpochId::new("epoch").unwrap(),
            sequence: 0,
            durable_through: 0,
            document: Document::default(),
            client_counters: BTreeMap::new(),
            retired_counters: 0,
            editor_reveals: Default::default(),
            warnings: vec![],
            persistence_problem: None,
        },
    };
    write
        .enqueue(&Frame::Control(Message::Response {
            id,
            reply: Reply::Ok(serde_json::to_value(DocumentRpcResult::Value(subscribed)).unwrap()),
        }))
        .unwrap();
    write.flush().await.unwrap();
}
async fn live(owner: &mut LocalReconnectSession) {
    while !matches!(owner.state(), ReconnectState::Live { .. }) {
        owner.step().await.unwrap();
    }
}
#[test]
fn unsafe_endpoint_blocks_until_explicit_retry_and_stop_ignores_wake() {
    run(async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let endpoint = fixture.root().join("runtime.sock");
        let listener = LocalListener::bind(&endpoint).unwrap();
        std::fs::set_permissions(&endpoint, std::fs::Permissions::from_mode(0o644)).unwrap();
        let mut owner = LocalReconnectSession::new(session(), endpoint.clone(), declaration());
        assert_eq!(owner.step().await.unwrap(), Progress::AttemptStarted);
        assert_eq!(owner.step().await.unwrap(), Progress::ConnectionFailed);
        assert_eq!(
            owner.state(),
            ReconnectState::Blocked {
                reason: ConnectionFailure::Denied
            }
        );
        assert!(owner.failure().is_some());
        assert!(!owner.wake().unwrap());
        assert!(
            timeout(Duration::from_millis(10), owner.step())
                .await
                .is_err()
        );
        std::fs::set_permissions(&endpoint, std::fs::Permissions::from_mode(0o600)).unwrap();
        let server = tokio::spawn(async move {
            let connection = NegotiatedConnection::accept(
                listener.accept().await.unwrap(),
                VersionInfo::default(),
                Instant::now() + Duration::from_secs(5),
            )
            .await
            .unwrap();
            let (mut read, mut write) = connection.into_parts();
            snapshot(&mut read, &mut write).await;
            assert!(read.next_frame().await.unwrap().is_none());
        });
        owner.retry().unwrap();
        assert_eq!(owner.step().await.unwrap(), Progress::AttemptStarted);
        assert_eq!(owner.step().await.unwrap(), Progress::TransportConnected);
        assert!(matches!(
            owner.state(),
            ReconnectState::Synchronizing { .. }
        ));
        assert!(owner.session().core().projection().is_none());
        live(&mut owner).await;
        assert!(owner.failure().is_none());
        owner.stop();
        assert_eq!(owner.state(), ReconnectState::Stopped);
        assert!(!owner.wake().unwrap());
        assert!(
            timeout(Duration::from_millis(10), owner.step())
                .await
                .is_err()
        );
        assert!(
            owner.session().core().projection().is_some(),
            "cached state remains accessible"
        );
        server.await.unwrap();
    });
}
#[test]
fn cancelled_driver_step_retains_the_same_dial_but_explicit_stop_disposes_it() {
    run(async {
        for finish in [false, true] {
            let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
            let endpoint = fixture.root().join("runtime.sock");
            let listener = LocalListener::bind(&endpoint).unwrap();
            let (entered, observed) = oneshot::channel();
            let (release, held) = oneshot::channel();
            let server = tokio::spawn(async move {
                let stream = listener.accept().await.unwrap();
                let (read, write) = tokio::io::split(stream);
                let (mut read, mut write) = (FrameReader::new(read), FrameWriter::new(write));
                assert!(matches!(
                    read.next_frame().await.unwrap(),
                    Some(Frame::Control(Message::Hello { .. }))
                ));
                entered.send(()).unwrap();
                if held.await.unwrap() {
                    write
                        .enqueue(&Frame::Control(Message::Hello {
                            version: HelloInfo::from(VersionInfo::default()),
                        }))
                        .unwrap();
                    write.flush().await.unwrap();
                    snapshot(&mut read, &mut write).await;
                }
                assert!(read.next_frame().await.unwrap().is_none());
            });
            let mut owner = LocalReconnectSession::new(session(), endpoint, declaration());
            assert_eq!(owner.step().await.unwrap(), Progress::AttemptStarted);
            tokio::select! {
                () = async { observed.await.unwrap(); } => {},
                result = owner.step() => panic!("dial completed before the native peer answered: {result:?}"),
            }
            if finish {
                release.send(true).unwrap();
                assert_eq!(owner.step().await.unwrap(), Progress::TransportConnected);
                live(&mut owner).await;
                owner.stop();
            } else {
                owner.stop();
                release.send(false).unwrap();
            }
            assert_eq!(owner.state(), ReconnectState::Stopped);
            server.await.unwrap();
        }
    });
}

#[test]
fn stopped_document_owner_retries_as_unavailable_without_guessing_a_deliberate_stop() {
    run(async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let endpoint = fixture.root().join("runtime.sock");
        let listener = LocalListener::bind(&endpoint).unwrap();
        let server = tokio::spawn(async move {
            for stopped in [true, false] {
                let connection = NegotiatedConnection::accept(
                    listener.accept().await.unwrap(),
                    VersionInfo::default(),
                    Instant::now() + Duration::from_secs(5),
                )
                .await
                .unwrap();
                let (mut read, mut write) = connection.into_parts();
                if stopped {
                    let Some(Frame::Control(Message::Request { id, method, .. })) =
                        read.next_frame().await.unwrap()
                    else {
                        panic!("missing subscription");
                    };
                    assert_eq!(method, cate_protocol::document_rpc::SUBSCRIBE);
                    write
                        .enqueue(&Frame::Control(Message::Response {
                            id,
                            reply: Reply::Ok(
                                serde_json::to_value(
                                    DocumentRpcResult::<DocumentSubscribed>::Rejected(
                                        cate_protocol::DocumentCommandError::Stopped,
                                    ),
                                )
                                .unwrap(),
                            ),
                        }))
                        .unwrap();
                    write.flush().await.unwrap();
                } else {
                    snapshot(&mut read, &mut write).await;
                }
                assert!(read.next_frame().await.unwrap().is_none());
            }
        });
        let mut owner = LocalReconnectSession::new(session(), endpoint, declaration());
        loop {
            if owner.step().await.unwrap() == Progress::ConnectionFailed {
                break;
            }
        }
        assert!(matches!(owner.state(), ReconnectState::Waiting { .. }));
        assert!(owner.session().core().projection().is_none());
        assert!(owner.wake().unwrap());
        live(&mut owner).await;
        owner.stop();
        assert!(!owner.wake().unwrap());
        server.await.unwrap();
    });
}

#[test]
fn workspace_stop_notice_requires_the_live_epoch_and_preserves_the_projection() {
    run(async {
        for valid in [true, false] {
            let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
            let endpoint = fixture.root().join("runtime.sock");
            let listener = LocalListener::bind(&endpoint).unwrap();
            let (send, receive) = oneshot::channel::<EpochId>();
            let server = tokio::spawn(async move {
                let connection = NegotiatedConnection::accept(
                    listener.accept().await.unwrap(),
                    VersionInfo::default(),
                    Instant::now() + Duration::from_secs(5),
                )
                .await
                .unwrap();
                let (mut read, mut write) = connection.into_parts();
                snapshot(&mut read, &mut write).await;
                let epoch = receive.await.unwrap();
                write
                    .enqueue(&Frame::Control(Message::RuntimeStopped(
                        cate_protocol::runtime_rpc::RuntimeStopped { epoch },
                    )))
                    .unwrap();
                write.flush().await.unwrap();
                while read.next_frame().await.unwrap().is_some() {}
            });
            let mut owner = LocalReconnectSession::new(session(), endpoint, declaration());
            live(&mut owner).await;
            let epoch = EpochId::new(if valid { "epoch" } else { "wrong-epoch" }).unwrap();
            send.send(epoch.clone()).unwrap();
            let event = loop {
                let event = owner.step().await.unwrap();
                if !matches!(event, Progress::Document(_)) {
                    break event;
                }
            };
            if valid {
                assert_eq!(event, Progress::RuntimeStopped);
                assert_eq!(owner.state(), ReconnectState::Stopped);
                assert_eq!(owner.stopped_runtime().unwrap().epoch, epoch);
            } else {
                assert_eq!(event, Progress::ConnectionFailed);
                assert_eq!(
                    owner.state(),
                    ReconnectState::Blocked {
                        reason: ConnectionFailure::Protocol
                    }
                );
                assert!(owner.stopped_runtime().is_none());
            }
            assert!(!owner.wake().unwrap());
            assert!(owner.session().core().projection().is_some());
            server.await.unwrap();
        }
    });
}

#[test]
fn enabled_presence_keeps_reconnect_synchronizing_until_both_snapshots_validate() {
    run(async {
        use cate_protocol::presence_rpc::{self as presence, PresenceCursor, PresenceSnapshot};
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let endpoint = fixture.root().join("runtime.sock");
        let listener = LocalListener::bind(&endpoint).unwrap();
        let (release, held) = oneshot::channel();
        let server = tokio::spawn(async move {
            let connection = NegotiatedConnection::accept(
                listener.accept().await.unwrap(),
                VersionInfo::default(),
                Instant::now() + Duration::from_secs(5),
            )
            .await
            .unwrap();
            let (mut read, mut write) = connection.into_parts();
            snapshot(&mut read, &mut write).await;
            let Some(Frame::Control(Message::Request { id, method, .. })) =
                read.next_frame().await.unwrap()
            else {
                panic!("missing presence request")
            };
            assert_eq!(method, presence::POLL);
            held.await.unwrap();
            write
                .enqueue(&Frame::Control(Message::Response {
                    id,
                    reply: Reply::Ok(
                        serde_json::to_value(PresenceSnapshot {
                            cursor: PresenceCursor {
                                epoch: EpochId::new("epoch").unwrap(),
                                revision: 0,
                            },
                            connection: 1,
                            local_device: "1".repeat(64),
                            observed_at_ms: 0,
                            entries: vec![],
                        })
                        .unwrap(),
                    ),
                }))
                .unwrap();
            write.flush().await.unwrap();
            while read.next_frame().await.unwrap().is_some() {}
        });
        let mut owner = LocalReconnectSession::new(session(), endpoint, declaration());
        owner.enable_presence().unwrap();
        while owner.session().core().state() != cate_client::DocumentConnectionState::Live {
            owner.step().await.unwrap();
        }
        assert!(matches!(
            owner.state(),
            ReconnectState::Synchronizing { .. }
        ));
        assert!(!owner.session().synchronized());
        release.send(()).unwrap();
        live(&mut owner).await;
        assert!(owner.session().synchronized());
        owner.stop();
        assert!(
            owner
                .session()
                .presence()
                .unwrap()
                .projection()
                .snapshot()
                .is_none()
        );
        server.await.unwrap();
    });
}
