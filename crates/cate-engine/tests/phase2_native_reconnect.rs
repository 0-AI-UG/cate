#![cfg(unix)]

use cate_client::{ConnectionFailure, PresenceView, ReconnectState};
use cate_desktop::{LocalDocumentSession, LocalReconnectProgress, LocalReconnectSession};
use cate_engine::EngineConfig;
use cate_model::ClientId;
use cate_protocol::{
    ClientDeclaration, ClientFeature, MethodSpec, Reply, RpcError, RpcErrorCode, VersionInfo,
    presence_rpc::Attention,
};
use cate_test_support::TestRun;
use cate_transport::{
    Admission, LocalListener, NegotiatedConnection, RpcRequest, RpcService, RpcSession,
    connect_local,
};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::oneshot,
    task::JoinSet,
    time::{Instant, timeout},
};

fn desktop(path: PathBuf) -> LocalReconnectSession {
    LocalReconnectSession::new(
        LocalDocumentSession::new(ClientId::new("legacy-reconnect").unwrap()),
        path,
        ClientDeclaration {
            public_key: vec![111],
            name: "desktop reconnect fixture".into(),
            features: vec!["canvas".into()],
        },
    )
}

async fn live(client: &mut LocalReconnectSession) -> cate_client::ConnectionAttempt {
    timeout(Duration::from_secs(8), async {
        loop {
            if let ReconnectState::Live { attempt } = client.state() {
                return attempt;
            }
            client.step().await.unwrap();
        }
    })
    .await
    .expect("desktop did not synchronize the workspace")
}

#[tokio::test(start_paused = true)]
async fn retry_while_offline_starts_a_new_dial_before_automatic_backoff() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let mut client = desktop(fixture.root().join("absent.sock"));
    assert_eq!(
        client.step().await.unwrap(),
        LocalReconnectProgress::AttemptStarted
    );
    let ReconnectState::Connecting { attempt: first } = client.state() else {
        panic!("the first dial must be observable");
    };
    assert_eq!(
        client.step().await.unwrap(),
        LocalReconnectProgress::ConnectionFailed
    );
    assert!(matches!(client.state(), ReconnectState::Waiting { .. }));

    let requested = Instant::now();
    client.retry().unwrap();
    assert_eq!(
        client.step().await.unwrap(),
        LocalReconnectProgress::AttemptStarted
    );
    let ReconnectState::Connecting { attempt: second } = client.state() else {
        panic!("an explicit retry must show that it is dialing");
    };
    assert_ne!(second, first);
    assert_eq!(Instant::now(), requested);
    assert_eq!(
        client.step().await.unwrap(),
        LocalReconnectProgress::ConnectionFailed
    );
    assert!(matches!(client.state(), ReconnectState::Waiting { .. }));
    client.stop();
}

#[tokio::test]
async fn an_admitted_workspace_exposes_typed_runtime_calls_and_retires_them_on_close() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let workspace = fixture.root().join("project");
    fs::create_dir(&workspace).unwrap();
    let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
    let runtime = config.start_local_terminals().await.unwrap();
    let epoch = runtime.endpoint().epoch().clone();
    let (stop, stopped) = oneshot::channel();
    let runtime = tokio::spawn(runtime.serve(async {
        let _ = stopped.await;
    }));
    let mut client = desktop(config.runtime.socket());
    assert!(client.session().peer_version().is_none());
    assert!(client.runtime_lifetime_policy().await.is_err());

    assert!(client.enable_presence().unwrap());
    live(&mut client).await;
    assert_eq!(
        client.session().peer_version(),
        Some(&VersionInfo::default())
    );
    assert!(client.connection_problem().is_none());
    assert_eq!(client.runtime_lifetime_policy().await.unwrap().epoch, epoch);
    client
        .publish_presence(
            PresenceView {
                viewed: Default::default(),
                focused: None,
                attention: Attention::Active,
            },
            false,
        )
        .unwrap();
    timeout(Duration::from_secs(5), async {
        loop {
            let snapshot = client.session().presence().unwrap().projection().snapshot();
            if let Some(snapshot) = snapshot
                && let Some(local) = snapshot
                    .entries
                    .iter()
                    .find(|entry| entry.connection == snapshot.connection)
            {
                assert_eq!(local.features, [ClientFeature::Canvas].into());
                assert!(!local.features.contains(&ClientFeature::Camera));
                break;
            }
            client.step().await.unwrap();
        }
    })
    .await
    .expect("the admitted client must observe its declared feature set");

    client.stop();
    assert_eq!(client.state(), ReconnectState::Stopped);
    assert!(client.session().peer_version().is_none());
    assert!(client.runtime_lifetime_policy().await.is_err());
    assert!(!client.wake().unwrap());
    stop.send(()).unwrap();
    runtime.await.unwrap().unwrap();
}

