#![cfg(unix)]
// Real local protocol/process recovery. This does not exercise a native window,
// or a fixture implementation of the workspace engine.
use cate_client::{DocumentConnectionState as State, EditState, ReconnectState};
use cate_desktop::{
    DeviceIdentity, DocumentTransportProgress as Progress, LocalDocumentSession,
    LocalReconnectSession,
};
use cate_model::{
    Batch, ClientId, DockId, Operation, Panel, PanelId, PanelKind, PlacementTarget, WindowId,
};
use cate_protocol::{
    ClientDeclaration, DocumentRpcResult, DocumentSnapshot, Message, Reply, VersionInfo,
    document_rpc as rpc,
};
use cate_test_support::{FixtureProcess, TestRun};
use cate_transport::{Frame, FrameReader, FrameWriter, NegotiatedConnection, connect_local};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    future::{Future, pending},
    io::Write,
    os::unix::process::ExitStatusExt,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};
use tokio::{
    io::{ReadHalf, WriteHalf},
    net::UnixStream,
    time::{Instant, sleep, timeout},
};

const MARKER: &str = "CATE_RECOVERY_STATUS ";
fn run(test: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            timeout(Duration::from_secs(40), test)
                .await
                .expect("process recovery deadline");
        });
}
fn observer_declaration() -> ClientDeclaration {
    ClientDeclaration {
        public_key: vec![91],
        name: "isolated process recovery".into(),
        features: vec![],
    }
}
fn create() -> Batch {
    Batch {
        operations: vec![Operation::CreatePanel {
            id: PanelId::new("surface").unwrap(),
            panel: Panel {
                kind: PanelKind::Surface,
                title: "before crash".into(),
                canvas: None,
                worktree: None,
                fields: BTreeMap::new(),
            },
            target: PlacementTarget::Window {
                window: WindowId::main(),
                stack: DockId::new("main").unwrap(),
            },
        }],
        discard: BTreeSet::new(),
    }
}
fn title() -> Batch {
    Batch {
        operations: vec![Operation::SetTitle {
            id: PanelId::new("surface").unwrap(),
            title: "saved offline after crash".into(),
        }],
        discard: BTreeSet::new(),
    }
}
async fn live(client: &mut LocalDocumentSession) {
    while client.core().state() != State::Live {
        assert_ne!(
            client.core().state(),
            State::Blocked,
            "{:?}",
            client.core().issue()
        );
        client.step().await.unwrap();
    }
}
fn status(phase: &str, client: &LocalDocumentSession, client_id: &ClientId) {
    let projection = client.core().projection().unwrap();
    println!(
        "{MARKER}{}",
        json!({"phase": phase, "client_id": client_id.as_str(), "sequence": projection.confirmed().sequence,
        "pending": projection.pending().count(), "durable": projection.confirmed().durable_through,
        "keys": projection.pending().map(|edit| edit.key.as_ref().map(|key| key.counter)).collect::<Vec<_>>() })
    );
    std::io::stdout().flush().unwrap();
}

