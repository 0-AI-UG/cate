use crate::EngineConfig;
use cate_model::{
    Batch, ClientId, DockId, Operation, Panel, PanelId, PanelKind, PlacementTarget, WindowId,
};
use cate_protocol::{
    ClientDeclaration, DocumentMutation, Message, OperationKey, Reply, RpcMethod, VersionInfo,
    runtime_rpc::{LifetimeChange, LifetimePolicy, SetAlwaysAvailable},
};
use cate_test_support::TestRun;
use cate_transport::{Frame, FrameReader, FrameWriter, NegotiatedConnection, connect_local};
use std::{fs, path::Path, sync::mpsc, time::Duration};
use tokio::{
    io::{ReadHalf, WriteHalf},
    net::UnixStream,
    sync::oneshot,
    time::{Instant, timeout, timeout_at},
};

#[tokio::test]
async fn stalled_native_shutdown_keeps_the_lease_and_preserves_workspace_state() {
    timeout(Duration::from_secs(18), stalled_shutdown(false))
        .await
        .expect("stalled native shutdown fixture deadline");
}

#[tokio::test]
#[ignore = "gap: runtime-daemon-stalled-shutdown-deadline"]
async fn stalled_native_shutdown_completes_at_its_deadline() {
    timeout(Duration::from_secs(18), stalled_shutdown(true))
        .await
        .expect("stalled native shutdown fixture deadline");
}

async fn stalled_shutdown(require_deadline: bool) {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root().join("project");
    fs::create_dir(&root).unwrap();
    let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
    let runtime = config.start_local_terminals().await.unwrap();
    let document = runtime.document_handle().clone();
    let before = document.snapshot().await.unwrap();
    let trust = runtime.trust();
    let (stop, stopping) = oneshot::channel();
    let mut serving = tokio::spawn(runtime.serve(async { stopping.await.unwrap() }));
    let declaration = ClientDeclaration {
        public_key: vec![93],
        name: "private shutdown fixture".into(),
        features: vec![],
    };
    let connection = NegotiatedConnection::connect_client(
        connect_local(&config.runtime.socket()).await.unwrap(),
        VersionInfo::default(),
        declaration.clone(),
        Instant::now() + Duration::from_secs(3),
    )
    .await
    .unwrap();
    let (mut read, mut write) = connection.into_parts();
    let initial = call::<LifetimePolicy>(&mut read, &mut write, 1, &()).await;
    let selected = call::<SetAlwaysAvailable>(
        &mut read,
        &mut write,
        2,
        &LifetimeChange {
            epoch: initial.epoch,
            expected_revision: initial.revision,
            always_available: true,
        },
    )
    .await;
    assert!(selected.always_available);

    let client = ClientId::new("daemon-stop-fixture").unwrap();
    let panel = PanelId::new("last-edit").unwrap();
    let ack = document
        .apply(DocumentMutation {
            epoch: before.epoch.clone(),
            base_sequence: 0,
            key: OperationKey {
                client: client.clone(),
                counter: 1,
            },
            batch: Batch {
                operations: vec![Operation::CreatePanel {
                    id: panel.clone(),
                    panel: Panel {
                        kind: PanelKind::Editor,
                        title: "last accepted edit".into(),
                        canvas: None,
                        worktree: None,
                        fields: Default::default(),
                    },
                    target: PlacementTarget::Window {
                        window: WindowId::main(),
                        stack: DockId::new("main").unwrap(),
                    },
                }],
                discard: Default::default(),
            },
        })
        .await
        .unwrap();
    assert_eq!(ack.sequence, 1);
    drop(document);

    let holding = trust.inner.clone();
    let (held, blocked) = oneshot::channel();
    let (release, released) = mpsc::channel();
    let holder = std::thread::spawn(move || {
        let _lock = holding.state.lock().unwrap();
        held.send(()).unwrap();
        let _ = released.recv_timeout(Duration::from_secs(12));
    });
    blocked.await.unwrap();
    let checking = trust.clone();
    let proof = tokio::spawn(async move { checking.snapshot().await });
    while trust.inner.workers.available_permits() != 0 {
        tokio::task::yield_now().await;
    }
    proof.abort();
    assert!(proof.await.unwrap_err().is_cancelled());
    drop(trust);

    let deadline = Instant::now() + Duration::from_millis(5_300);
    stop.send(()).unwrap();
    assert!(
        timeout(Duration::from_secs(3), read.next_frame())
            .await
            .unwrap()
            .unwrap()
            .is_none(),
        "the old client must see the control connection close"
    );
    drop((read, write));
    let Err(overlap) = config.acquire_local_endpoint() else {
        panic!("successor created a second writer while the predecessor stopped dispatching");
    };
    assert_eq!(overlap.kind(), std::io::ErrorKind::AddrInUse);
    assert!(config.runtime.socket().exists());
    assert!(!serving.is_finished(), "the shutdown must still be gated");
    let directory = config.runtime.directory();
    let devices: serde_json::Value =
        serde_json::from_slice(&fs::read(directory.join("devices.json")).unwrap()).unwrap();
    let admitted: Vec<_> = devices["devices"].as_object().unwrap().values().collect();
    assert_eq!(admitted.len(), 1);
    assert_eq!(admitted[0]["name"], declaration.name);
    assert_eq!(
        admitted[0]["public_key"],
        serde_json::json!(declaration.public_key)
    );
    let settings = fs::read(directory.join("settings.json")).unwrap();
    let settings: serde_json::Value = serde_json::from_slice(&settings).unwrap();
    assert!(
        settings["keepRunningWhile"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!("always")),
        "selected lifetime setting must already be on disk: {settings}"
    );

    let completed = if require_deadline {
        timeout_at(deadline, &mut serving).await.ok()
    } else {
        None
    };
    let _ = release.send(());
    holder.join().unwrap();
    let stopped_on_time = completed.is_some();
    let result = match completed {
        Some(report) => report,
        None => serving.await,
    };
    result.unwrap().unwrap();
    assert!(!config.runtime.socket().exists());

    let successor = config.start_local_terminals().await.unwrap();
    let restored = successor.document_handle().snapshot().await.unwrap();
    assert_ne!(restored.epoch, before.epoch);
    assert_eq!(restored.sequence, 1);
    assert_eq!(restored.durable_through, 1);
    assert_eq!(restored.client_counters[&client], 1);
    assert_eq!(restored.document.panels[&panel].title, "last accepted edit");
    successor.serve(async {}).await.unwrap();
    assert!(
        !require_deadline || stopped_on_time,
        "shutdown still held a native worker after the pinned five-second deadline"
    );
}

async fn call<M: RpcMethod>(
    read: &mut FrameReader<ReadHalf<UnixStream>>,
    write: &mut FrameWriter<WriteHalf<UnixStream>>,
    id: u64,
    params: &M::Params,
) -> M::Output {
    write
        .enqueue(&Frame::Control(M::request(id, params).unwrap()))
        .unwrap();
    write.flush().await.unwrap();
    let Some(Frame::Control(Message::Response {
        id: replied,
        reply: Reply::Ok(value),
    })) = read.next_frame().await.unwrap()
    else {
        panic!("expected successful typed reply for {}", M::SPEC.name);
    };
    assert_eq!(replied, id);
    M::decode_output(value).unwrap()
}
