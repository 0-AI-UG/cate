use cate_protocol::runtime_rpc::RuntimeStopped;
use cate_protocol::{
    Compatibility, Message, MethodScope, MethodSpec, Reply, RpcErrorCode, RpcMethod, VersionInfo,
};
use cate_transport::{
    Admission, Frame, FrameReader, FrameWriter, NegotiatedConnection, RpcRequest, RpcService,
    RpcSession,
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    future::{Future, pending},
    io,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{DuplexStream, ReadHalf, WriteHalf},
    task::JoinHandle,
    time::Instant,
};

enum Read {}
const READ_NAME: &str = "test.read";

impl RpcMethod for Read {
    type Params = HashMap<String, String>;
    type Output = String;
    const SPEC: MethodSpec = MethodSpec {
        name: READ_NAME,
        scope: MethodScope::Workspace,
        timeout_ms: 1000,
    };
}

const METHODS: &[MethodSpec] = &[
    Read::SPEC,
    MethodSpec {
        name: "public",
        scope: MethodScope::Recovery,
        timeout_ms: 1000,
    },
    MethodSpec {
        name: "echo",
        scope: MethodScope::ExternalApi,
        timeout_ms: 1000,
    },
    MethodSpec {
        name: "workspace",
        scope: MethodScope::Workspace,
        timeout_ms: 1000,
    },
    MethodSpec {
        name: "host",
        scope: MethodScope::WorkspaceHost,
        timeout_ms: 1000,
    },
    MethodSpec {
        name: "slow",
        scope: MethodScope::Workspace,
        timeout_ms: 10000,
    },
    MethodSpec {
        name: "deadline",
        scope: MethodScope::Workspace,
        timeout_ms: 10,
    },
    MethodSpec {
        name: "prepare",
        scope: MethodScope::Workspace,
        timeout_ms: 1000,
    },
    MethodSpec {
        name: "observePrepared",
        scope: MethodScope::Workspace,
        timeout_ms: 1000,
    },
    MethodSpec {
        name: "replyError",
        scope: MethodScope::Workspace,
        timeout_ms: 1000,
    },
    MethodSpec {
        name: "oversized",
        scope: MethodScope::Workspace,
        timeout_ms: 1000,
    },
    MethodSpec {
        name: "bulk",
        scope: MethodScope::Workspace,
        timeout_ms: 1000,
    },
];

#[derive(Default)]
struct Service {
    calls: AtomicUsize,
    prepared: AtomicUsize,
    dropped: Arc<AtomicUsize>,
}
struct Guard(Arc<AtomicUsize>);
impl Drop for Guard {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}
impl RpcService for Service {
    fn methods(&self) -> &'static [MethodSpec] {
        METHODS
    }
    async fn call(&self, request: RpcRequest) -> Reply {
        self.calls.fetch_add(1, Ordering::SeqCst);
        match request.method {
            READ_NAME => {
                let params = Read::decode_params(request.params).unwrap();
                Read::reply(&format!("contents of {}", params["path"])).unwrap()
            }
            "slow" | "deadline" => {
                let _guard = Guard(self.dropped.clone());
                pending::<()>().await;
                Reply::Ok(Value::Null)
            }
            "prepare" => {
                let receipt = request.params["id"].as_u64().unwrap() as usize;
                self.prepared.store(receipt, Ordering::SeqCst);
                Reply::Ok(json!({"prepared": receipt}))
            }
            "observePrepared" => {
                Reply::Ok(json!({"observed": self.prepared.load(Ordering::SeqCst)}))
            }
            "replyError" => Reply::Error(if request.params["id"] == 1 {
                cate_protocol::RpcError {
                    code: RpcErrorCode::Gone,
                    message: "no such panel".into(),
                }
            } else {
                cate_protocol::RpcError {
                    code: RpcErrorCode::Internal,
                    message: "disk operation failed".into(),
                }
            }),
            "oversized" => Reply::Ok(json!("x".repeat(1024 * 1024))),
            "bulk" => Reply::Ok(json!("x".repeat(8192))),
            _ => Reply::Ok(request.params),
        }
    }
}