#[test]
#[ignore = "subprocess entry point; executed by client_and_engine_process_crashes_preserve_exactly_once_document_intent"]
fn recovery_client_process() {
    let phase = std::env::var("CATE_RECOVERY_PHASE").expect("parent-selected phase");
    let endpoint =
        PathBuf::from(std::env::var_os("CATE_RECOVERY_ENDPOINT").expect("injected endpoint"));
    let directory =
        PathBuf::from(std::env::var_os("CATE_RECOVERY_DIRECTORY").expect("injected directory"));
    let scope = std::env::var("CATE_RECOVERY_SCOPE").expect("injected workspace scope");
    run(async {
        let identity = DeviceIdentity::open(directory.join("device"))
            .await
            .unwrap();
        let mut client = LocalDocumentSession::open_recoverable(
            identity.client_id().clone(),
            scope,
            directory.join("documents"),
        )
        .await
        .unwrap();
        assert_eq!(client.core().state(), State::Disconnected);
        if phase != "keyed" {
            let projection = client.core().projection().unwrap();
            assert!(projection.needs_snapshot());
            assert_eq!(projection.pending().count(), 1);
            if phase == "finish" {
                assert_eq!(projection.pending().next().unwrap().key, None);
                assert_eq!(projection.confirmed().sequence, 1);
            } else {
                let edit = projection.pending().next().unwrap();
                assert_eq!(edit.key.as_ref().unwrap().counter, 1);
                assert_eq!(edit.state, EditState::InFlight);
                assert_eq!(projection.confirmed().sequence, 0);
            }
        }
        client
            .connect(
                &endpoint,
                identity
                    .declaration("process recovery".into(), vec![])
                    .unwrap(),
            )
            .await
            .unwrap();
        live(&mut client).await;
        match phase.as_str() {
            "keyed" => {
                client.submit(create()).unwrap();
                loop {
                    let progress = client.step().await.unwrap();
                    if progress == Progress::Checkpointed
                        && client
                            .core()
                            .projection()
                            .unwrap()
                            .pending()
                            .next()
                            .unwrap()
                            .key
                            .is_some()
                    {
                        break;
                    }
                }
                assert_eq!(
                    client
                        .core()
                        .projection()
                        .unwrap()
                        .pending()
                        .next()
                        .unwrap()
                        .state,
                    EditState::InFlight
                );
                // No following step can enqueue or flush the prepared mutation.
                status("keyed", &client, identity.client_id());
                pending::<()>().await;
            }
            "sent" => {
                assert_eq!(client.core().projection().unwrap().confirmed().sequence, 0);
                // The real engine also sends small initial snapshots via bulk.
                // Finish ticket release, then identify the post-key checkpoint;
                // release/subscribe traffic must not count as mutation traffic.
                loop {
                    let progress = client.step().await.unwrap();
                    let edit = client
                        .core()
                        .projection()
                        .unwrap()
                        .pending()
                        .next()
                        .unwrap();
                    if progress == Progress::Checkpointed && edit.state == EditState::InFlight {
                        break;
                    }
                }
                assert_eq!(client.step().await.unwrap(), Progress::Sent); // POLL
                assert_eq!(client.step().await.unwrap(), Progress::Sent); // APPLY
                // POLL then APPLY were flushed. Do not read either response.
                assert_eq!(client.core().projection().unwrap().confirmed().sequence, 0);
                assert_eq!(
                    client
                        .core()
                        .projection()
                        .unwrap()
                        .pending()
                        .next()
                        .unwrap()
                        .state,
                    EditState::InFlight
                );
                status("sent", &client, identity.client_id());
                pending::<()>().await;
            }
            "offline" => {
                // A real durable runtime snapshot proves the lost acknowledgement.
                assert_eq!(client.core().projection().unwrap().confirmed().sequence, 1);
                assert_eq!(client.core().projection().unwrap().pending().count(), 0);
                client.disconnect();
                client.submit(title()).unwrap();
                client.persist().await.unwrap();
                status("offline", &client, identity.client_id());
                pending::<()>().await;
            }
            "finish" => {
                loop {
                    let projection = client.core().projection().unwrap();
                    if projection.confirmed().sequence == 2
                        && projection.confirmed().durable_through == 2
                        && projection.pending().count() == 0
                    {
                        break;
                    }
                    client.step().await.unwrap();
                }
                client.disconnect();
                client.persist().await.unwrap();
                status("finished", &client, identity.client_id());
            }
            _ => panic!("unknown fixture phase"),
        }
    });
}

struct Observer {
    reader: FrameReader<ReadHalf<UnixStream>>,
    writer: FrameWriter<WriteHalf<UnixStream>>,
    next: u64,
}
impl Observer {
    async fn connect(endpoint: &Path) -> Self {
        let connection = NegotiatedConnection::connect_client(
            connect_local(endpoint).await.unwrap(),
            VersionInfo::default(),
            observer_declaration(),
            Instant::now() + Duration::from_secs(5),
        )
        .await
        .unwrap();
        let (reader, writer) = connection.into_parts();
        Self {
            reader,
            writer,
            next: 1,
        }
    }
    async fn call(&mut self, method: &str) -> Value {
        let id = self.next;
        self.next += 1;
        self.writer
            .enqueue(&Frame::Control(Message::Request {
                id,
                method: method.into(),
                params: Value::Null,
            }))
            .unwrap();
        self.writer.flush().await.unwrap();
        let Some(Frame::Control(Message::Response {
            id: actual,
            reply: Reply::Ok(value),
        })) = self.reader.next_frame().await.unwrap()
        else {
            panic!("missing successful observer reply");
        };
        assert_eq!(actual, id);
        value
    }
    async fn snapshot(&mut self) -> DocumentSnapshot {
        let DocumentRpcResult::Value(snapshot) = serde_json::from_value::<
            DocumentRpcResult<DocumentSnapshot>,
        >(self.call(rpc::SNAPSHOT).await)
        .unwrap() else {
            panic!("small fixture snapshot refused");
        };
        snapshot
    }
    async fn durable(&mut self, sequence: u64) -> DocumentSnapshot {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let snapshot = self.snapshot().await;
            if snapshot.sequence == sequence {
                break;
            }
            assert!(
                snapshot.sequence < sequence,
                "unexpected document advance: {snapshot:?}"
            );
            assert!(
                Instant::now() < deadline,
                "runtime did not reach {sequence}: {snapshot:?}"
            );
            sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(
            serde_json::from_value::<DocumentRpcResult<u64>>(self.call(rpc::FLUSH).await).unwrap(),
            DocumentRpcResult::Value(sequence)
        );
        let snapshot = self.snapshot().await;
        assert_eq!(snapshot.sequence, sequence);
        assert_eq!(snapshot.durable_through, sequence);
        snapshot
    }
}
fn engine(workspace: &Path, data: &Path) -> FixtureProcess {
    let executable = PathBuf::from(std::env::var_os("CATE_TEST_ENGINE").expect("engine artifact missing: use cargo xtask test (or inject CATE_TEST_ENGINE from the current Cargo build)"));
    assert!(executable.is_absolute() && executable.is_file());
    FixtureProcess::spawn(
        Command::new(executable)
            .arg("serve")
            .arg(workspace)
            .arg("--data-root")
            .arg(data),
    )
    .unwrap()
}
fn client(phase: &str, endpoint: &Path, directory: &Path, scope: &str) -> FixtureProcess {
    FixtureProcess::spawn(
        Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "recovery_client_process",
                "--ignored",
                "--nocapture",
            ])
            .env("CATE_RECOVERY_PHASE", phase)
            .env("CATE_RECOVERY_ENDPOINT", endpoint)
            .env("CATE_RECOVERY_DIRECTORY", directory)
            .env("CATE_RECOVERY_SCOPE", scope),
    )
    .unwrap()
}
async fn crashed(process: &mut FixtureProcess) {
    process.kill().unwrap();
    assert_eq!(process.wait().await.unwrap().signal(), Some(9));
}