struct RefuseDevice;

impl RpcService for RefuseDevice {
    fn methods(&self) -> &'static [MethodSpec] {
        cate_protocol::workspace_rpc::METHODS
    }

    async fn call(&self, _: RpcRequest) -> Reply {
        Reply::Error(RpcError {
            code: RpcErrorCode::Unauthorized,
            message: "unknown device".into(),
        })
    }
}

#[tokio::test]
async fn a_refused_desktop_attachment_does_not_dial_again_until_explicit_retry() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let path = fixture.root().join("refused.sock");
    let listener = LocalListener::bind(&path).unwrap();
    let mut tasks = JoinSet::new();
    let connections = Arc::new(AtomicUsize::new(0));
    tasks.spawn({
        let accepted = connections.clone();
        async move {
            loop {
                let stream = listener.accept().await.unwrap();
                accepted.fetch_add(1, Ordering::SeqCst);
                let negotiated = NegotiatedConnection::accept(
                    stream,
                    VersionInfo::default(),
                    Instant::now() + Duration::from_secs(3),
                )
                .await
                .unwrap();
                let _ = RpcSession::new(
                    negotiated,
                    Admission::WorkspaceClient,
                    Arc::new(RefuseDevice),
                )
                .unwrap()
                .serve()
                .await;
            }
        }
    });
    let mut desktop = desktop(path);
    for expected in [1, 2] {
        assert_eq!(
            desktop.step().await.unwrap(),
            LocalReconnectProgress::AttemptStarted
        );
        assert!(matches!(desktop.state(), ReconnectState::Connecting { .. }));
        timeout(Duration::from_secs(3), async {
            while desktop.step().await.unwrap() != LocalReconnectProgress::ConnectionFailed {}
        })
        .await
        .expect("authorized transport did not deliver the runtime refusal");
        assert_eq!(
            desktop.state(),
            ReconnectState::Blocked {
                reason: ConnectionFailure::Denied
            }
        );
        assert!(
            desktop
                .failure()
                .unwrap()
                .to_string()
                .contains("unknown device")
        );
        assert_eq!(connections.load(Ordering::SeqCst), expected);
        assert!(
            timeout(Duration::from_secs(1), desktop.step())
                .await
                .is_err()
        );
        assert_eq!(connections.load(Ordering::SeqCst), expected);
        if expected == 1 {
            desktop.retry().unwrap();
        }
    }
    drop(desktop);
    tasks.shutdown().await;
}