fn run(test: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap()
        .block_on(async {
            tokio::time::pause();
            tokio::time::timeout(Duration::from_secs(120), test)
                .await
                .expect("RPC test deadline");
        });
}
type Reader = FrameReader<ReadHalf<DuplexStream>>;
type Writer = FrameWriter<WriteHalf<DuplexStream>>;

async fn session(
    admission: Admission,
    incompatible: bool,
    capacity: usize,
) -> (Reader, Writer, JoinHandle<io::Result<()>>, Arc<Service>) {
    session_until(admission, incompatible, capacity, pending()).await
}

async fn session_until(
    admission: Admission,
    incompatible: bool,
    capacity: usize,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> (Reader, Writer, JoinHandle<io::Result<()>>, Arc<Service>) {
    session_until_stop(admission, incompatible, capacity, async {
        shutdown.await;
        None
    })
    .await
}

async fn session_until_stop(
    admission: Admission,
    incompatible: bool,
    capacity: usize,
    shutdown: impl Future<Output = Option<RuntimeStopped>> + Send + 'static,
) -> (Reader, Writer, JoinHandle<io::Result<()>>, Arc<Service>) {
    let (client, server) = tokio::io::duplex(capacity);
    let service = Arc::new(Service::default());
    let handler = service.clone();
    let deadline = Instant::now() + Duration::from_secs(1);
    let task = tokio::spawn(async move {
        let connection =
            NegotiatedConnection::accept(server, VersionInfo::default(), deadline).await?;
        RpcSession::new(connection, admission, handler)?
            .serve_until_runtime_stop(shutdown)
            .await
    });
    let mut version = VersionInfo::default();
    if incompatible {
        version.compatibility += 1;
    }
    let connection = NegotiatedConnection::connect(client, version, deadline)
        .await
        .unwrap();
    let (reader, writer) = connection.into_parts();
    (reader, writer, task, service)
}

#[test]
fn terminal_stop_notice_reaches_only_admitted_compatible_workspace_control_streams() {
    run(async {
        let (stop, observed) = tokio::sync::watch::channel(None);
        let mut peers = Vec::new();
        for (admission, incompatible) in [
            (Admission::WorkspaceClient, false),
            (Admission::WorkspaceClient, false),
            (Admission::Pending, false),
            (Admission::ApiCaller, false),
            (Admission::WorkspaceClient, true),
        ] {
            let mut observed = observed.clone();
            let (reader, writer, task, _) =
                session_until_stop(admission, incompatible, 4096, async move {
                    observed.changed().await.unwrap();
                    observed.borrow_and_update().clone()
                })
                .await;
            peers.push((
                admission == Admission::WorkspaceClient && !incompatible,
                reader,
                writer,
                task,
            ));
        }
        let notice: RuntimeStopped =
            serde_json::from_value(json!({"epoch": "stopped-epoch"})).unwrap();
        stop.send(Some(notice.clone())).unwrap();
        for (admitted, mut reader, _live_writer, task) in peers {
            if admitted {
                assert_eq!(
                    reader.next_frame().await.unwrap(),
                    Some(Frame::Control(Message::RuntimeStopped(notice.clone())))
                );
            }
            assert_eq!(reader.next_frame().await.unwrap(), None);
            task.await.unwrap().unwrap();
        }
    });
}

#[test]
fn terminal_stop_notice_does_not_hold_shutdown_for_a_stalled_writer() {
    run(async {
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let (_reader, mut writer, task, service) =
            session_until_stop(Admission::WorkspaceClient, false, 64, async {
                stopped.await.unwrap()
            })
            .await;
        request(&mut writer, 1, "bulk").await;
        while service.calls.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
        // With paused time, the response writer reaches backpressure before
        // this timer advances. The peer never reads from its half of the stream.
        tokio::time::sleep(Duration::from_millis(1)).await;
        let notice = serde_json::from_value(json!({"epoch": "stopped-epoch"})).unwrap();
        stop.send(Some(notice)).unwrap();
        let error = tokio::time::timeout(Duration::from_secs(6), task)
            .await
            .expect("shutdown must bound delivery time")
            .unwrap()
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert_eq!(Arc::strong_count(&service), 1);
    });
}

#[test]
fn cooperative_shutdown_interrupts_response_backpressure_and_joins_the_writer() {
    run(async {
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let (_reader, mut writer, task, service) =
            session_until(Admission::WorkspaceClient, false, 64, async {
                let _ = stopped.await;
            })
            .await;
        // One blocked writer plus four queued replies makes the sixth reply
        // wait for queue capacity while the client deliberately does not read.
        for id in 1..=6 {
            request(&mut writer, id, "bulk").await;
        }
        while service.calls.load(Ordering::SeqCst) < 6 {
            tokio::task::yield_now().await;
        }
        stop.send(()).unwrap();
        tokio::time::timeout(Duration::from_millis(1), task)
            .await
            .expect("shutdown must interrupt the five-second write wait")
            .unwrap()
            .unwrap();
        assert_eq!(
            Arc::strong_count(&service),
            1,
            "writer and handler contexts must be released"
        );
    });
}

async fn request(writer: &mut Writer, id: u64, method: &str) {
    writer
        .enqueue(&Frame::Control(Message::Request {
            id,
            method: method.into(),
            params: json!({"id": id}),
        }))
        .unwrap();
    writer.flush().await.unwrap();
}
async fn response(reader: &mut Reader) -> (u64, Reply) {
    match reader.next_frame().await.unwrap().unwrap() {
        Frame::Control(Message::Response { id, reply }) => (id, reply),
        other => panic!("unexpected reply: {other:?}"),
    }
}
fn code(reply: &Reply) -> Option<RpcErrorCode> {
    match reply {
        Reply::Ok(_) => None,
        Reply::Error(error) => Some(error.code),
    }
}
async fn observed(counter: &AtomicUsize, expected: usize) {
    for _ in 0..100 {
        if counter.load(Ordering::SeqCst) == expected {
            return;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(counter.load(Ordering::SeqCst), expected);
}

#[test]
fn release_versions_negotiate_and_dispatch_by_wire_compatibility() {
    run(async {
        let client_version = VersionInfo {
            product: "1.0.0".into(),
            ..VersionInfo::default()
        };
        for (product, compatible) in [
            ("2.1.0-beta.8", true),
            ("1.0.1", false),
            ("1.0.0-beta.1", false),
            ("0.9.0", false),
        ] {
            let server_version = VersionInfo {
                product: product.into(),
                compatibility: client_version.compatibility + u32::from(!compatible),
                ..client_version.clone()
            };
            let (client, server) = tokio::io::duplex(64);
            let deadline = Instant::now() + Duration::from_secs(1);
            let offered_version = server_version.clone();
            let task = tokio::spawn(async move {
                let connection =
                    NegotiatedConnection::accept(server, offered_version, deadline).await?;
                RpcSession::new(
                    connection,
                    Admission::WorkspaceClient,
                    Arc::new(Service::default()),
                )?
                .serve()
                .await
            });
            let connection =
                NegotiatedConnection::connect(client, client_version.clone(), deadline)
                    .await
                    .unwrap();
            assert_eq!(connection.peer_version(), &server_version);
            assert_eq!(
                connection.compatibility() == Compatibility::Compatible,
                compatible
            );
            let (mut reader, mut writer) = connection.into_parts();
            writer
                .enqueue(&Frame::Control(
                    Read::request(1, &HashMap::from([("path".into(), "/a".into())])).unwrap(),
                ))
                .unwrap();
            writer.flush().await.unwrap();
            let (id, reply) = response(&mut reader).await;
            assert_eq!(id, 1);
            if compatible {
                let Reply::Ok(value) = reply else {
                    panic!("the typed read was refused: {reply:?}")
                };
                assert_eq!(Read::decode_output(value).unwrap(), "contents of /a");
            } else {
                assert_eq!(code(&reply), Some(RpcErrorCode::Incompatible));
            }
            request(&mut writer, 2, "public").await;
            assert_eq!(
                response(&mut reader).await,
                (2, Reply::Ok(json!({"id": 2})))
            );
            drop((reader, writer));
            task.await.unwrap().unwrap();
        }
    });
}

#[test]
fn enforces_admission_caller_isolation_and_recovery_scope_before_calling_handlers() {
    run(async {
        for (admission, incompatible, expected) in [
            (
                Admission::Pending,
                false,
                [
                    None,
                    Some(RpcErrorCode::Unauthorized),
                    Some(RpcErrorCode::Unauthorized),
                    Some(RpcErrorCode::Unauthorized),
                ],
            ),
            (
                Admission::ApiCaller,
                false,
                [
                    None,
                    None,
                    Some(RpcErrorCode::Unauthorized),
                    Some(RpcErrorCode::Unauthorized),
                ],
            ),
            (
                Admission::WorkspaceClient,
                false,
                [None, None, None, Some(RpcErrorCode::Unauthorized)],
            ),
            (
                Admission::HostWorkspaceClient,
                false,
                [None, None, None, None],
            ),
            (
                Admission::WorkspaceClient,
                true,
                [
                    None,
                    Some(RpcErrorCode::Incompatible),
                    Some(RpcErrorCode::Incompatible),
                    Some(RpcErrorCode::Incompatible),
                ],
            ),
            (
                Admission::HostWorkspaceClient,
                true,
                [
                    None,
                    Some(RpcErrorCode::Incompatible),
                    Some(RpcErrorCode::Incompatible),
                    Some(RpcErrorCode::Incompatible),
                ],
            ),
        ] {
            let (mut reader, mut writer, task, service) =
                session(admission, incompatible, 4096).await;
            for (index, method) in ["public", "echo", "workspace", "host"].iter().enumerate() {
                request(&mut writer, index as u64 + 1, method).await;
            }
            let mut replies = HashMap::new();
            for _ in 0..4 {
                let (id, reply) = response(&mut reader).await;
                replies.insert(id, reply);
            }
            for (index, expected) in expected.iter().enumerate() {
                assert_eq!(code(&replies[&(index as u64 + 1)]), *expected);
            }
            assert_eq!(
                service.calls.load(Ordering::SeqCst),
                expected.iter().filter(|value| value.is_none()).count()
            );
            drop(reader);
            drop(writer);
            task.await.unwrap().unwrap();
        }
    });
}

#[test]
fn deadlines_cancel_the_handler_future_and_keep_the_connection_usable() {
    run(async {
        let (mut reader, mut writer, task, service) =
            session(Admission::WorkspaceClient, false, 4096).await;
        request(&mut writer, 1, "deadline").await;
        let (id, reply) = response(&mut reader).await;
        assert_eq!(id, 1);
        assert_eq!(code(&reply), Some(RpcErrorCode::DeadlineExceeded));
        assert_eq!(service.dropped.load(Ordering::SeqCst), 1);
        request(&mut writer, 2, "echo").await;
        assert_eq!(
            response(&mut reader).await,
            (2, Reply::Ok(json!({"id": 2})))
        );
        drop(reader);
        drop(writer);
        task.await.unwrap().unwrap();
    });
}

#[test]
fn explicit_cancel_and_disconnect_drop_active_handler_futures() {
    run(async {
        let (mut reader, mut writer, task, service) =
            session(Admission::WorkspaceClient, false, 4096).await;
        request(&mut writer, 1, "slow").await;
        observed(&service.calls, 1).await;
        writer
            .enqueue(&Frame::Control(Message::Cancel { id: 1 }))
            .unwrap();
        writer.flush().await.unwrap();
        let (id, reply) = response(&mut reader).await;
        assert_eq!(id, 1);
        assert_eq!(code(&reply), Some(RpcErrorCode::Cancelled));
        observed(&service.dropped, 1).await;
        request(&mut writer, 2, "slow").await;
        observed(&service.calls, 2).await;
        drop(reader);
        drop(writer);
        task.await.unwrap().unwrap();
        observed(&service.dropped, 2).await;
    });
}

#[test]
fn in_flight_work_is_bounded_and_overload_never_calls_another_handler() {
    run(async {
        let (mut reader, mut writer, task, service) =
            session(Admission::WorkspaceClient, false, 4096).await;
        const IN_FLIGHT: usize = cate_protocol::MAX_OPEN_REQUESTS;
        let overload = IN_FLIGHT as u64 + 1;
        for id in 1..=overload {
            request(&mut writer, id, "slow").await;
        }
        let (id, reply) = response(&mut reader).await;
        assert_eq!(id, overload);
        assert_eq!(code(&reply), Some(RpcErrorCode::ResourceExhausted));
        observed(&service.calls, IN_FLIGHT).await;
        drop(reader);
        drop(writer);
        task.await.unwrap().unwrap();
        observed(&service.dropped, IN_FLIGHT).await;
    });
}

#[test]
fn unknown_method_and_oversized_response_are_explicit_errors() {
    run(async {
        let (mut reader, mut writer, task, service) =
            session(Admission::WorkspaceClient, false, 4096).await;
        for (id, name) in [(1, "test.nope"), (2, "ghost.read"), (3, "test.missing")] {
            request(&mut writer, id, name).await;
            let (replied, reply) = response(&mut reader).await;
            assert_eq!(replied, id);
            assert_eq!(code(&reply), Some(RpcErrorCode::MethodNotFound));
        }
        assert_eq!(service.calls.load(Ordering::SeqCst), 0);
        request(&mut writer, 4, "oversized").await;
        assert_eq!(
            code(&response(&mut reader).await.1),
            Some(RpcErrorCode::ResourceExhausted)
        );
        request(&mut writer, 5, "echo").await;
        assert_eq!(
            response(&mut reader).await,
            (5, Reply::Ok(json!({"id": 5})))
        );
        drop(reader);
        drop(writer);
        task.await.unwrap().unwrap();
    });
}

#[test]
fn replayed_request_id_closes_the_session_without_running_the_request_twice() {
    run(async {
        let (reader, mut writer, task, service) =
            session(Admission::WorkspaceClient, false, 4096).await;
        request(&mut writer, 5, "slow").await;
        observed(&service.calls, 1).await;
        request(&mut writer, 5, "echo").await;
        assert_eq!(
            task.await.unwrap().unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(service.calls.load(Ordering::SeqCst), 1);
        observed(&service.dropped, 1).await;
        drop(reader);
    });
}

#[test]
fn stalled_response_reader_has_a_bounded_write_deadline() {
    run(async {
        let (_reader, mut writer, task, _) = session(Admission::WorkspaceClient, false, 64).await;
        request(&mut writer, 1, "bulk").await;
        assert_eq!(
            task.await.unwrap().unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
    });
}

#[test]
fn cancelling_the_session_future_drops_its_handler_tasks() {
    run(async {
        let (mut reader, mut writer, task, service) =
            session(Admission::WorkspaceClient, false, 4096).await;
        request(&mut writer, 1, "slow").await;
        observed(&service.calls, 1).await;
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        observed(&service.dropped, 1).await;
        assert_eq!(reader.next_frame().await.unwrap(), None);
    });
}

#[test]
fn completion_racing_cancel_has_only_one_response_for_the_request() {
    run(async {
        let (mut reader, mut writer, task, _) =
            session(Admission::WorkspaceClient, false, 4096).await;
        request(&mut writer, 1, "echo").await;
        writer
            .enqueue(&Frame::Control(Message::Cancel { id: 1 }))
            .unwrap();
        writer.flush().await.unwrap();
        request(&mut writer, 2, "echo").await;
        let mut replies = HashMap::new();
        for _ in 0..2 {
            let (id, reply) = response(&mut reader).await;
            assert!(
                replies.insert(id, reply).is_none(),
                "a request cannot complete twice"
            );
        }
        assert!(replies.contains_key(&1));
        assert_eq!(replies[&2], Reply::Ok(json!({"id": 2})));
        // Any stale completion of request 1 must not appear before this marker.
        request(&mut writer, 3, "echo").await;
        assert_eq!(response(&mut reader).await.0, 3);
        drop(reader);
        drop(writer);
        task.await.unwrap().unwrap();
    });
}

#[test]
fn invalid_frame_directions_close_without_calling_a_handler() {
    run(async {
        for frame in [
            Frame::Binary(bytes::Bytes::new()),
            Frame::Control(Message::Hello {
                version: VersionInfo::default().into(),
            }),
            Frame::Control(Message::Response {
                id: 1,
                reply: Reply::Ok(Value::Null),
            }),
            Frame::Control(Message::Bulk {
                control: cate_protocol::BulkControl::Ready {
                    id: 1,
                    window_bytes: cate_protocol::BULK_WINDOW_BYTES,
                },
            }),
        ] {
            let (_reader, mut writer, task, service) =
                session(Admission::WorkspaceClient, false, 4096).await;
            writer.enqueue(&frame).unwrap();
            writer.flush().await.unwrap();
            assert_eq!(
                task.await.unwrap().unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
            assert_eq!(service.calls.load(Ordering::SeqCst), 0);
        }
    });
}

#[test]
fn blocked_response_on_one_connection_does_not_block_another_connection() {
    run(async {
        let (_blocked_reader, mut blocked_writer, blocked_task, _) =
            session(Admission::WorkspaceClient, false, 64).await;
        request(&mut blocked_writer, 1, "bulk").await;
        let start = Instant::now();
        let (mut reader, mut writer, task, _) =
            session(Admission::WorkspaceClient, false, 4096).await;
        request(&mut writer, 1, "echo").await;
        assert_eq!(
            response(&mut reader).await,
            (1, Reply::Ok(json!({"id": 1})))
        );
        assert!(Instant::now() - start < Duration::from_secs(5));
        drop(reader);
        drop(writer);
        task.await.unwrap().unwrap();
        assert_eq!(
            blocked_task.await.unwrap().unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
    });
}

#[test]
fn a_negotiated_rpc_session_rejects_duplicate_method_registration_before_dispatch() {
    struct Duplicate(AtomicUsize);
    impl RpcService for Duplicate {
        fn methods(&self) -> &'static [MethodSpec] {
            use cate_protocol::{RpcMethod, external_api::Panels};
            &[Panels::SPEC, Panels::SPEC]
        }

        async fn call(&self, _: RpcRequest) -> Reply {
            self.0.fetch_add(1, Ordering::SeqCst);
            Reply::Ok(Value::Null)
        }
    }

    run(async {
        let (client, server) = tokio::io::duplex(16 * 1024);
        let service = Arc::new(Duplicate(AtomicUsize::new(0)));
        let deadline = Instant::now() + Duration::from_secs(1);
        let task = tokio::spawn(async move {
            NegotiatedConnection::accept(server, VersionInfo::default(), deadline).await
        });
        let client = NegotiatedConnection::connect(client, VersionInfo::default(), deadline)
            .await
            .unwrap();
        let server = task.await.unwrap().unwrap();
        let result = RpcSession::new(server, Admission::ApiCaller, Arc::clone(&service));
        let error = result.err().expect("second registration must be rejected");
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(error.to_string().contains("duplicate RPC method"));
        assert_eq!(service.0.load(Ordering::SeqCst), 0);
        drop(client);
    });
}

#[test]
fn a_pipelined_mutation_starts_before_the_following_observation() {
    run(async {
        let (mut reader, mut writer, task, service) =
            session(Admission::WorkspaceClient, false, 4096).await;
        request(&mut writer, 1, "prepare").await;
        request(&mut writer, 2, "observePrepared").await;
        let replies: HashMap<_, _> = [response(&mut reader).await, response(&mut reader).await]
            .into_iter()
            .collect();
        assert_eq!(replies[&1], Reply::Ok(json!({"prepared": 1})));
        assert_eq!(replies[&2], Reply::Ok(json!({"observed": 1})));
        assert_eq!(service.calls.load(Ordering::SeqCst), 2);
        drop((reader, writer));
        task.await.unwrap().unwrap();
    });
}

#[test]
fn typed_resource_errors_and_internal_failures_survive_the_native_reply_boundary() {
    run(async {
        let (mut reader, mut writer, task, _) =
            session(Admission::WorkspaceClient, false, 4096).await;
        for (id, code, message) in [
            (1, RpcErrorCode::Gone, "no such panel"),
            (2, RpcErrorCode::Internal, "disk operation failed"),
        ] {
            request(&mut writer, id, "replyError").await;
            assert_eq!(
                response(&mut reader).await,
                (
                    id,
                    Reply::Error(cate_protocol::RpcError {
                        code,
                        message: message.into()
                    })
                )
            );
        }
        drop((reader, writer));
        task.await.unwrap().unwrap();
    });
}