#[test]
fn client_and_engine_process_crashes_preserve_exactly_once_document_intent() {
    run(async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("project");
        std::fs::create_dir(&workspace).unwrap();
        // Keep the canonical /private/tmp path below macOS's SUN_LEN bound.
        let data = fixture.root().join("d");
        let recovery = fixture.root().join("client");
        let mut runtime = engine(&workspace, &data);
        let ready = runtime.read_json("").await.unwrap();
        let endpoint = PathBuf::from(ready["socket"].as_str().unwrap());
        let scope = ready["runtime_id"].as_str().unwrap();
        let mut observer = Observer::connect(&endpoint).await;
        let mut prepared = client("keyed", &endpoint, &recovery, scope);
        let keyed = prepared.read_json(MARKER).await.unwrap();
        eprintln!("keyed client: {keyed}");
        let client_id = ClientId::new(keyed["client_id"].as_str().unwrap()).unwrap();
        assert_eq!(keyed["phase"], "keyed");
        assert_eq!(keyed["keys"], json!([1]));
        assert_eq!(
            observer.snapshot().await.sequence,
            0,
            "persisted key must precede wire submission"
        );
        crashed(&mut prepared).await;
        let mut transmitted = client("sent", &endpoint, &recovery, scope);
        let sent = transmitted.read_json(MARKER).await.unwrap();
        eprintln!("transmitted client: {sent}");
        assert_eq!(sent["phase"], "sent");
        assert_eq!(sent["client_id"], keyed["client_id"]);
        assert_eq!(
            sent["sequence"], 0,
            "client must not have observed its acknowledgement"
        );
        let committed = observer.durable(1).await;
        assert_eq!(committed.client_counters[&client_id], 1);
        crashed(&mut transmitted).await;
        let mut offline = client("offline", &endpoint, &recovery, scope);
        let saved = offline.read_json(MARKER).await.unwrap();
        eprintln!("offline client: {saved}");
        assert_eq!(saved["phase"], "offline");
        assert_eq!(saved["client_id"], keyed["client_id"]);
        assert_eq!(saved["sequence"], 1);
        assert_eq!(saved["keys"], json!([null]));
        assert_eq!(
            observer.snapshot().await.sequence,
            1,
            "lost-ack recovery must not duplicate the accepted create"
        );
        crashed(&mut offline).await;
        let mut finished = client("finish", &endpoint, &recovery, scope);
        let result = finished.read_json(MARKER).await.unwrap();
        eprintln!("finished client: {result}");
        assert_eq!(result["phase"], "finished");
        assert_eq!(result["sequence"], 2);
        assert_eq!(result["pending"], 0);
        assert!(finished.wait().await.unwrap().success());
        let before = observer.durable(2).await;
        assert_eq!(before.document.panels.len(), 1);
        assert_eq!(
            before.document.panels[&PanelId::new("surface").unwrap()].title,
            "saved offline after crash"
        );
        assert_eq!(before.client_counters[&client_id], 2);
        drop(observer);
        crashed(&mut runtime).await;
        let mut restarted = engine(&workspace, &data);
        let new_ready = restarted.read_json("").await.unwrap();
        assert_ne!(ready["epoch"], new_ready["epoch"]);
        assert_eq!(ready["runtime_id"], new_ready["runtime_id"]);
        let mut observer =
            Observer::connect(Path::new(new_ready["socket"].as_str().unwrap())).await;
        let after = observer.snapshot().await;
        assert_eq!(after.sequence, 2);
        assert_eq!(after.durable_through, 2);
        assert_eq!(after.document, before.document);
        assert_eq!(after.client_counters, before.client_counters);
        // Also reopen the actual client file after the engine crash: no pending
        // key, replay, or duplicate panel may be invented by either restart.
        let identity = DeviceIdentity::open(recovery.join("device")).await.unwrap();
        assert_eq!(identity.client_id(), &client_id);
        let restored = LocalDocumentSession::open_recoverable(
            client_id.clone(),
            scope.into(),
            recovery.join("documents"),
        )
        .await
        .unwrap();
        assert_eq!(restored.core().projection().unwrap().pending().count(), 0);
        assert_eq!(
            restored.core().projection().unwrap().confirmed().document,
            after.document
        );
        let mut reconnect = LocalReconnectSession::new(
            restored,
            PathBuf::from(new_ready["socket"].as_str().unwrap()),
            identity
                .declaration("process recovery".into(), vec![])
                .unwrap(),
        );
        while !matches!(reconnect.state(), ReconnectState::Live { .. }) {
            reconnect.step().await.unwrap();
        }
        assert_eq!(
            reconnect.session().core().projection().unwrap().confirmed(),
            &after
        );
        assert_eq!(
            reconnect
                .session()
                .core()
                .projection()
                .unwrap()
                .pending()
                .count(),
            0
        );
        reconnect
            .submit(Batch {
                operations: vec![Operation::SetTitle {
                    id: PanelId::new("surface").unwrap(),
                    title: "queued during restart".into(),
                }],
                discard: BTreeSet::new(),
            })
            .unwrap();
        // Publish offline intent without polling the driver to transmit it.
        reconnect.persist().await.unwrap();
        // Keep this same native owner alive through another actual engine crash.
        // No runtime is launched by the reconnect driver itself.
        drop(observer);
        crashed(&mut restarted).await;
        while !matches!(reconnect.state(), ReconnectState::Waiting { .. }) {
            reconnect.step().await.unwrap();
        }
        assert_eq!(reconnect.session().core().state(), State::Disconnected);
        assert_eq!(
            reconnect
                .session()
                .core()
                .projection()
                .unwrap()
                .confirmed()
                .document,
            after.document
        );
        assert_eq!(
            reconnect
                .session()
                .core()
                .projection()
                .unwrap()
                .pending()
                .count(),
            1
        );
        assert_eq!(
            reconnect
                .session()
                .core()
                .projection()
                .unwrap()
                .visible()
                .panels[&PanelId::new("surface").unwrap()]
                .title,
            "queued during restart"
        );
        let mut again = engine(&workspace, &data);
        let again_ready = again.read_json("").await.unwrap();
        assert_ne!(new_ready["epoch"], again_ready["epoch"]);
        assert!(reconnect.wake().unwrap());
        while !matches!(reconnect.state(), ReconnectState::Live { .. }) {
            reconnect.step().await.unwrap();
        }
        let projection = reconnect.session().core().projection().unwrap();
        assert_eq!(
            projection.confirmed().epoch.as_str(),
            again_ready["epoch"].as_str().unwrap()
        );
        assert_eq!(projection.confirmed().document, after.document);
        assert_eq!(
            projection.confirmed().client_counters,
            after.client_counters
        );
        while reconnect
            .session()
            .core()
            .projection()
            .unwrap()
            .pending()
            .count()
            != 0
        {
            reconnect.step().await.unwrap();
        }
        assert_eq!(
            reconnect
                .session()
                .core()
                .projection()
                .unwrap()
                .confirmed()
                .sequence,
            3
        );
        assert_eq!(
            reconnect
                .session()
                .core()
                .projection()
                .unwrap()
                .confirmed()
                .durable_through,
            3
        );
        assert!(reconnect.failure().is_none());
        reconnect.stop();
        assert!(!reconnect.wake().unwrap());
        assert_eq!(reconnect.state(), ReconnectState::Stopped);
        reconnect.persist().await.unwrap();
        // Stopping this client does not send a workspace-stop command.
        let mut observer =
            Observer::connect(Path::new(again_ready["socket"].as_str().unwrap())).await;
        let final_state = observer.durable(3).await;
        assert_eq!(final_state.document.panels.len(), 1);
        assert_eq!(
            final_state.document.panels[&PanelId::new("surface").unwrap()].title,
            "queued during restart"
        );
        assert_eq!(final_state.client_counters[&client_id], 3);
    });
}

