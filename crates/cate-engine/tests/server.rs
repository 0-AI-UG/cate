#![cfg(unix)]

use cate_engine::{EngineConfig, LocalServeReport, VersionService};
use cate_protocol::{Message, MethodScope, MethodSpec, Reply, RpcErrorCode, VersionInfo};
use cate_test_support::TestRun;
use cate_transport::{
    Frame, FrameReader, FrameWriter, NegotiatedConnection, RpcRequest, RpcService, connect_local,
};
use std::{
    fs,
    future::{Future, pending},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, ReadHalf, WriteHalf},
    net::UnixStream,
    sync::{Notify, oneshot},
    task::JoinHandle,
    time::{Instant, timeout},
};

type Peer = (
    FrameReader<ReadHalf<UnixStream>>,
    FrameWriter<WriteHalf<UnixStream>>,
);

fn run(test: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .unwrap()
        .block_on(async {
            timeout(Duration::from_secs(20), test).await.unwrap();
        });
}
fn fixture() -> (TestRun, EngineConfig) {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root().join("project");
    fs::create_dir(&root).unwrap();
    let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
    (fixture, config)
}
fn serve<H: RpcService>(
    config: &EngineConfig,
    service: Arc<H>,
) -> (
    oneshot::Sender<()>,
    JoinHandle<std::io::Result<LocalServeReport>>,
) {
    let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
    let (stop, stopped) = oneshot::channel();
    let task = tokio::spawn(endpoint.serve_local_recovery(service, async {
        let _ = stopped.await;
    }));
    (stop, task)
}
async fn peer(config: &EngineConfig, version: VersionInfo) -> Peer {
    let stream = connect_local(&config.runtime.socket()).await.unwrap();
    NegotiatedConnection::connect(stream, version, Instant::now() + Duration::from_secs(2))
        .await
        .unwrap()
        .into_parts()
}
async fn request(peer: &mut Peer, id: u64, method: &str) -> Reply {
    peer.1
        .enqueue(&Frame::Control(Message::Request {
            id,
            method: method.into(),
            params: serde_json::Value::Null,
        }))
        .unwrap();
    peer.1.flush().await.unwrap();
    match peer.0.next_frame().await.unwrap().unwrap() {
        Frame::Control(Message::Response {
            id: received,
            reply,
        }) => {
            assert_eq!(received, id);
            reply
        }
        other => panic!("unexpected reply: {other:?}"),
    }
}

#[test]
fn version_peers_and_malformed_connections_are_isolated_and_shutdown_releases_the_endpoint() {
    run(async {
        let (_fixture, config) = fixture();
        let (stop, server) = serve(&config, Arc::new(VersionService));
        let mut malformed = connect_local(&config.runtime.socket()).await.unwrap();
        tokio::io::AsyncWriteExt::write_all(&mut malformed, &[99, 0, 0, 0, 0])
            .await
            .unwrap();
        assert_eq!(malformed.read(&mut [0]).await.unwrap(), 0);
        let expected = Reply::Ok(serde_json::to_value(VersionInfo::default()).unwrap());
        let mut compatible = peer(&config, VersionInfo::default()).await;
        assert_eq!(request(&mut compatible, 1, "version").await, expected);
        let mut mismatch = VersionInfo::default();
        mismatch.compatibility += 1;
        let mut recovery = peer(&config, mismatch).await;
        assert_eq!(request(&mut recovery, 1, "version").await, expected);
        stop.send(()).unwrap();
        let report = server.await.unwrap().unwrap();
        assert_eq!(report.failed, 1);
        assert_eq!(report.closed, 2);
        assert_eq!(compatible.0.next_frame().await.unwrap(), None);
        assert!(!config.runtime.socket().exists());
        assert!(!config.runtime.status_file().exists());
        let _reacquired = config.acquire_local_endpoint().unwrap();
    });
}

struct Probe {
    entered: Notify,
    dropped: Arc<AtomicUsize>,
    workspace_calls: AtomicUsize,
}
struct DropGuard(Arc<AtomicUsize>);
impl Drop for DropGuard {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}
impl RpcService for Probe {
    fn methods(&self) -> &'static [MethodSpec] {
        &[
            MethodSpec {
                name: "wait",
                scope: MethodScope::Recovery,
                timeout_ms: 60000,
            },
            MethodSpec {
                name: "workspace",
                scope: MethodScope::Workspace,
                timeout_ms: 1000,
            },
        ]
    }
    async fn call(&self, request: RpcRequest) -> Reply {
        if request.method == "wait" {
            let _guard = DropGuard(self.dropped.clone());
            self.entered.notify_one();
            pending::<()>().await;
        }
        self.workspace_calls.fetch_add(1, Ordering::SeqCst);
        Reply::Ok(serde_json::Value::Null)
    }
}
fn probe() -> Arc<Probe> {
    Arc::new(Probe {
        entered: Notify::new(),
        dropped: Arc::new(AtomicUsize::new(0)),
        workspace_calls: AtomicUsize::new(0),
    })
}