#[tokio::test]
async fn a_once_live_desktop_redials_after_the_runtime_stops_answering() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let workspace = fixture.root().join("project");
    fs::create_dir(&workspace).unwrap();
    let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
    let upstream = config.runtime.socket();
    let runtime = config.start_local_terminals().await.unwrap();
    let epoch = runtime.endpoint().epoch().clone();
    let (stop, stopped) = oneshot::channel();
    let runtime = tokio::spawn(runtime.serve(async {
        let _ = stopped.await;
    }));
    let path = fixture.root().join("proxy.sock");
    let proxy = LocalListener::bind(&path).unwrap();
    let mute = Arc::new(AtomicBool::new(false));
    let discarded = Arc::new(AtomicUsize::new(0));
    let accepted = Arc::new(AtomicUsize::new(0));
    let mut tasks = JoinSet::new();
    tasks.spawn({
        let mute = mute.clone();
        let discarded = discarded.clone();
        let accepted = accepted.clone();
        async move {
            let mut forwarding = JoinSet::new();
            loop {
                tokio::select! {
                    result = forwarding.join_next(), if !forwarding.is_empty() => {
                        result.unwrap().unwrap();
                    }
                    stream = proxy.accept() => {
                        let client = stream.unwrap();
                        let runtime = connect_local(&upstream).await.unwrap();
                        accepted.fetch_add(1, Ordering::SeqCst);
                        let mute = mute.clone();
                        let discarded = discarded.clone();
                        forwarding.spawn(async move {
                            let (mut client_read, mut client_write) = client.into_split();
                            let (mut runtime_read, mut runtime_write) = runtime.into_split();
                            let responses = async {
                                let mut bytes = [0; 8192];
                                while let Ok(size @ 1..) = runtime_read.read(&mut bytes).await {
                                    if mute.load(Ordering::Acquire) {
                                        discarded.fetch_add(size, Ordering::SeqCst);
                                    } else if client_write.write_all(&bytes[..size]).await.is_err() {
                                        break;
                                    }
                                }
                            };
                            tokio::select! {
                                _ = tokio::io::copy(&mut client_read, &mut runtime_write) => {}
                                () = responses => {}
                            }
                        });
                    }
                }
            }
        }
    });

    let mut client = desktop(path);
    let initial = live(&mut client).await;
    let operation_client = client.session().core().client().clone();
    let connections_before = accepted.load(Ordering::SeqCst);
    assert!(connections_before >= 1);
    mute.store(true, Ordering::Release);
    timeout(Duration::from_secs(37), async {
        while client.step().await.unwrap() != LocalReconnectProgress::ConnectionFailed {}
    })
    .await
    .expect("mute control path never reached a liveness deadline");
    assert!(matches!(client.state(), ReconnectState::Waiting { .. }));
    assert!(client.failure().unwrap().to_string().contains("deadline"));
    assert!(discarded.load(Ordering::SeqCst) != 0);

    use cate_model::{
        Batch, DockId, Operation, Panel, PanelId, PanelKind, PlacementTarget, WindowId,
    };
    let queued = PanelId::new("offline-editor").unwrap();
    client
        .submit(Batch {
            operations: vec![Operation::CreatePanel {
                id: queued.clone(),
                panel: Panel {
                    kind: PanelKind::Editor,
                    title: "Queued while offline".into(),
                    canvas: None,
                    fields: Default::default(),
                    worktree: None,
                },
                target: PlacementTarget::Window {
                    window: WindowId::main(),
                    stack: DockId::new("queued-stack").unwrap(),
                },
            }],
            discard: Default::default(),
        })
        .unwrap();
    mute.store(false, Ordering::Release);
    let recovered = live(&mut client).await;
    assert_ne!(recovered, initial);
    assert!(accepted.load(Ordering::SeqCst) > connections_before);
    assert_eq!(
        client
            .session()
            .core()
            .projection()
            .unwrap()
            .confirmed()
            .epoch,
        epoch
    );

    assert_eq!(client.session().core().client(), &operation_client);
    timeout(Duration::from_secs(5), async {
        loop {
            let confirmed = client.session().core().projection().unwrap().confirmed();
            if let Some(editor) = confirmed.document.panels.get(&queued) {
                assert_eq!(editor.title, "Queued while offline");
                assert_eq!(confirmed.client_counters.get(&operation_client), Some(&1));
                break;
            }
            client.step().await.unwrap();
        }
    })
    .await
    .expect("queued editor did not reach the recovered runtime");

    drop(client);
    tasks.shutdown().await;
    stop.send(()).unwrap();
    runtime.await.unwrap().unwrap();
}