fn large_stateless_change() -> Batch {
    let mut changes = create();
    let full = Operation::SetTitle {
        id: PanelId::new("surface").unwrap(),
        title: "\u{1}".repeat(1024),
    };
    let target = 1024 * 1024 - 1;
    let overhead = serde_json::to_vec(&changes).unwrap().len();
    let each = serde_json::to_vec(&full).unwrap().len() + 1;
    let count = (target - overhead) / each - 1;
    changes.operations.extend(std::iter::repeat_n(full, count));
    for _ in 0..2 {
        changes.operations.push(Operation::SetTitle {
            id: PanelId::new("surface").unwrap(),
            title: String::new(),
        });
    }
    let mut remaining = target - serde_json::to_vec(&changes).unwrap().len();
    let length = changes.operations.len();
    for operation in &mut changes.operations[length - 2..] {
        if let Operation::SetTitle { title, .. } = operation {
            let characters = (remaining / 6).min(1024);
            *title = "\u{1}".repeat(characters);
            remaining -= characters * 6;
        }
    }
    let bytes = serde_json::to_vec(&changes).unwrap().len();
    assert!(bytes <= target && bytes > target - 8);
    assert!(changes.operations.len() <= 256);
    changes
}

#[test]
fn actual_engine_and_recoverable_session_upload_a_large_stateless_batch_and_converge_durably() {
    run(async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("project");
        std::fs::create_dir(&workspace).unwrap();
        let mut runtime = engine(&workspace, &fixture.root().join("d"));
        let ready = runtime.read_json("").await.unwrap();
        let endpoint = PathBuf::from(ready["socket"].as_str().unwrap());
        let scope = ready["runtime_id"].as_str().unwrap();
        let client_id = ClientId::new("upload-client").unwrap();
        let recovery = fixture.root().join("recovery");
        let mut client = LocalDocumentSession::open_recoverable(
            client_id.clone(),
            scope.into(),
            recovery.clone(),
        )
        .await
        .unwrap();
        client
            .connect(&endpoint, observer_declaration())
            .await
            .unwrap();
        live(&mut client).await;
        // Escaped structural titles make a near-limit valid batch without
        // bypassing the executable's actual stateless panel guard. No UI is tested.
        client.submit(large_stateless_change()).unwrap();
        let mut uploaded = false;
        loop {
            let projection = client.core().projection().unwrap();
            if projection.confirmed().sequence == 1
                && projection.confirmed().durable_through == 1
                && projection.pending().count() == 0
            {
                break;
            }
            if client.step().await.unwrap() == Progress::UploadCompleted {
                uploaded = true;
            }
        }
        assert!(uploaded);
        assert_eq!(
            client
                .core()
                .projection()
                .unwrap()
                .confirmed()
                .client_counters[&client_id],
            1
        );
        client.disconnect();
        client.persist().await.unwrap();
        drop(client);
        let restored = LocalDocumentSession::open_recoverable(client_id, scope.into(), recovery)
            .await
            .unwrap();
        assert_eq!(restored.core().projection().unwrap().pending().count(), 0);
        assert_eq!(
            restored.core().projection().unwrap().confirmed().sequence,
            1
        );
        drop(restored);
        crashed(&mut runtime).await;
    });
}