#[test]
fn pending_peers_cannot_call_workspace_methods_and_shutdown_joins_active_handlers() {
    run(async {
        let (_fixture, config) = fixture();
        let service = probe();
        let (stop, server) = serve(&config, service.clone());
        let mut peer = peer(&config, VersionInfo::default()).await;
        match request(&mut peer, 1, "workspace").await {
            Reply::Error(error) => assert_eq!(error.code, RpcErrorCode::Unauthorized),
            other => panic!("workspace was admitted: {other:?}"),
        }
        assert_eq!(service.workspace_calls.load(Ordering::SeqCst), 0);
        peer.1
            .enqueue(&Frame::Control(Message::Request {
                id: 2,
                method: "wait".into(),
                params: serde_json::Value::Null,
            }))
            .unwrap();
        peer.1.flush().await.unwrap();
        service.entered.notified().await;
        assert!(config.acquire_local_endpoint().is_err());
        stop.send(()).unwrap();
        server.await.unwrap().unwrap();
        assert_eq!(service.dropped.load(Ordering::SeqCst), 1);
        assert!(!config.runtime.socket().exists());
        let _reacquired = config.acquire_local_endpoint().unwrap();
    });
}

#[test]
fn cancelling_the_supervisor_cancels_handlers_before_releasing_the_endpoint() {
    run(async {
        let (_fixture, config) = fixture();
        let service = probe();
        let (_stop, server) = serve(&config, service.clone());
        let mut peer = peer(&config, VersionInfo::default()).await;
        peer.1
            .enqueue(&Frame::Control(Message::Request {
                id: 1,
                method: "wait".into(),
                params: serde_json::Value::Null,
            }))
            .unwrap();
        peer.1.flush().await.unwrap();
        service.entered.notified().await;
        server.abort();
        assert!(server.await.unwrap_err().is_cancelled());
        loop {
            match config.acquire_local_endpoint() {
                Ok(_endpoint) => {
                    assert_eq!(service.dropped.load(Ordering::SeqCst), 1);
                    break;
                }
                Err(error) => assert!(matches!(
                    error.kind(),
                    std::io::ErrorKind::AddrInUse | std::io::ErrorKind::AlreadyExists
                )),
            }
            tokio::task::yield_now().await;
        }
    });
}

#[test]
fn connection_capacity_is_bounded_and_excess_peers_close_promptly() {
    run(async {
        let (_fixture, config) = fixture();
        let (stop, server) = serve(&config, Arc::new(VersionService));
        let mut peers = Vec::new();
        for _ in 0..64 {
            peers.push(peer(&config, VersionInfo::default()).await);
        }
        let stream = connect_local(&config.runtime.socket()).await.unwrap();
        assert!(
            NegotiatedConnection::connect(
                stream,
                VersionInfo::default(),
                Instant::now() + Duration::from_secs(1)
            )
            .await
            .is_err()
        );
        assert!(matches!(
            request(&mut peers[0], 1, "version").await,
            Reply::Ok(_)
        ));
        stop.send(()).unwrap();
        let report = server.await.unwrap().unwrap();
        assert_eq!(report.closed, 64);
        assert_eq!(report.rejected_at_capacity, 1);
        assert!(!config.runtime.socket().exists());
    });
}

#[test]
fn stalled_negotiation_expires_without_blocking_other_peers() {
    run(async {
        let (_fixture, config) = fixture();
        let (stop, server) = serve(&config, Arc::new(VersionService));
        let mut stalled = connect_local(&config.runtime.socket()).await.unwrap();
        let mut active = peer(&config, VersionInfo::default()).await;
        assert!(matches!(
            request(&mut active, 1, "version").await,
            Reply::Ok(_)
        ));
        assert_eq!(
            timeout(Duration::from_secs(6), stalled.read(&mut [0]))
                .await
                .unwrap()
                .unwrap(),
            0
        );
        stop.send(()).unwrap();
        let report = server.await.unwrap().unwrap();
        assert_eq!(report.failed, 1);
        assert_eq!(report.closed, 1);
    });
}