#[test]
fn actual_engine_multiplexes_presence_with_document_upload_and_reconnects_without_replaying_activity()
 {
    run(async {
        use cate_client::PresenceView;
        use cate_protocol::presence_rpc::Attention;
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("project");
        std::fs::create_dir(&workspace).unwrap();
        let mut runtime = engine(&workspace, &fixture.root().join("d"));
        let ready = runtime.read_json("").await.unwrap();
        let endpoint = PathBuf::from(ready["socket"].as_str().unwrap());
        let mut client = LocalDocumentSession::open_recoverable(
            ClientId::new("presence-client").unwrap(),
            ready["runtime_id"].as_str().unwrap().into(),
            fixture.root().join("recovery"),
        )
        .await
        .unwrap();
        client.enable_presence().unwrap();
        let view = PresenceView {
            viewed: BTreeSet::from([PanelId::new("surface").unwrap()]),
            focused: Some(PanelId::new("surface").unwrap()),
            attention: Attention::Active,
        };
        client.publish_presence(view.clone(), true).unwrap();
        client
            .connect(&endpoint, observer_declaration())
            .await
            .unwrap();
        let mut observer = LocalDocumentSession::new(ClientId::new("presence-observer").unwrap());
        observer
            .connect(&endpoint, observer_declaration())
            .await
            .unwrap();
        live(&mut observer).await;
        observer.enable_presence().unwrap();
        assert!(!observer.synchronized());
        loop {
            let published = client
                .presence()
                .unwrap()
                .projection()
                .snapshot()
                .is_some_and(|snapshot| snapshot.entries.len() == 1);
            let observed = observer
                .presence()
                .unwrap()
                .projection()
                .snapshot()
                .is_some_and(|snapshot| snapshot.entries.len() == 1);
            if client.synchronized() && observer.synchronized() && published && observed {
                break;
            }
            tokio::select! {result=client.step()=>{result.unwrap();},result=observer.step()=>{result.unwrap();}}
        }
        let initial = client.presence().unwrap().projection().snapshot().unwrap();
        let original = initial.entries[0].clone();
        assert_eq!(original.connection, initial.connection);
        let observer_connection = observer
            .presence()
            .unwrap()
            .projection()
            .snapshot()
            .unwrap()
            .connection;
        assert_eq!(
            BTreeSet::from([initial.connection, observer_connection]),
            BTreeSet::from([1, 2]),
            "presence shares each existing document control connection"
        );
        assert!(original.last_activity_ms.is_none());
        client.publish_presence(view, true).unwrap();
        client.submit(large_stateless_change()).unwrap();
        let mut uploaded = false;
        loop {
            let document = client.core().projection().unwrap();
            let published = client
                .presence()
                .unwrap()
                .projection()
                .snapshot()
                .is_some_and(|snapshot| {
                    snapshot
                        .entries
                        .iter()
                        .any(|entry| entry.last_activity_ms.is_some())
                });
            let observed = observer
                .presence()
                .unwrap()
                .projection()
                .snapshot()
                .is_some_and(|snapshot| {
                    snapshot
                        .entries
                        .iter()
                        .any(|entry| entry.last_activity_ms.is_some())
                });
            if document.confirmed().durable_through == 1
                && document.pending().count() == 0
                && published
                && observed
            {
                break;
            }
            tokio::select! {result=client.step()=>{if result.unwrap()==Progress::UploadCompleted {uploaded=true;}},result=observer.step()=>{result.unwrap();}}
        }
        assert!(uploaded);
        client.disconnect();
        assert!(client.presence().unwrap().projection().snapshot().is_none());
        client.persist().await.unwrap();
        while !observer
            .presence()
            .unwrap()
            .projection()
            .snapshot()
            .unwrap()
            .entries
            .is_empty()
        {
            observer.step().await.unwrap();
        }
        client
            .connect(&endpoint, observer_declaration())
            .await
            .unwrap();
        loop {
            let published = client
                .presence()
                .unwrap()
                .projection()
                .snapshot()
                .is_some_and(|snapshot| snapshot.entries.len() == 1);
            let observed = observer
                .presence()
                .unwrap()
                .projection()
                .snapshot()
                .is_some_and(|snapshot| snapshot.entries.len() == 1);
            if client.synchronized() && published && observed {
                break;
            }
            tokio::select! {result=client.step()=>{result.unwrap();},result=observer.step()=>{result.unwrap();}}
        }
        let snapshot = client.presence().unwrap().projection().snapshot().unwrap();
        assert_eq!(
            snapshot.connection, 3,
            "bulk streams must not allocate extra control identities"
        );
        assert_eq!(snapshot.entries[0].device, original.device);
        assert_ne!(snapshot.entries[0].connection, original.connection);
        assert!(snapshot.entries[0].last_activity_ms.is_none());
        assert_eq!(snapshot.entries[0].viewed, original.viewed);
        assert_eq!(client.core().projection().unwrap().confirmed().sequence, 1);
        client.disconnect();
        client.persist().await.unwrap();
        observer.disconnect();
        crashed(&mut runtime).await;
    });
}

#[test]
fn actual_engine_client_reads_binary_files_with_document_presence_and_fresh_reconnect_intent() {
    run(async {
        use cate_client::{FileConnectionIssue, FileReadFailure, PresenceView};
        use cate_protocol::{
            file_rpc::{self as files, FilePath},
            presence_rpc::Attention,
        };
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        std::fs::create_dir(&workspace).unwrap();
        let bytes: Vec<_> = (0..3 * 1024 * 1024 + 17).map(|n| (n % 256) as u8).collect();
        std::fs::write(workspace.join("file"), &bytes).unwrap();
        let mut runtime = engine(&workspace, &fixture.root().join("d"));
        let ready = runtime.read_json("").await.unwrap();
        let endpoint = PathBuf::from(ready["socket"].as_str().unwrap());
        let mut client = LocalDocumentSession::new(ClientId::new("file-client").unwrap());
        client.enable_presence().unwrap();
        client
            .publish_presence(
                PresenceView {
                    viewed: BTreeSet::new(),
                    focused: None,
                    attention: Attention::Active,
                },
                false,
            )
            .unwrap();
        client
            .connect(&endpoint, observer_declaration())
            .await
            .unwrap();
        live(&mut client).await;
        let id = client
            .read_file(
                FilePath::UnixBytes(b"file".to_vec()),
                files::MAX_FILE_READ_BYTES,
            )
            .unwrap();
        client.submit(create()).unwrap();
        let mut file = None;
        loop {
            if file.is_none() {
                file = client.take_file_result();
            }
            let document = client.core().projection().unwrap();
            if file.is_some()
                && document.confirmed().durable_through == 1
                && document.pending().count() == 0
                && client.synchronized()
                && client
                    .presence()
                    .unwrap()
                    .projection()
                    .snapshot()
                    .is_some_and(|s| s.entries.len() == 1)
            {
                break;
            }
            client.step().await.unwrap();
        }
        let file = file.unwrap();
        assert_eq!(file.read, id);
        assert_eq!(file.result.unwrap().bytes, bytes);
        assert_eq!(
            client
                .presence()
                .unwrap()
                .projection()
                .snapshot()
                .unwrap()
                .connection,
            1,
            "file resources do not create another control session"
        );
        std::fs::write(workspace.join("file"), b"fresh").unwrap();
        client.read_file(FilePath::Utf8("file".into()), 5).unwrap();
        let file = loop {
            if let Some(file) = client.take_file_result() {
                break file;
            }
            client.step().await.unwrap();
        };
        assert_eq!(file.result.unwrap().bytes, b"fresh");
        client
            .read_file(FilePath::Utf8("missing".into()), 5)
            .unwrap();
        let file = loop {
            if let Some(file) = client.take_file_result() {
                break file;
            }
            client.step().await.unwrap();
        };
        assert!(matches!(file.result, Err(FileReadFailure::Remote(_))));
        assert_eq!(client.core().state(), State::Live);
        client.read_file(FilePath::Utf8("file".into()), 5).unwrap();
        client.disconnect();
        assert!(matches!(
            client.take_file_result().unwrap().result,
            Err(FileReadFailure::Disconnected)
        ));
        assert_eq!(
            client.read_file(FilePath::Utf8("file".into()), 5),
            Err(FileConnectionIssue::NotConnected)
        );
        client
            .connect(&endpoint, observer_declaration())
            .await
            .unwrap();
        live(&mut client).await;
        assert!(!client.files().busy());
        assert!(client.take_file_result().is_none());
        client.read_file(FilePath::Utf8("file".into()), 5).unwrap();
        let file = loop {
            if let Some(file) = client.take_file_result() {
                break file;
            }
            client.step().await.unwrap();
        };
        assert_eq!(file.result.unwrap().bytes, b"fresh");
        assert_eq!(client.core().projection().unwrap().confirmed().sequence, 1);
        client.disconnect();
        crashed(&mut runtime).await;
    });
}

#[test]
fn actual_engine_client_browses_native_pages_with_file_document_presence_and_reconnect_cleanup() {
    run(async {
        use cate_client::{DirectoryFailureReason, DirectoryState, PresenceView};
        use cate_protocol::{file_rpc::FilePath, presence_rpc::Attention};
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        std::fs::create_dir(&workspace).unwrap();
        std::fs::create_dir(workspace.join("folder")).unwrap();
        for index in 0..325 {
            std::fs::write(
                workspace.join("folder").join(format!("entry-{index:03}")),
                [],
            )
            .unwrap();
        }
        std::fs::write(workspace.join("preview"), b"selected").unwrap();
        let mut runtime = engine(&workspace, &fixture.root().join("d"));
        let ready = runtime.read_json("").await.unwrap();
        let endpoint = PathBuf::from(ready["socket"].as_str().unwrap());
        let mut client = LocalDocumentSession::new(ClientId::new("directory-client").unwrap());
        client.enable_presence().unwrap();
        client
            .publish_presence(
                PresenceView {
                    viewed: BTreeSet::new(),
                    focused: None,
                    attention: Attention::Active,
                },
                false,
            )
            .unwrap();
        client
            .connect(&endpoint, observer_declaration())
            .await
            .unwrap();
        live(&mut client).await;
        client
            .open_directory(cate_desktop::FilesView::new(1), FilePath::Utf8(".".into()))
            .unwrap();
        client
            .read_file(FilePath::Utf8("preview".into()), 8)
            .unwrap();
        client.submit(create()).unwrap();
        let mut root = None;
        let mut file = None;
        loop {
            if root.is_none() {
                root = client.take_directory_page(cate_desktop::FilesView::new(1));
            }
            if file.is_none() {
                file = client.take_file_result();
            }
            let document = client.core().projection().unwrap();
            if root.is_some()
                && file.is_some()
                && document.confirmed().durable_through == 1
                && document.pending().count() == 0
                && client.synchronized()
                && client
                    .presence()
                    .unwrap()
                    .projection()
                    .snapshot()
                    .is_some_and(|page| page.entries.len() == 1)
            {
                break;
            }
            client.step().await.unwrap();
        }
        assert_eq!(file.unwrap().result.unwrap().bytes, b"selected");
        assert_eq!(
            client
                .presence()
                .unwrap()
                .projection()
                .snapshot()
                .unwrap()
                .connection,
            1
        );
        let root = root.unwrap();
        assert!(root.page.complete);
        let folder = root
            .path
            .join_name(
                &root
                    .page
                    .entries
                    .iter()
                    .find(|entry| entry.name == FilePath::UnixBytes(b"folder".to_vec()))
                    .unwrap()
                    .name,
            )
            .unwrap();
        client
            .open_directory(cate_desktop::FilesView::new(1), folder.clone())
            .unwrap();
        let mut names = BTreeSet::new();
        let mut pages = 0;
        loop {
            let page = loop {
                if let Some(page) = client.take_directory_page(cate_desktop::FilesView::new(1)) {
                    break page;
                }
                client.step().await.unwrap();
            };
            pages += 1;
            for entry in page.page.entries {
                assert!(names.insert(entry.name));
            }
            if page.page.complete {
                break;
            }
            assert!(
                client
                    .next_directory_page(cate_desktop::FilesView::new(1))
                    .unwrap()
            );
        }
        assert_eq!(pages, 3);
        assert_eq!(names.len(), 325);
        assert!(
            !client
                .next_directory_page(cate_desktop::FilesView::new(1))
                .unwrap()
        );
        client
            .open_directory(cate_desktop::FilesView::new(1), folder.clone())
            .unwrap();
        let page = loop {
            if let Some(page) = client.take_directory_page(cate_desktop::FilesView::new(1)) {
                break page;
            }
            client.step().await.unwrap();
        };
        assert!(!page.page.complete);
        std::fs::write(workspace.join("folder/new"), []).unwrap();
        client
            .next_directory_page(cate_desktop::FilesView::new(1))
            .unwrap();
        let failure = loop {
            if let Some(failure) = client.take_directory_failure(cate_desktop::FilesView::new(1)) {
                break failure;
            }
            client.step().await.unwrap();
        };
        assert!(
            matches!(failure.reason,DirectoryFailureReason::Remote(ref error)if error.code==cate_protocol::RpcErrorCode::Conflict)
        );
        assert!(
            client
                .take_directory_page(cate_desktop::FilesView::new(1))
                .is_none()
        );
        assert_eq!(client.core().state(), State::Live);
        client
            .open_directory(cate_desktop::FilesView::new(1), folder)
            .unwrap();
        client.disconnect();
        assert!(matches!(
            client
                .take_directory_failure(cate_desktop::FilesView::new(1))
                .unwrap()
                .reason,
            DirectoryFailureReason::Disconnected
        ));
        client
            .connect(&endpoint, observer_declaration())
            .await
            .unwrap();
        live(&mut client).await;
        assert_eq!(
            client
                .directories(cate_desktop::FilesView::new(1))
                .unwrap()
                .state(),
            DirectoryState::Idle
        );
        assert!(
            client
                .take_directory_page(cate_desktop::FilesView::new(1))
                .is_none()
        );
        client
            .open_directory(cate_desktop::FilesView::new(1), FilePath::Utf8(".".into()))
            .unwrap();
        loop {
            if client
                .take_directory_page(cate_desktop::FilesView::new(1))
                .is_some()
            {
                break;
            }
            client.step().await.unwrap();
        }
        client.close_directory(cate_desktop::FilesView::new(1));
        while client
            .directories(cate_desktop::FilesView::new(1))
            .unwrap()
            .state()
            != DirectoryState::Idle
        {
            client.step().await.unwrap();
        }
        assert_eq!(client.core().projection().unwrap().confirmed().sequence, 1);
        client.disconnect();
        crashed(&mut runtime).await;
    });
}

#[test]
fn actual_engine_client_resolves_shared_trust_without_replaying_a_grant_after_revocation() {
    run(async {
        use cate_client::{PresenceView, TrustState};
        use cate_protocol::{file_rpc::FilePath, presence_rpc::Attention};
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        std::fs::create_dir(&workspace).unwrap();
        std::fs::write(workspace.join("file"), b"safe").unwrap();
        let mut runtime = engine(&workspace, &fixture.root().join("d"));
        let ready = runtime.read_json("").await.unwrap();
        let endpoint = PathBuf::from(ready["socket"].as_str().unwrap());
        let mut first = LocalDocumentSession::new(ClientId::new("trust-client-a").unwrap());
        first.enable_trust().unwrap();
        first.enable_presence().unwrap();
        first
            .publish_presence(
                PresenceView {
                    viewed: BTreeSet::new(),
                    focused: None,
                    attention: Attention::Active,
                },
                false,
            )
            .unwrap();
        first
            .connect(&endpoint, observer_declaration())
            .await
            .unwrap();
        live(&mut first).await;
        while first.trust().unwrap().state() != TrustState::AwaitingDecision {
            first.step().await.unwrap();
        }
        assert!(!first.workspace_ready());
        first.decide_trust(false).unwrap();
        while !first.workspace_ready() {
            first.step().await.unwrap();
        }
        assert_eq!(first.trust().unwrap().state(), TrustState::Untrusted);
        first.take_trust_result();
        let mut second = LocalDocumentSession::new(ClientId::new("trust-client-b").unwrap());
        second.enable_trust().unwrap();
        second
            .connect(&endpoint, observer_declaration())
            .await
            .unwrap();
        while !second.workspace_ready() {
            second.step().await.unwrap();
        }
        assert_eq!(second.trust().unwrap().state(), TrustState::Untrusted);
        first.decide_trust(true).unwrap();
        first.submit(create()).unwrap();
        first.read_file(FilePath::Utf8("file".into()), 4).unwrap();
        first
            .open_directory(cate_desktop::FilesView::new(1), FilePath::Utf8(".".into()))
            .unwrap();
        let mut file = None;
        let mut directory = None;
        loop {
            if file.is_none() {
                file = first.take_file_result();
            }
            if directory.is_none() {
                directory = first.take_directory_page(cate_desktop::FilesView::new(1));
            }
            let document = first.core().projection().unwrap();
            if first.trust().unwrap().state() == TrustState::Trusted
                && second.trust().unwrap().state() == TrustState::Trusted
                && document.confirmed().durable_through == 1
                && file.is_some()
                && directory.is_some()
            {
                break;
            }
            tokio::select! {result=first.step()=>{result.unwrap();},result=second.step()=>{result.unwrap();}}
        }
        assert_eq!(file.unwrap().result.unwrap().bytes, b"safe");
        assert!(directory.unwrap().page.complete);
        assert!(first.take_trust_result().unwrap().result.unwrap().trusted);
        assert_eq!(
            first
                .presence()
                .unwrap()
                .projection()
                .snapshot()
                .unwrap()
                .connection,
            1
        );
        second.decide_trust(false).unwrap();
        while first.trust().unwrap().state() != TrustState::Untrusted
            || second.trust().unwrap().state() != TrustState::Untrusted
        {
            tokio::select! {result=first.step()=>{result.unwrap();},result=second.step()=>{result.unwrap();}}
        }
        assert!(first.take_trust_result().is_none());
        first.disconnect();
        first
            .connect(&endpoint, observer_declaration())
            .await
            .unwrap();
        while !first.workspace_ready() {
            tokio::select! {result=first.step()=>{result.unwrap();},result=second.step()=>{result.unwrap();}}
        }
        assert_eq!(first.trust().unwrap().state(), TrustState::Untrusted);
        assert!(!first.trust().unwrap().snapshot().unwrap().trusted);
        assert!(first.take_trust_result().is_none());
        assert_eq!(first.core().projection().unwrap().confirmed().sequence, 1);
        first.disconnect();
        second.disconnect();
        crashed(&mut runtime).await;
    });
}
