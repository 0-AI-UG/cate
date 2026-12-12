#![cfg(unix)]
use cate_client::{
    DocumentConnection, DocumentConnectionId, DocumentConnectionState, DocumentProjection,
};
use cate_desktop::LocalDocumentSession;
use cate_engine::{DocumentGuard, DocumentService, DocumentTask, EngineConfig, LocalServeReport};
use cate_model::{
    Batch, Change, ClientId, DockId, DocumentError, Operation, Panel, PanelId, PanelKind,
    PlacementTarget, WindowId,
};
use cate_protocol::{
    ClientDeclaration, DocumentAck, DocumentFeedFailure, DocumentFeedItem, DocumentMutation,
    DocumentPollReply, DocumentRpcResult, DocumentSnapshot, DocumentSubscribed, Message,
    OperationKey, Reply, RpcErrorCode, VersionInfo, document_rpc as rpc,
};
use cate_test_support::TestRun;
use cate_transport::{Frame, FrameReader, FrameWriter, NegotiatedConnection, connect_local};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, future::Future, path::Path, sync::Arc, time::Duration};
use tokio::{
    io::{ReadHalf, WriteHalf},
    net::UnixStream,
    sync::oneshot,
    task::JoinHandle,
    time::{Instant, timeout},
};

struct Guard;
impl DocumentGuard for Guard {
    fn check(&self, change: Change<'_>) -> Result<(), DocumentError> {
        if change
            .removed
            .iter()
            .all(|id| change.discard.contains_key(id))
        {
            Ok(())
        } else {
            Err(DocumentError::GuardRejected)
        }
    }
}
struct Peer {
    read: FrameReader<ReadHalf<UnixStream>>,
    write: FrameWriter<WriteHalf<UnixStream>>,
    next: u64,
}
impl Peer {
    async fn send(&mut self, method: &str, params: Value) -> u64 {
        self.next += 1;
        self.write
            .enqueue(&Frame::Control(Message::Request {
                id: self.next,
                method: method.into(),
                params,
            }))
            .unwrap();
        self.write.flush().await.unwrap();
        self.next
    }
    async fn receive(&mut self) -> (u64, Reply) {
        match self.read.next_frame().await.unwrap().unwrap() {
            Frame::Control(Message::Response { id, reply }) => (id, reply),
            other => panic!("unexpected frame: {other:?}"),
        }
    }
    async fn call(&mut self, method: &str, params: Value) -> Reply {
        let id = self.send(method, params).await;
        let (received, reply) = self.receive().await;
        assert_eq!(received, id);
        reply
    }
}
struct Runtime {
    fixture: TestRun,
    config: EngineConfig,
    document: DocumentTask,
    stop: oneshot::Sender<()>,
    server: JoinHandle<std::io::Result<LocalServeReport>>,
}
impl Runtime {
    async fn new() -> Self {
        Self::start(false).await
    }
    async fn start(bulk: bool) -> Self {
        Self::start_with_tickets(bulk, None).await
    }
    async fn start_with_tickets(
        bulk: bool,
        tickets: Option<Arc<dyn cate_engine::BulkTicketSource>>,
    ) -> Self {
        Self::start_with_guard(bulk, tickets, Arc::new(Guard)).await
    }
    async fn start_with_guard(
        bulk: bool,
        tickets: Option<Arc<dyn cate_engine::BulkTicketSource>>,
        guard: Arc<dyn DocumentGuard>,
    ) -> Self {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().join("project");
        fs::create_dir(&root).unwrap();
        let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
        Self::start_in(fixture, config, bulk, tickets, guard).await
    }
    async fn start_in(
        fixture: TestRun,
        config: EngineConfig,
        bulk: bool,
        tickets: Option<Arc<dyn cate_engine::BulkTicketSource>>,
        guard: Arc<dyn DocumentGuard>,
    ) -> Self {
        let document = config
            .acquire_local_endpoint()
            .unwrap()
            .start_document(guard)
            .await
            .unwrap();
        let registry = document
            .endpoint
            .clone()
            .open_local_devices()
            .await
            .unwrap();
        let handle = document.handle.clone();
        let (stop, stopped) = oneshot::channel();
        let server = if bulk {
            let resources = match tickets {
                Some(tickets) => document
                    .endpoint
                    .clone()
                    .open_bulk_resources_with_tickets(tickets),
                None => document.endpoint.clone().open_bulk_resources(),
            }
            .unwrap();
            tokio::spawn(document.endpoint.clone().serve_local_resources(
                registry,
                resources,
                move |_, scope| {
                    Arc::new(match scope {
                        Some(scope) => DocumentService::with_bulk(handle.clone(), scope),
                        None => DocumentService::new(handle.clone()),
                    })
                },
                async {
                    let _ = stopped.await;
                },
            ))
        } else {
            tokio::spawn(document.endpoint.clone().serve_local_devices(
                registry,
                move |_| Arc::new(DocumentService::new(handle.clone())),
                async {
                    let _ = stopped.await;
                },
            ))
        };
        Self {
            fixture,
            config,
            document,
            stop,
            server,
        }
    }
    async fn peer(&self, key: Option<u8>, incompatible: bool) -> Peer {
        let stream = connect_local(&self.config.runtime.socket()).await.unwrap();
        let mut version = VersionInfo::default();
        if incompatible {
            version.compatibility -= 1;
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        let connection = if let Some(key) = key {
            NegotiatedConnection::connect_client(
                stream,
                version,
                ClientDeclaration {
                    public_key: vec![key],
                    name: format!("fixture-{key}"),
                    features: vec![],
                },
                deadline,
            )
            .await
        } else {
            NegotiatedConnection::connect(stream, version, deadline).await
        }
        .unwrap();
        let (read, write) = connection.into_parts();
        Peer {
            read,
            write,
            next: 0,
        }
    }
    async fn stop(self) -> (TestRun, EngineConfig) {
        self.stop.send(()).unwrap();
        self.server.await.unwrap().unwrap();
        self.document.handle.shutdown().await.unwrap();
        self.document.task.await.unwrap().unwrap();
        drop(self.document.handle);
        drop(self.document.endpoint);
        assert!(!self.config.runtime.socket().exists());
        (self.fixture, self.config)
    }
}
fn run(test: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .unwrap()
        .block_on(async {
            timeout(Duration::from_secs(25), test).await.unwrap();
        });
}
fn decoded<T: DeserializeOwned>(reply: Reply) -> T {
    let Reply::Ok(value) = reply else {
        panic!("RPC error: {reply:?}")
    };
    serde_json::from_value(value).unwrap()
}
fn domain<T: DeserializeOwned>(reply: Reply) -> T {
    let result: DocumentRpcResult<T> = decoded(reply);
    match result {
        DocumentRpcResult::Value(value) => value,
        DocumentRpcResult::Bulk(_) => panic!("unexpected bulk reply"),
        DocumentRpcResult::Rejected(error) => panic!("document rejected: {error:?}"),
    }
}

#[test]
fn document_quarantine_warning_survives_restart_until_artifact_is_removed() {
    use cate_protocol::DocumentWarning;
    use std::{
        io::Write,
        os::unix::fs::{OpenOptionsExt, symlink},
    };

    run(async {
        let (fixture, config) = Runtime::new().await.stop().await;
        let path = config.runtime.directory().join("document.json");
        let invalid_bytes = b"{broken document";
        fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&path)
            .unwrap()
            .write_all(invalid_bytes)
            .unwrap();

        let runtime = Runtime::start_in(fixture, config, false, None, Arc::new(Guard)).await;
        let quarantined = runtime.document.quarantine.clone().unwrap();
        let mut peer = runtime.peer(Some(1), false).await;
        let snapshot: DocumentSnapshot = domain(peer.call(rpc::SNAPSHOT, Value::Null).await);
        assert_eq!(snapshot.warnings, [DocumentWarning::QuarantinedState]);
        assert!(!path.exists());
        let _: DocumentAck = domain(
            peer.call(
                rpc::APPLY,
                json!(mutation(&snapshot, 1, batch("recovered", ""))),
            )
            .await,
        );
        drop(peer);
        let (fixture, config) = runtime.stop().await;

        let runtime = Runtime::start_in(fixture, config, false, None, Arc::new(Guard)).await;
        assert!(runtime.document.quarantine.is_none());
        let mut peer = runtime.peer(Some(1), false).await;
        let restored: DocumentSnapshot = domain(peer.call(rpc::SNAPSHOT, Value::Null).await);
        assert_eq!(restored.sequence, 1);
        assert!(
            restored
                .document
                .panels
                .contains_key(&PanelId::new("recovered").unwrap())
        );
        assert_eq!(restored.warnings, [DocumentWarning::QuarantinedState]);
        assert_eq!(fs::read(&quarantined).unwrap(), invalid_bytes);
        drop(peer);
        let (fixture, config) = runtime.stop().await;

        fs::remove_file(&quarantined).unwrap();
        symlink(&path, &quarantined).unwrap();
        let runtime = Runtime::start_in(fixture, config, false, None, Arc::new(Guard)).await;
        let mut peer = runtime.peer(Some(1), false).await;
        let restored: DocumentSnapshot = domain(peer.call(rpc::SNAPSHOT, Value::Null).await);
        assert_eq!(restored.sequence, 1);
        assert!(restored.warnings.is_empty());
        assert!(fs::symlink_metadata(quarantined).unwrap().is_symlink());
        drop(peer);
        runtime.stop().await;
    });
}

#[test]
fn desktop_blocks_replay_on_quarantine_until_durable_history_is_restored() {
    use cate_client::{
        ConnectionFailure, DocumentConnectionIssue, ProjectionError, ReconnectState,
    };
    use cate_desktop::{DocumentTransportError, LocalReconnectSession};
    use std::os::unix::fs::PermissionsExt;

    let document_command = |config: &EngineConfig, command: &str, flag: &str, path: &Path| {
        std::process::Command::new(env!("CARGO_BIN_EXE_cate-engine"))
            .arg(command)
            .arg(config.runtime.workspace())
            .arg("--data-root")
            .arg(config.runtime.data_root())
            .arg(flag)
            .arg(path)
            .output()
            .unwrap()
    };
    let backup = |config: &EngineConfig, path: &Path| {
        document_command(config, "backup-document", "--to", path)
    };
    let restore = |config: &EngineConfig, path: &Path| {
        document_command(config, "restore-document", "--from", path)
    };
    run(async {
        let runtime = Runtime::new().await;
        let path = runtime.config.runtime.directory().join("document.json");
        let scope = runtime.config.runtime.runtime_id().to_owned();
        let recovery = runtime.fixture.root().join("recovery");
        let checkpoint_path = recovery.join("document-recovery.json");
        let client = ClientId::new("fixture").unwrap();
        let session = LocalDocumentSession::open_recoverable(client, scope, recovery)
            .await
            .unwrap();
        let mut desktop = LocalReconnectSession::new(
            session,
            runtime.config.runtime.socket(),
            ClientDeclaration {
                public_key: vec![1],
                name: "fixture".into(),
                features: vec![],
            },
        );
        while !matches!(desktop.state(), ReconnectState::Live { .. }) {
            desktop.step().await.unwrap();
        }
        desktop.submit(batch("durable", "")).unwrap();
        while desktop
            .session()
            .core()
            .projection()
            .unwrap()
            .confirmed()
            .durable_through
            < 1
        {
            desktop.step().await.unwrap();
        }
        desktop.stop();
        let queued = desktop.submit(resume_tab("queued-offline", "", 1)).unwrap();
        desktop.persist().await.unwrap();
        let checkpoint = fs::read(&checkpoint_path).unwrap();
        let backup_path = runtime.fixture.root().join("document-backup.json");
        let active_backup = backup(&runtime.config, &backup_path);
        assert!(!active_backup.status.success());
        assert!(
            String::from_utf8_lossy(&active_backup.stderr).contains("activity lease is still held")
        );
        assert!(!backup_path.exists());

        let (fixture, config) = runtime.stop().await;
        let original = fs::read(&path).unwrap();
        let backed_up = backup(&config, &backup_path);
        assert!(
            backed_up.status.success(),
            "{}",
            String::from_utf8_lossy(&backed_up.stderr)
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&backed_up.stdout).unwrap(),
            json!({"backed_up_through": 1})
        );
        let saved_backup = fs::read(&backup_path).unwrap();
        assert_eq!(
            fs::metadata(&backup_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let state: Value = serde_json::from_slice(&saved_backup).unwrap();
        assert_eq!(state["runtime_id"], config.runtime.runtime_id());
        assert_eq!(fs::read(&path).unwrap(), original);
        assert!(!backup(&config, &backup_path).status.success());
        assert_eq!(fs::read(&backup_path).unwrap(), saved_backup);
        fs::write(&path, b"{broken document").unwrap();

        let runtime = Runtime::start_in(fixture, config, false, None, Arc::new(Guard)).await;
        let quarantined = runtime.document.quarantine.clone().unwrap();
        let active = restore(&runtime.config, &backup_path);
        assert!(!active.status.success());
        assert!(String::from_utf8_lossy(&active.stderr).contains("activity lease is still held"));
        assert!(!path.exists());
        desktop.retry().unwrap();
        while !matches!(desktop.state(), ReconnectState::Blocked { .. }) {
            desktop.step().await.unwrap();
        }
        assert_eq!(
            desktop.state(),
            ReconnectState::Blocked {
                reason: ConnectionFailure::Storage
            }
        );
        assert!(matches!(
            desktop.failure(),
            Some(DocumentTransportError::Controller(
                DocumentConnectionIssue::Projection(ProjectionError::DurableHistoryMissing {
                    retained_through: 1,
                    offered_through: 0,
                    quarantined: true,
                })
            ))
        ));
        assert!(!desktop.wake().unwrap());
        let projection = desktop.session().core().projection().unwrap();
        assert!(projection.needs_snapshot());
        assert_eq!(projection.pending().next().unwrap().id, queued);
        desktop.persist().await.unwrap();
        assert_eq!(fs::read(checkpoint_path).unwrap(), checkpoint);
        assert_eq!(
            runtime.document.handle.snapshot().await.unwrap().sequence,
            0
        );

        let (fixture, config) = runtime.stop().await;
        assert!(!restore(&config, &quarantined).status.success());
        let other = fixture.root().join("other-document-backup.json");
        fs::copy(&backup_path, &other).unwrap();
        let mut other_backup: Value = serde_json::from_slice(&saved_backup).unwrap();
        other_backup["runtime_id"] = json!("ffffffffffffffffffffffffffffffff");
        fs::write(&other, serde_json::to_vec(&other_backup).unwrap()).unwrap();
        let refused = restore(&config, &other);
        assert!(!refused.status.success());
        assert!(String::from_utf8_lossy(&refused.stderr).contains("workspace does not match"));
        assert!(!path.exists());
        let repaired = restore(&config, &backup_path);
        assert!(
            repaired.status.success(),
            "{}",
            String::from_utf8_lossy(&repaired.stderr)
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&repaired.stdout).unwrap(),
            json!({"restored_through": 1})
        );
        assert!(!config.runtime.socket().exists());
        assert_eq!(fs::read(&quarantined).unwrap(), b"{broken document");
        let repaired_bytes = fs::read(&path).unwrap();
        let repeat = restore(&config, &backup_path);
        assert!(!repeat.status.success());
        assert!(
            String::from_utf8_lossy(&repeat.stderr).contains("workspace document already exists")
        );
        assert_eq!(fs::read(&path).unwrap(), repaired_bytes);
        assert_eq!(repaired_bytes, original);
        assert_eq!(fs::read(&backup_path).unwrap(), saved_backup);
        let runtime = Runtime::start_in(fixture, config, false, None, Arc::new(Guard)).await;
        desktop.retry().unwrap();
        while desktop
            .session()
            .core()
            .projection()
            .unwrap()
            .confirmed()
            .durable_through
            < 2
        {
            desktop.step().await.unwrap();
        }
        assert!(matches!(desktop.state(), ReconnectState::Live { .. }));
        assert!(desktop.failure().is_none());
        assert!(desktop.session().core().issue().is_none());
        let restored = runtime.document.handle.snapshot().await.unwrap();
        assert_eq!(restored.sequence, 2);
        assert!(
            restored
                .document
                .panels
                .contains_key(&PanelId::new("durable").unwrap())
        );
        assert!(
            restored
                .document
                .panels
                .contains_key(&PanelId::new("queued-offline").unwrap())
        );
        assert_eq!(
            restored.warnings,
            [cate_protocol::DocumentWarning::QuarantinedState]
        );
        desktop.stop();
        desktop.persist().await.unwrap();
        drop(desktop);
        runtime.stop().await;
    });
}

async fn connect_layout_client(
    session: &mut LocalDocumentSession,
    runtime: &Runtime,
    name: &str,
    key: u8,
) {
    session
        .connect(
            &runtime.config.runtime.socket(),
            ClientDeclaration {
                public_key: vec![key],
                name: name.into(),
                features: vec![],
            },
        )
        .await
        .unwrap();
    while session.core().state() != DocumentConnectionState::Live {
        session.step().await.unwrap();
    }
}
async fn layout_client(runtime: &Runtime, name: &str, key: u8) -> LocalDocumentSession {
    let mut session = LocalDocumentSession::new(ClientId::new(name).unwrap());
    connect_layout_client(&mut session, runtime, name, key).await;
    session
}
async fn await_layout_sequence(session: &mut LocalDocumentSession, sequence: u64) {
    while !session
        .core()
        .projection()
        .is_some_and(|projection| projection.confirmed().sequence >= sequence)
    {
        session.step().await.unwrap();
    }
}

#[test]
fn desktop_stateless_window_close_undo_restores_canvas_children_and_relations() {
    use cate_client::LayoutHistoryDirection as Direction;
    use cate_model::{CanvasId, Document, NodeId, Rect, Relation, RelationId};

    fn confirmed(session: &LocalDocumentSession) -> &Document {
        &session.core().projection().unwrap().confirmed().document
    }

    run(async {
        let runtime = Runtime::start_with_guard(
            false,
            None,
            Arc::new(cate_engine::PanelDocumentGuard::stateless().unwrap()),
        )
        .await;
        let mut a = layout_client(&runtime, "close-a", 92).await;
        let mut b = layout_client(&runtime, "close-b", 93).await;
        let detached = WindowId::new("detached").unwrap();
        let canvas = CanvasId::new("canvas").unwrap();
        let inside = PanelId::new("inside").unwrap();
        let outside = PanelId::new("outside").unwrap();
        let relation = Relation {
            from: inside.clone(),
            to: outside.clone(),
            from_side: None,
            to_side: None,
            waypoint: None,
        };
        let edge = RelationId::new("edge").unwrap();
        let panel = |id, kind, canvas, target| Operation::CreatePanel {
            id,
            target,
            panel: Panel {
                kind,
                canvas,
                title: "fixture".into(),
                worktree: None,
                fields: BTreeMap::new(),
            },
        };
        let batch = |operations| Batch {
            operations,
            discard: Default::default(),
        };
        a.submit(batch(vec![
            panel(
                outside,
                PanelKind::Surface,
                None,
                PlacementTarget::Window {
                    window: WindowId::main(),
                    stack: DockId::new("main-tabs").unwrap(),
                },
            ),
            panel(
                PanelId::new("owner").unwrap(),
                PanelKind::Canvas,
                Some(canvas.clone()),
                PlacementTarget::Window {
                    window: detached.clone(),
                    stack: DockId::new("detached-tabs").unwrap(),
                },
            ),
            panel(
                inside.clone(),
                PanelKind::Surface,
                None,
                PlacementTarget::CanvasNode {
                    canvas,
                    node: NodeId::new("node").unwrap(),
                    stack: DockId::new("canvas-tabs").unwrap(),
                    rect: Rect {
                        x: 10.0,
                        y: 20.0,
                        width: 500.0,
                        height: 300.0,
                    },
                },
            ),
            Operation::AddRelation {
                id: edge.clone(),
                relation: relation.clone(),
            },
        ]))
        .unwrap();
        await_layout_sequence(&mut a, 1).await;
        let original = confirmed(&a).clone();

        a.submit(batch(vec![Operation::CloseWindow {
            window: detached.clone(),
        }]))
        .unwrap();
        await_layout_sequence(&mut a, 2).await;
        let closed = confirmed(&a).clone();
        assert!(!closed.windows.contains_key(&detached));
        assert!(!closed.panels.contains_key(&inside));
        a.submit_layout_history(Direction::Undo).unwrap();
        await_layout_sequence(&mut a, 3).await;
        assert_eq!(*confirmed(&a), original);
        a.submit_layout_history(Direction::Redo).unwrap();
        await_layout_sequence(&mut a, 4).await;
        assert_eq!(*confirmed(&a), closed);

        a.submit_layout_history(Direction::Undo).unwrap();
        await_layout_sequence(&mut a, 5).await;
        await_layout_sequence(&mut b, 5).await;
        a.submit_layout_history(Direction::Redo).unwrap();
        a.disconnect();
        b.submit(batch(vec![Operation::SetTitle {
            id: inside,
            title: "peer".into(),
        }]))
        .unwrap();
        await_layout_sequence(&mut b, 6).await;
        let peer_state = confirmed(&b).clone();
        connect_layout_client(&mut a, &runtime, "close-a", 92).await;
        await_layout_sequence(&mut a, 7).await;
        assert_eq!(*confirmed(&a), peer_state);
        assert!(confirmed(&a).relations.contains_key(&edge));
        a.disconnect();
        b.disconnect();
        runtime.stop().await;
    });
}

#[test]
fn desktop_title_and_relation_undo_preserves_peer_relation_replacement() {
    use cate_client::LayoutHistoryDirection as Direction;
    use cate_model::{Document, Point, Relation, RelationId, Side};

    fn confirmed(session: &LocalDocumentSession) -> &Document {
        &session.core().projection().unwrap().confirmed().document
    }

    run(async {
        let runtime = Runtime::new().await;
        let mut a = layout_client(&runtime, "metadata-a", 90).await;
        let mut b = layout_client(&runtime, "metadata-b", 91).await;
        let stack = DockId::new("metadata-dock").unwrap();
        let from = PanelId::new("from").unwrap();
        let to = PanelId::new("to").unwrap();
        let id = RelationId::new("connection").unwrap();
        let panel = |id, target| Operation::CreatePanel {
            id,
            target,
            panel: Panel {
                kind: PanelKind::Surface,
                title: "original".into(),
                canvas: None,
                worktree: None,
                fields: BTreeMap::new(),
            },
        };
        let batch = |operations| Batch {
            operations,
            discard: Default::default(),
        };
        a.submit(batch(vec![
            panel(
                from.clone(),
                PlacementTarget::Window {
                    window: WindowId::main(),
                    stack: stack.clone(),
                },
            ),
            panel(to.clone(), PlacementTarget::Tab { stack, index: 1 }),
        ]))
        .unwrap();
        await_layout_sequence(&mut a, 1).await;
        let original = confirmed(&a).clone();
        let relation = Relation {
            from: from.clone(),
            to,
            from_side: None,
            to_side: None,
            waypoint: None,
        };
        a.submit(batch(vec![
            Operation::SetTitle {
                id: from.clone(),
                title: "renamed".into(),
            },
            Operation::CompareRelation {
                id: id.clone(),
                expected: None,
                replacement: Some(Box::new(relation.clone())),
            },
        ]))
        .unwrap();
        await_layout_sequence(&mut a, 2).await;
        let changed = confirmed(&a).clone();
        a.submit_layout_history(Direction::Undo).unwrap();
        await_layout_sequence(&mut a, 3).await;
        assert_eq!(*confirmed(&a), original);
        a.submit_layout_history(Direction::Redo).unwrap();
        await_layout_sequence(&mut a, 4).await;
        assert_eq!(*confirmed(&a), changed);

        await_layout_sequence(&mut b, 4).await;
        a.submit_layout_history(Direction::Undo).unwrap();
        a.disconnect();
        let peer_relation = Relation {
            waypoint: Some(Point { x: 1.0, y: 1.0 }),
            ..relation
        };
        b.submit(batch(vec![
            Operation::RemoveRelation { id: id.clone() },
            Operation::AddRelation {
                id: id.clone(),
                relation: peer_relation.clone(),
            },
        ]))
        .unwrap();
        await_layout_sequence(&mut b, 5).await;
        connect_layout_client(&mut a, &runtime, "metadata-a", 90).await;
        await_layout_sequence(&mut a, 6).await;
        assert_eq!(confirmed(&a).relations[&id], peer_relation);
        assert_eq!(confirmed(&a).panels[&from].title, "original");
        a.submit_layout_history(Direction::Redo).unwrap();
        await_layout_sequence(&mut a, 7).await;
        assert_eq!(confirmed(&a).relations[&id], peer_relation);
        assert_eq!(confirmed(&a).panels[&from].title, "renamed");

        let compare = |expected: &Relation, replacement: Option<&Relation>| {
            batch(vec![Operation::CompareRelation {
                id: id.clone(),
                expected: Some(Box::new(expected.clone())),
                replacement: replacement.cloned().map(Box::new),
            }])
        };
        let edited = Relation {
            from_side: Some(Side::Right),
            waypoint: Some(Point { x: 2.0, y: 2.0 }),
            ..peer_relation.clone()
        };
        a.submit(compare(&peer_relation, Some(&edited))).unwrap();
        await_layout_sequence(&mut a, 8).await;
        assert_eq!(confirmed(&a).relations[&id], edited);
        await_layout_sequence(&mut b, 8).await;
        assert_eq!(confirmed(&b).relations[&id], edited);

        a.submit(compare(&edited, None)).unwrap();
        await_layout_sequence(&mut a, 9).await;
        assert!(!confirmed(&a).relations.contains_key(&id));
        await_layout_sequence(&mut b, 9).await;
        assert!(!confirmed(&b).relations.contains_key(&id));

        a.submit_layout_history(Direction::Undo).unwrap();
        await_layout_sequence(&mut a, 10).await;
        assert_eq!(confirmed(&a).relations[&id], edited);
        a.submit_layout_history(Direction::Undo).unwrap();
        await_layout_sequence(&mut a, 11).await;
        assert_eq!(confirmed(&a).relations[&id], peer_relation);
        let history = a.core().projection().unwrap().layout_history();
        assert!(history.can_redo);

        // Queue a removal before the peer's edit reaches this client.
        a.submit(compare(&peer_relation, None)).unwrap();
        a.disconnect();
        await_layout_sequence(&mut b, 11).await;
        let remote = Relation {
            waypoint: Some(Point { x: 3.0, y: 3.0 }),
            ..peer_relation.clone()
        };
        b.submit(compare(&peer_relation, Some(&remote))).unwrap();
        await_layout_sequence(&mut b, 12).await;
        connect_layout_client(&mut a, &runtime, "metadata-a", 90).await;
        await_layout_sequence(&mut a, 13).await;
        assert_eq!(confirmed(&a).relations[&id], remote);
        assert_eq!(a.core().projection().unwrap().layout_history(), history);

        a.disconnect();
        b.disconnect();
        runtime.stop().await;
    });
}

#[test]
fn desktop_mixed_layout_undo_preserves_a_peers_split_resize_and_redoes_only_geometry() {
    use cate_client::LayoutHistoryDirection as Direction;
    use cate_model::{Axis, CanvasId, Document, NodeId, Rect};

    fn confirmed(session: &LocalDocumentSession) -> &Document {
        &session.core().projection().unwrap().confirmed().document
    }

    run(async {
        let runtime = Runtime::new().await;
        let mut a = layout_client(&runtime, "mixed-a", 88).await;
        let mut b = layout_client(&runtime, "mixed-b", 89).await;
        let left = DockId::new("left").unwrap();
        let split = DockId::new("split").unwrap();
        let moving = PanelId::new("moving").unwrap();
        let canvas = CanvasId::new("canvas").unwrap();
        let node = NodeId::new("node").unwrap();
        let rect = Rect {
            x: 0.0,
            y: 0.0,
            width: 100.0,
            height: 100.0,
        };
        let panel = |id, kind, canvas, target| Operation::CreatePanel {
            id: PanelId::new(id).unwrap(),
            target,
            panel: Panel {
                kind,
                title: "fixture".into(),
                canvas,
                worktree: None,
                fields: BTreeMap::new(),
            },
        };
        let batch = |operations| Batch {
            operations,
            discard: Default::default(),
        };
        a.submit(batch(vec![
            panel(
                "fixed",
                PanelKind::Surface,
                None,
                PlacementTarget::Window {
                    window: WindowId::main(),
                    stack: left.clone(),
                },
            ),
            panel(
                "canvas",
                PanelKind::Canvas,
                Some(canvas.clone()),
                PlacementTarget::Split {
                    stack: left.clone(),
                    new_stack: DockId::new("right").unwrap(),
                    split: split.clone(),
                    axis: Axis::Horizontal,
                    ratio: 0.5,
                    before: false,
                },
            ),
            panel(
                "inside",
                PanelKind::Surface,
                None,
                PlacementTarget::CanvasNode {
                    canvas: canvas.clone(),
                    node: node.clone(),
                    stack: DockId::new("canvas-dock").unwrap(),
                    rect,
                },
            ),
            panel(
                "moving",
                PanelKind::Surface,
                None,
                PlacementTarget::Window {
                    window: WindowId::new("detached").unwrap(),
                    stack: DockId::new("detached-dock").unwrap(),
                },
            ),
        ]))
        .unwrap();
        await_layout_sequence(&mut a, 1).await;
        let original = confirmed(&a).clone();
        let resized = Rect {
            width: 160.0,
            ..rect
        };
        let size = |ratios| Operation::SetSplitRatios {
            split: split.clone(),
            ratios,
        };
        let geometry = |rect| Operation::SetNodeRect {
            canvas: canvas.clone(),
            node: node.clone(),
            rect,
        };
        a.submit(batch(vec![
            size(vec![3.0, 1.0]),
            Operation::MovePanel {
                id: moving,
                target: PlacementTarget::Tab {
                    stack: left,
                    index: 1,
                },
            },
            geometry(resized),
        ]))
        .unwrap();
        await_layout_sequence(&mut a, 2).await;
        let changed = confirmed(&a).clone();
        a.submit_layout_history(Direction::Undo).unwrap();
        await_layout_sequence(&mut a, 3).await;
        assert_eq!(*confirmed(&a), original);
        a.submit_layout_history(Direction::Redo).unwrap();
        await_layout_sequence(&mut a, 4).await;
        assert_eq!(*confirmed(&a), changed);

        await_layout_sequence(&mut b, 4).await;
        a.submit_layout_history(Direction::Undo).unwrap();
        a.disconnect();
        b.submit(batch(vec![
            size(vec![1.0, 3.0]),
            geometry(Rect { y: 90.0, ..resized }),
        ]))
        .unwrap();
        await_layout_sequence(&mut b, 5).await;
        let peer_state = confirmed(&b).clone();
        connect_layout_client(&mut a, &runtime, "mixed-a", 88).await;
        await_layout_sequence(&mut a, 6).await;
        assert_eq!(confirmed(&a).windows, peer_state.windows);
        assert_eq!(
            confirmed(&a).canvases[&canvas].nodes[&node].rect,
            Rect { y: 90.0, ..rect }
        );

        a.submit_layout_history(Direction::Redo).unwrap();
        await_layout_sequence(&mut a, 7).await;
        assert_eq!(*confirmed(&a), peer_state);
        a.disconnect();
        b.disconnect();
        runtime.stop().await;
    });
}

#[test]
fn desktop_batch_placement_undo_restores_all_roots_or_preserves_the_entire_peer_edit() {
    use cate_client::LayoutHistoryDirection as Direction;
    use cate_model::Document;

    fn confirmed(session: &LocalDocumentSession) -> &Document {
        &session.core().projection().unwrap().confirmed().document
    }

    run(async {
        let runtime = Runtime::new().await;
        let mut a = layout_client(&runtime, "batch-a", 85).await;
        let mut b = layout_client(&runtime, "batch-b", 86).await;
        let main = WindowId::main();
        let first = WindowId::new("first").unwrap();
        let second = WindowId::new("second").unwrap();
        let peer_window = WindowId::new("peer-window").unwrap();
        let left = PanelId::new("left").unwrap();
        let right = PanelId::new("right").unwrap();
        let peer = PanelId::new("peer").unwrap();
        let stack = DockId::new("main-tabs").unwrap();
        let window = |window: &WindowId, stack: DockId| PlacementTarget::Window {
            window: window.clone(),
            stack,
        };
        let panel = |id, target| Operation::CreatePanel {
            id,
            target,
            panel: Panel {
                kind: PanelKind::Surface,
                title: "fixture".into(),
                canvas: None,
                worktree: None,
                fields: BTreeMap::new(),
            },
        };
        a.submit(Batch {
            operations: vec![
                panel(PanelId::new("fixed").unwrap(), window(&main, stack.clone())),
                panel(
                    left.clone(),
                    window(&first, DockId::new("first-tab").unwrap()),
                ),
                panel(
                    right.clone(),
                    window(&second, DockId::new("second-tab").unwrap()),
                ),
                panel(
                    peer.clone(),
                    window(&peer_window, DockId::new("peer-tab").unwrap()),
                ),
            ],
            discard: Default::default(),
        })
        .unwrap();
        await_layout_sequence(&mut a, 1).await;
        let original = confirmed(&a).clone();
        a.submit(Batch {
            operations: vec![
                Operation::MovePanel {
                    id: left,
                    target: PlacementTarget::Tab {
                        stack: stack.clone(),
                        index: 1,
                    },
                },
                Operation::MovePanel {
                    id: right,
                    target: PlacementTarget::Tab { stack, index: 2 },
                },
            ],
            discard: Default::default(),
        })
        .unwrap();
        await_layout_sequence(&mut a, 2).await;
        let grouped = confirmed(&a).clone();
        assert!(!grouped.windows.contains_key(&first));
        assert!(!grouped.windows.contains_key(&second));

        a.submit_layout_history(Direction::Undo).unwrap();
        await_layout_sequence(&mut a, 3).await;
        assert_eq!(*confirmed(&a), original);
        a.submit_layout_history(Direction::Redo).unwrap();
        await_layout_sequence(&mut a, 4).await;
        assert_eq!(*confirmed(&a), grouped);

        await_layout_sequence(&mut b, 4).await;
        a.submit_layout_history(Direction::Undo).unwrap();
        a.disconnect();
        b.submit(Batch {
            operations: vec![Operation::MovePanel {
                id: peer,
                target: window(&first, DockId::new("new-peer-tab").unwrap()),
            }],
            discard: Default::default(),
        })
        .unwrap();
        await_layout_sequence(&mut b, 5).await;
        let with_peer = confirmed(&b).clone();
        connect_layout_client(&mut a, &runtime, "batch-a", 85).await;
        await_layout_sequence(&mut a, 6).await;
        assert_eq!(*confirmed(&a), with_peer);
        assert!(!a.core().projection().unwrap().layout_history().can_redo);
        a.disconnect();
        b.disconnect();
        runtime.stop().await;
    });
}

#[test]
fn desktop_placement_undo_restores_a_collapsed_split_and_preserves_peer_moves() {
    use cate_client::LayoutHistoryDirection as Direction;
    use cate_model::{Axis, Document};

    fn confirmed(session: &LocalDocumentSession) -> &Document {
        &session.core().projection().unwrap().confirmed().document
    }

    run(async {
        let runtime = Runtime::new().await;
        let mut a = layout_client(&runtime, "placement-a", 83).await;
        let mut b = layout_client(&runtime, "placement-b", 84).await;
        let main = WindowId::main();
        let detached = WindowId::new("detached").unwrap();
        let unrelated = WindowId::new("peer-window").unwrap();
        let left = DockId::new("left").unwrap();
        let right = DockId::new("right").unwrap();
        let split = DockId::new("split").unwrap();
        let moving = PanelId::new("move").unwrap();
        let peer = PanelId::new("peer").unwrap();
        let window = |window: &WindowId, stack: DockId| PlacementTarget::Window {
            window: window.clone(),
            stack,
        };
        let panel = |id, target| Operation::CreatePanel {
            id,
            target,
            panel: Panel {
                kind: PanelKind::Surface,
                title: "fixture".into(),
                canvas: None,
                worktree: None,
                fields: BTreeMap::new(),
            },
        };
        a.submit(Batch {
            operations: vec![
                panel(PanelId::new("fixed").unwrap(), window(&main, left.clone())),
                panel(
                    moving.clone(),
                    PlacementTarget::Split {
                        stack: left,
                        new_stack: right,
                        split,
                        axis: Axis::Horizontal,
                        ratio: 0.375,
                        before: false,
                    },
                ),
                panel(
                    peer.clone(),
                    window(&unrelated, DockId::new("peer-stack").unwrap()),
                ),
            ],
            discard: Default::default(),
        })
        .unwrap();
        await_layout_sequence(&mut a, 1).await;
        let original = confirmed(&a).windows[&main].clone();
        let move_panel = |id, target| Batch {
            operations: vec![Operation::MovePanel { id, target }],
            discard: Default::default(),
        };
        let detached_stack = DockId::new("detached-stack").unwrap();
        a.submit(move_panel(
            moving.clone(),
            window(&detached, detached_stack.clone()),
        ))
        .unwrap();
        await_layout_sequence(&mut a, 2).await;
        assert_ne!(confirmed(&a).windows[&main], original);
        let detached_document = confirmed(&a).clone();

        a.submit_layout_history(Direction::Undo).unwrap();
        await_layout_sequence(&mut a, 3).await;
        assert_eq!(confirmed(&a).windows[&main], original);
        assert!(!confirmed(&a).windows.contains_key(&detached));
        a.submit_layout_history(Direction::Redo).unwrap();
        await_layout_sequence(&mut a, 4).await;
        assert_eq!(*confirmed(&a), detached_document);

        await_layout_sequence(&mut b, 4).await;
        a.submit_layout_history(Direction::Undo).unwrap();
        a.disconnect();
        b.submit(move_panel(
            peer,
            PlacementTarget::Tab {
                stack: detached_stack,
                index: 1,
            },
        ))
        .unwrap();
        await_layout_sequence(&mut b, 5).await;
        let with_peer_move = confirmed(&b).clone();
        connect_layout_client(&mut a, &runtime, "placement-a", 83).await;
        await_layout_sequence(&mut a, 6).await;
        assert_eq!(*confirmed(&a), with_peer_move);
        assert!(!a.core().projection().unwrap().layout_history().can_redo);
        a.disconnect();
        b.disconnect();
        runtime.stop().await;
    });
}

#[test]
fn desktop_geometry_undo_preserves_a_peers_new_coordinate_and_redoes_only_its_own_change() {
    use cate_client::LayoutHistoryDirection as Direction;
    use cate_model::{CanvasId, NodeId, Rect};

    run(async {
        let runtime = Runtime::new().await;
        let mut a = layout_client(&runtime, "geometry-a", 81).await;
        let mut b = layout_client(&runtime, "geometry-b", 82).await;
        let canvas = CanvasId::new("canvas").unwrap();
        let node = NodeId::new("shape").unwrap();
        let initial = Rect {
            x: 0.0,
            y: 0.0,
            width: 100.0,
            height: 100.0,
        };
        let panel = |kind, canvas| Panel {
            kind,
            title: "fixture".into(),
            canvas,
            worktree: None,
            fields: BTreeMap::new(),
        };
        a.submit(Batch {
            operations: vec![
                Operation::CreatePanel {
                    id: PanelId::new("root").unwrap(),
                    panel: panel(PanelKind::Canvas, Some(canvas.clone())),
                    target: PlacementTarget::Window {
                        window: WindowId::main(),
                        stack: DockId::new("main").unwrap(),
                    },
                },
                Operation::CreatePanel {
                    id: PanelId::new("child").unwrap(),
                    panel: panel(PanelKind::Surface, None),
                    target: PlacementTarget::CanvasNode {
                        canvas: canvas.clone(),
                        node: node.clone(),
                        stack: DockId::new("node-dock").unwrap(),
                        rect: initial,
                    },
                },
            ],
            discard: Default::default(),
        })
        .unwrap();
        await_layout_sequence(&mut a, 1).await;
        let set = |rect| Batch {
            operations: vec![Operation::SetNodeRect {
                canvas: canvas.clone(),
                node: node.clone(),
                rect,
            }],
            discard: Default::default(),
        };
        let observed = |session: &LocalDocumentSession| {
            session
                .core()
                .projection()
                .unwrap()
                .confirmed()
                .document
                .canvases[&canvas]
                .nodes[&node]
                .rect
        };
        a.submit(set(Rect {
            x: 30.0,
            width: 140.0,
            ..initial
        }))
        .unwrap();
        assert!(
            !a.core()
                .projection()
                .unwrap()
                .available_layout_history()
                .can_undo
        );
        await_layout_sequence(&mut a, 2).await;
        await_layout_sequence(&mut b, 2).await;
        assert!(a.core().projection().unwrap().layout_history().can_undo);
        assert!(!b.core().projection().unwrap().layout_history().can_undo);

        a.submit_layout_history(Direction::Undo).unwrap();
        a.disconnect();
        b.submit(set(Rect {
            x: 60.0,
            width: 140.0,
            ..initial
        }))
        .unwrap();
        await_layout_sequence(&mut b, 3).await;
        connect_layout_client(&mut a, &runtime, "geometry-a", 81).await;
        await_layout_sequence(&mut a, 4).await;
        await_layout_sequence(&mut b, 4).await;
        assert_eq!(observed(&a), Rect { x: 60.0, ..initial });
        assert_eq!(observed(&a), observed(&b));
        a.submit_layout_history(Direction::Redo).unwrap();
        await_layout_sequence(&mut a, 5).await;
        assert_eq!(
            observed(&a),
            Rect {
                x: 60.0,
                width: 140.0,
                ..initial
            }
        );
        await_layout_sequence(&mut b, 5).await;
        let expected = observed(&a);
        a.submit(Batch {
            operations: vec![Operation::CompareNodeRect {
                canvas: canvas.clone(),
                node: node.clone(),
                expected,
                replacement: Rect {
                    x: 100.0,
                    y: 40.0,
                    ..expected
                },
            }],
            discard: Default::default(),
        })
        .unwrap();
        a.disconnect();
        let peer_geometry = Rect {
            x: 80.0,
            width: 180.0,
            ..expected
        };
        b.submit(set(peer_geometry)).unwrap();
        await_layout_sequence(&mut b, 6).await;
        connect_layout_client(&mut a, &runtime, "geometry-a", 81).await;
        await_layout_sequence(&mut a, 7).await;
        await_layout_sequence(&mut b, 7).await;
        assert_eq!(
            observed(&a),
            Rect {
                y: 40.0,
                ..peer_geometry
            }
        );
        assert_eq!(observed(&a), observed(&b));
        a.submit_layout_history(Direction::Undo).unwrap();
        await_layout_sequence(&mut a, 8).await;
        assert_eq!(observed(&a), peer_geometry);

        await_layout_sequence(&mut b, 8).await;
        let before_resize = observed(&a);
        a.submit(Batch {
            operations: vec![Operation::CompareNodeResize {
                canvas: canvas.clone(),
                node: node.clone(),
                expected: before_resize,
                replacement: Rect {
                    x: before_resize.x + 12.0,
                    width: before_resize.width - 12.0,
                    y: before_resize.y + 8.0,
                    height: before_resize.height - 8.0,
                },
                anchors: cate_model::ResizeAnchors {
                    right: true,
                    bottom: true,
                },
                minimum: cate_model::SURFACE_DEFINITION.minimum_size,
            }],
            discard: Default::default(),
        })
        .unwrap();
        a.disconnect();
        let peer_moved = Rect {
            x: before_resize.x + 4.0,
            ..before_resize
        };
        b.submit(set(peer_moved)).unwrap();
        await_layout_sequence(&mut b, 9).await;
        connect_layout_client(&mut a, &runtime, "geometry-a", 81).await;
        await_layout_sequence(&mut a, 10).await;
        await_layout_sequence(&mut b, 10).await;
        let resized = Rect {
            y: peer_moved.y + 8.0,
            height: peer_moved.height - 8.0,
            ..peer_moved
        };
        assert_eq!(observed(&a), resized);
        assert_eq!(observed(&a), observed(&b));

        a.submit_layout_history(Direction::Undo).unwrap();
        a.disconnect();
        let peer_resized = Rect {
            height: resized.height + 20.0,
            ..resized
        };
        b.submit(set(peer_resized)).unwrap();
        await_layout_sequence(&mut b, 11).await;
        connect_layout_client(&mut a, &runtime, "geometry-a", 81).await;
        await_layout_sequence(&mut a, 12).await;
        assert_eq!(observed(&a), peer_resized);
        assert!(!a.core().projection().unwrap().layout_history().can_redo);

        a.submit(Batch {
            operations: vec![Operation::CompareNodeResize {
                canvas: canvas.clone(),
                node: node.clone(),
                expected: peer_resized,
                replacement: Rect {
                    y: peer_resized.y + 4.0,
                    height: peer_resized.height - 4.0,
                    ..peer_resized
                },
                anchors: cate_model::ResizeAnchors {
                    right: false,
                    bottom: true,
                },
                minimum: cate_model::SURFACE_DEFINITION.minimum_size,
            }],
            discard: Default::default(),
        })
        .unwrap();
        await_layout_sequence(&mut a, 13).await;
        a.submit_layout_history(Direction::Undo).unwrap();
        await_layout_sequence(&mut a, 14).await;
        assert_eq!(observed(&a), peer_resized);
        a.submit_layout_history(Direction::Redo).unwrap();
        a.disconnect();
        await_layout_sequence(&mut b, 14).await;
        let latest_peer = Rect {
            y: peer_resized.y + 10.0,
            ..peer_resized
        };
        b.submit(set(latest_peer)).unwrap();
        await_layout_sequence(&mut b, 15).await;
        connect_layout_client(&mut a, &runtime, "geometry-a", 81).await;
        await_layout_sequence(&mut a, 16).await;
        assert_eq!(observed(&a), latest_peer);

        a.submit(Batch {
            operations: vec![Operation::CompareNodeResize {
                canvas: canvas.clone(),
                node: node.clone(),
                expected: latest_peer,
                replacement: Rect {
                    width: latest_peer.width + 12.0,
                    ..latest_peer
                },
                anchors: Default::default(),
                minimum: cate_model::SURFACE_DEFINITION.minimum_size,
            }],
            discard: Default::default(),
        })
        .unwrap();
        a.disconnect();
        await_layout_sequence(&mut b, 16).await;
        b.submit(Batch {
            operations: vec![Operation::CreatePanel {
                id: PanelId::new("peer-pane").unwrap(),
                panel: panel(PanelKind::Surface, None),
                target: PlacementTarget::Split {
                    stack: DockId::new("node-dock").unwrap(),
                    new_stack: DockId::new("peer-stack").unwrap(),
                    split: DockId::new("peer-split").unwrap(),
                    axis: cate_model::Axis::Horizontal,
                    ratio: 0.5,
                    before: false,
                },
            }],
            discard: Default::default(),
        })
        .unwrap();
        await_layout_sequence(&mut b, 17).await;
        connect_layout_client(&mut a, &runtime, "geometry-a", 81).await;
        await_layout_sequence(&mut a, 18).await;
        await_layout_sequence(&mut b, 18).await;
        assert_eq!(observed(&a), latest_peer);
        assert_eq!(observed(&a), observed(&b));
        a.disconnect();
        b.disconnect();
        runtime.stop().await;
    });
}

#[test]
fn desktop_shared_border_resize_replays_and_undoes_as_one_guarded_operation() {
    use cate_client::LayoutHistoryDirection::{Redo, Undo};
    use cate_model::{CanvasId, CanvasRectChange, NodeId, Rect, SURFACE_DEFINITION, Side};

    run(async {
        let runtime = Runtime::new().await;
        let mut a = layout_client(&runtime, "edge-a", 83).await;
        let mut b = layout_client(&runtime, "edge-b", 84).await;
        let canvas = CanvasId::new("canvas").unwrap();
        let left = NodeId::new("left").unwrap();
        let right = NodeId::new("right").unwrap();
        let parked = NodeId::new("parked").unwrap();
        let base = Rect {
            x: 0.0,
            y: 0.0,
            width: 300.0,
            height: 320.0,
        };
        let neighbor = Rect { x: 300.0, ..base };
        let parked_rect = Rect {
            x: 330.0,
            y: 230.0,
            ..base
        };
        let panel = |kind, canvas| Panel {
            kind,
            title: "fixture".into(),
            canvas,
            worktree: None,
            fields: Default::default(),
        };
        let create_node = |node: &NodeId, rect| Operation::CreatePanel {
            id: PanelId::new(node.as_str()).unwrap(),
            panel: panel(PanelKind::Surface, None),
            target: PlacementTarget::CanvasNode {
                canvas: canvas.clone(),
                node: node.clone(),
                rect,
                stack: DockId::new(format!("{}-stack", node.as_str())).unwrap(),
            },
        };
        let batch = |operations| Batch {
            operations,
            discard: Default::default(),
        };
        a.submit(batch(vec![
            Operation::CreatePanel {
                id: PanelId::new("root").unwrap(),
                panel: panel(PanelKind::Canvas, Some(canvas.clone())),
                target: PlacementTarget::Window {
                    window: WindowId::main(),
                    stack: DockId::new("main").unwrap(),
                },
            },
            create_node(&left, base),
            create_node(&right, neighbor),
            create_node(&parked, parked_rect),
        ]))
        .unwrap();
        await_layout_sequence(&mut a, 1).await;
        let observed = |client: &LocalDocumentSession| {
            let nodes = &client
                .core()
                .projection()
                .unwrap()
                .confirmed()
                .document
                .canvases[&canvas]
                .nodes;
            (nodes[&left].rect, nodes[&right].rect)
        };
        let from = (base, neighbor);
        let to = (
            Rect {
                width: 330.0,
                ..base
            },
            Rect {
                x: 330.0,
                width: 270.0,
                ..neighbor
            },
        );
        let resize = |from: (Rect, Rect), to: (Rect, Rect)| {
            let changes = [(&left, from.0, to.0), (&right, from.1, to.1)]
                .into_iter()
                .map(|(node, expected, replacement)| CanvasRectChange {
                    node: node.clone(),
                    expected,
                    replacement,
                    minimum: SURFACE_DEFINITION.minimum_size,
                })
                .collect();
            batch(vec![Operation::CompareSharedBorderResize {
                canvas: canvas.clone(),
                node: left.clone(),
                side: Side::Right,
                neighbors: vec![right.clone()],
                changes,
            }])
        };
        let peer_rect = |rect| {
            batch(vec![Operation::SetNodeRect {
                canvas: canvas.clone(),
                node: right.clone(),
                rect,
            }])
        };
        a.submit(resize(from, to)).unwrap();
        await_layout_sequence(&mut a, 2).await;
        await_layout_sequence(&mut b, 2).await;
        assert_eq!(observed(&a), to);
        assert_eq!(observed(&b), to);
        a.submit_layout_history(Undo).unwrap();
        await_layout_sequence(&mut a, 3).await;
        assert_eq!(observed(&a), from);
        assert_eq!(
            a.core().projection().unwrap().confirmed().document.canvases[&canvas].nodes[&parked]
                .rect,
            parked_rect,
        );
        a.submit_layout_history(Redo).unwrap();
        await_layout_sequence(&mut a, 4).await;
        assert_eq!(observed(&a), to);

        // Orthogonal motion may change the overlap interval without breaking
        // the group. The queued undo preserves that peer motion.
        a.submit_layout_history(Undo).unwrap();
        a.disconnect();
        await_layout_sequence(&mut b, 4).await;
        b.submit(peer_rect(Rect { y: 15.0, ..to.1 })).unwrap();
        await_layout_sequence(&mut b, 5).await;
        connect_layout_client(&mut a, &runtime, "edge-a", 83).await;
        await_layout_sequence(&mut a, 6).await;
        assert_eq!(
            observed(&a),
            (
                base,
                Rect {
                    y: 15.0,
                    ..neighbor
                }
            )
        );

        // The neighbor stays within the border tolerance but changes on
        // the guarded axis. The redo moves neither member.
        a.submit_layout_history(Redo).unwrap();
        a.disconnect();
        await_layout_sequence(&mut b, 6).await;
        let peer = Rect {
            x: 301.0,
            y: 15.0,
            width: 299.0,
            ..neighbor
        };
        b.submit(peer_rect(peer)).unwrap();
        await_layout_sequence(&mut b, 7).await;
        connect_layout_client(&mut a, &runtime, "edge-a", 83).await;
        await_layout_sequence(&mut a, 8).await;
        assert_eq!(observed(&a), (base, peer));

        // A newly overlapping neighbor also invalidates the entire group.
        a.submit(resize(
            (base, peer),
            (
                Rect {
                    width: 310.0,
                    ..base
                },
                Rect {
                    x: 311.0,
                    width: 289.0,
                    ..peer
                },
            ),
        ))
        .unwrap();
        a.disconnect();
        await_layout_sequence(&mut b, 8).await;
        b.submit(batch(vec![create_node(
            &NodeId::new("extra").unwrap(),
            Rect {
                x: 300.0,
                y: 240.0,
                ..base
            },
        )]))
        .unwrap();
        await_layout_sequence(&mut b, 9).await;
        connect_layout_client(&mut a, &runtime, "edge-a", 83).await;
        await_layout_sequence(&mut a, 10).await;
        await_layout_sequence(&mut b, 10).await;
        assert_eq!(observed(&a), (base, peer));
        assert_eq!(observed(&a), observed(&b));
        a.disconnect();
        b.disconnect();
        runtime.stop().await;
    });
}

#[test]
fn desktop_canvas_arrangement_is_atomic_through_undo_and_peer_edits() {
    use cate_client::LayoutHistoryDirection::{Redo, Undo};
    use cate_model::{CanvasId, CanvasRectChange, NodeId, Rect, SURFACE_DEFINITION};

    run(async {
        let runtime = Runtime::new().await;
        let mut a = layout_client(&runtime, "arrange-a", 85).await;
        let mut b = layout_client(&runtime, "arrange-b", 86).await;
        let canvas = CanvasId::new("canvas").unwrap();
        let first = NodeId::new("first").unwrap();
        let second = NodeId::new("second").unwrap();
        let added = NodeId::new("added").unwrap();
        let base = Rect {
            x: 0.0,
            y: 0.0,
            width: 300.0,
            height: 320.0,
        };
        let original = Rect {
            x: 460.0,
            y: 80.0,
            ..base
        };
        let aligned = Rect { x: 316.0, ..base };
        let panel = |kind, canvas| Panel {
            kind,
            title: "fixture".into(),
            canvas,
            worktree: None,
            fields: Default::default(),
        };
        let create_node = |node: &NodeId, rect| Operation::CreatePanel {
            id: PanelId::new(node.as_str()).unwrap(),
            panel: panel(PanelKind::Surface, None),
            target: PlacementTarget::CanvasNode {
                canvas: canvas.clone(),
                node: node.clone(),
                rect,
                stack: DockId::new(format!("{}-stack", node.as_str())).unwrap(),
            },
        };
        let batch = |operations| Batch {
            operations,
            discard: Default::default(),
        };
        a.submit(batch(vec![
            Operation::CreatePanel {
                id: PanelId::new("root").unwrap(),
                panel: panel(PanelKind::Canvas, Some(canvas.clone())),
                target: PlacementTarget::Window {
                    window: WindowId::main(),
                    stack: DockId::new("main").unwrap(),
                },
            },
            create_node(&first, base),
            create_node(&second, original),
        ]))
        .unwrap();
        await_layout_sequence(&mut a, 1).await;

        let observed = |client: &LocalDocumentSession, node: &NodeId| {
            client
                .core()
                .projection()
                .unwrap()
                .confirmed()
                .document
                .canvases[&canvas]
                .nodes[node]
                .rect
        };
        let arrange = |expected: [Rect; 2], replacement: [Rect; 2]| {
            let changes = [&first, &second]
                .into_iter()
                .zip(expected)
                .zip(replacement)
                .map(|((node, expected), replacement)| CanvasRectChange {
                    node: node.clone(),
                    expected,
                    replacement,
                    minimum: SURFACE_DEFINITION.minimum_size,
                })
                .collect();
            batch(vec![Operation::CompareCanvasArrangement {
                canvas: canvas.clone(),
                entire_canvas: true,
                changes,
            }])
        };
        a.submit(arrange([base, original], [base, aligned]))
            .unwrap();
        await_layout_sequence(&mut a, 2).await;
        await_layout_sequence(&mut b, 2).await;
        assert_eq!(observed(&b, &second), aligned);
        a.submit_layout_history(Undo).unwrap();
        await_layout_sequence(&mut a, 3).await;
        assert_eq!(observed(&a, &second), original);
        a.submit_layout_history(Redo).unwrap();
        await_layout_sequence(&mut a, 4).await;
        assert_eq!(observed(&a, &second), aligned);

        a.submit_layout_history(Undo).unwrap();
        a.disconnect();
        await_layout_sequence(&mut b, 4).await;
        let moved = Rect { y: 18.0, ..base };
        b.submit(batch(vec![Operation::SetNodeRect {
            canvas: canvas.clone(),
            node: first.clone(),
            rect: moved,
        }]))
        .unwrap();
        await_layout_sequence(&mut b, 5).await;
        connect_layout_client(&mut a, &runtime, "arrange-a", 85).await;
        await_layout_sequence(&mut a, 6).await;
        // The peer changed the unchanged participant, so undo preserves both nodes.
        assert_eq!(observed(&a, &first), moved);
        assert_eq!(observed(&a, &second), aligned);

        a.submit(arrange([moved, aligned], [base, original]))
            .unwrap();
        a.disconnect();
        await_layout_sequence(&mut b, 6).await;
        let added_rect = Rect { x: 660.0, ..base };
        b.submit(batch(vec![create_node(&added, added_rect)]))
            .unwrap();
        await_layout_sequence(&mut b, 7).await;
        connect_layout_client(&mut a, &runtime, "arrange-a", 85).await;
        await_layout_sequence(&mut a, 8).await;
        await_layout_sequence(&mut b, 8).await;
        for client in [&a, &b] {
            assert_eq!(observed(client, &first), moved);
            assert_eq!(observed(client, &second), aligned);
            assert_eq!(observed(client, &added), added_rect);
        }
        a.disconnect();
        b.disconnect();
        runtime.stop().await;
    });
}

fn batch(id: &str, data: &str) -> Batch {
    Batch {
        operations: vec![Operation::CreatePanel {
            id: PanelId::new(id).unwrap(),
            panel: Panel {
                kind: PanelKind::Editor,
                title: "fixture".into(),
                canvas: None,
                worktree: None,
                fields: BTreeMap::from([("data".into(), json!(data))]),
            },
            target: PlacementTarget::Window {
                window: WindowId::main(),
                stack: DockId::new("main").unwrap(),
            },
        }],
        discard: Default::default(),
    }
}
fn mutation(snapshot: &DocumentSnapshot, counter: u64, batch: Batch) -> DocumentMutation {
    DocumentMutation {
        epoch: snapshot.epoch.clone(),
        base_sequence: snapshot.sequence,
        key: OperationKey {
            client: ClientId::new("fixture").unwrap(),
            counter,
        },
        batch,
    }
}

async fn send_core(
    core: &mut DocumentConnection,
    connection: DocumentConnectionId,
    peer: &mut Peer,
) {
    for effect in core.take_requests().unwrap() {
        assert_eq!(effect.connection, connection);
        peer.write.enqueue(&Frame::Control(effect.message)).unwrap();
        peer.write.flush().await.unwrap();
    }
}
async fn drive_core(
    core: &mut DocumentConnection,
    connection: DocumentConnectionId,
    peer: &mut Peer,
    sequence: u64,
) {
    for _ in 0..24 {
        if core.state() == DocumentConnectionState::Live
            && core.projection().is_some_and(|projection| {
                projection.confirmed().sequence == sequence && projection.pending().count() == 0
            })
        {
            return;
        }
        assert_ne!(
            core.state(),
            DocumentConnectionState::Blocked,
            "{:?}",
            core.issue()
        );
        send_core(core, connection, peer).await;
        let (id, reply) = peer.receive().await;
        core.receive(connection, Message::Response { id, reply })
            .unwrap();
    }
    panic!("document connection did not converge");
}

#[test]
fn client_connection_recovers_a_lost_native_ack_then_sends_offline_edits_without_manual_reconciliation()
 {
    run(async {
        let runtime = Runtime::new().await;
        let mut core = DocumentConnection::new(ClientId::new("rpc-core").unwrap());
        let old = core.attach().unwrap();
        let mut peer = runtime.peer(Some(1), false).await;
        send_core(&mut core, old, &mut peer).await;
        let (id, reply) = peer.receive().await;
        core.receive(old, Message::Response { id, reply }).unwrap();
        let edit = core.submit(batch("panel", "text")).unwrap();
        send_core(&mut core, old, &mut peer).await;
        // The runtime accepts the mutation, while this client deliberately does
        // not consume its ack or feed response before losing the transport.
        timeout(Duration::from_secs(5), async {
            while runtime.document.handle.snapshot().await.unwrap().sequence != 1 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        core.connection_lost(old);
        drop(peer);
        assert!(core.withdraw(edit).is_err());
        let connection = core.attach().unwrap();
        let mut peer = runtime.peer(Some(1), false).await;
        core.receive(
            old,
            Message::Response {
                id: 1,
                reply: Reply::Ok(Value::Null),
            },
        )
        .unwrap();
        drive_core(&mut core, connection, &mut peer, 1).await;
        assert_eq!(
            runtime
                .document
                .handle
                .snapshot()
                .await
                .unwrap()
                .document
                .panels
                .len(),
            1
        );
        core.connection_lost(connection);
        drop(peer);
        core.submit(Batch {
            operations: vec![Operation::SetTitle {
                id: PanelId::new("panel").unwrap(),
                title: "offline edit".into(),
            }],
            discard: Default::default(),
        })
        .unwrap();
        assert_eq!(
            core.projection().unwrap().visible().panels[&PanelId::new("panel").unwrap()].title,
            "offline edit"
        );
        assert_eq!(
            runtime.document.handle.snapshot().await.unwrap().sequence,
            1
        );
        let connection = core.attach().unwrap();
        let mut peer = runtime.peer(Some(1), false).await;
        drive_core(&mut core, connection, &mut peer, 2).await;
        let confirmed = runtime.document.handle.snapshot().await.unwrap();
        assert_eq!(&confirmed.document, core.projection().unwrap().visible());
        assert_eq!(
            confirmed.client_counters[&ClientId::new("rpc-core").unwrap()],
            2
        );
        runtime.stop().await;
    });
}

#[test]
fn admitted_clients_converge_through_typed_document_rpc_and_durable_feed_events() {
    run(async {
        let runtime = Runtime::new().await;
        let mut left = runtime.peer(Some(1), false).await;
        let mut right = runtime.peer(Some(2), false).await;
        let left_sub: DocumentSubscribed =
            domain(left.call(rpc::SUBSCRIBE, json!({"subscription":1})).await);
        let right_sub: DocumentSubscribed =
            domain(right.call(rpc::SUBSCRIBE, json!({"subscription":1})).await);
        let mut left_projection =
            DocumentProjection::new(ClientId::new("left").unwrap(), left_sub.snapshot).unwrap();
        let mut right_projection =
            DocumentProjection::new(ClientId::new("right").unwrap(), right_sub.snapshot).unwrap();
        left_projection.submit(batch("panel", "text")).unwrap();
        let mutation = left_projection.next_request().unwrap().unwrap();
        let ack: DocumentAck = domain(
            left.call(rpc::APPLY, serde_json::to_value(&mutation).unwrap())
                .await,
        );
        left_projection.acknowledge(&mutation.key, ack).unwrap();
        let replay: DocumentAck = domain(
            left.call(rpc::APPLY, serde_json::to_value(&mutation).unwrap())
                .await,
        );
        assert!(replay.replayed);
        let durable: u64 = domain(left.call(rpc::FLUSH, Value::Null).await);
        assert_eq!(durable, 1);
        for (peer, projection) in [
            (&mut left, &mut left_projection),
            (&mut right, &mut right_projection),
        ] {
            let mut cursor = 0;
            while projection.confirmed().durable_through < 1 {
                let reply: DocumentPollReply = decoded(
                    peer.call(rpc::POLL, json!({"subscription":1,"after":cursor}))
                        .await,
                );
                assert!(reply.cursor > cursor);
                cursor = reply.cursor;
                let DocumentFeedItem::Event(event) = reply.item else {
                    panic!("unexpected feed item")
                };
                projection.apply_event(event).unwrap();
            }
        }
        assert_eq!(left_projection.visible(), right_projection.visible());
        assert_eq!(left_projection.pending().count(), 0);
        assert_eq!(left_projection.confirmed().sequence, 1);
        runtime.stop().await;
    });
}

#[test]
fn document_rejections_keep_typed_details_and_unadmitted_peers_cannot_read_or_write() {
    run(async {
        let runtime = Runtime::new().await;
        for (key, incompatible, code) in [
            (None, false, RpcErrorCode::Unauthorized),
            (Some(3), true, RpcErrorCode::Incompatible),
        ] {
            let mut peer = runtime.peer(key, incompatible).await;
            for method in [rpc::SNAPSHOT, rpc::APPLY, rpc::SUBSCRIBE, rpc::RESUME] {
                assert!(
                    matches!(peer.call(method,Value::Null).await,Reply::Error(error) if error.code == code)
                );
            }
            assert!(matches!(
                peer.call("version", Value::Null).await,
                Reply::Ok(_)
            ));
        }
        let mut peer = runtime.peer(Some(1), false).await;
        let snapshot: DocumentSnapshot = domain(peer.call(rpc::SNAPSHOT, Value::Null).await);
        let mut invalid = mutation(&snapshot, 2, batch("panel", ""));
        let rejected: DocumentRpcResult<DocumentAck> = decoded(
            peer.call(rpc::APPLY, serde_json::to_value(&invalid).unwrap())
                .await,
        );
        assert_eq!(
            rejected,
            DocumentRpcResult::Rejected(cate_protocol::DocumentCommandError::CounterGap {
                expected: 1
            })
        );
        invalid.key.counter = 1;
        let _: DocumentAck = domain(
            peer.call(rpc::APPLY, serde_json::to_value(&invalid).unwrap())
                .await,
        );
        invalid.key.counter = 2;
        let rejected: DocumentRpcResult<DocumentAck> = decoded(
            peer.call(rpc::APPLY, serde_json::to_value(&invalid).unwrap())
                .await,
        );
        assert_eq!(
            rejected,
            DocumentRpcResult::Rejected(cate_protocol::DocumentCommandError::StaleBase {
                current: 1
            })
        );
        assert!(
            matches!(peer.call(rpc::SNAPSHOT,json!({"unexpected":true})).await,Reply::Error(error) if error.code == RpcErrorCode::InvalidRequest)
        );
        runtime.stop().await;
    });
}

#[test]
fn subscription_retries_replay_deliveries_and_unsubscribe_interrupts_a_pending_poll() {
    run(async {
        let runtime = Runtime::new().await;
        let mut peer = runtime.peer(Some(1), false).await;
        let initial = peer.call(rpc::SUBSCRIBE, json!({"subscription":1})).await;
        assert_eq!(
            peer.call(rpc::SUBSCRIBE, json!({"subscription":1})).await,
            initial
        );
        let snapshot: DocumentSnapshot = domain(peer.call(rpc::SNAPSHOT, Value::Null).await);
        runtime
            .document
            .handle
            .apply(mutation(&snapshot, 1, batch("panel", "")))
            .await
            .unwrap();
        runtime.document.handle.flush().await.unwrap();
        let first = peer
            .call(rpc::POLL, json!({"subscription":1,"after":0}))
            .await;
        assert_eq!(
            peer.call(rpc::POLL, json!({"subscription":1,"after":0}))
                .await,
            first
        );
        assert!(
            matches!(peer.call(rpc::POLL,json!({"subscription":1,"after":100})).await,Reply::Error(error) if error.code == RpcErrorCode::Conflict)
        );
        let mut current: DocumentPollReply = decoded(first);
        while !matches!(
            current.item,
            DocumentFeedItem::Event(cate_protocol::DocumentEvent::Durable { .. })
        ) {
            current = decoded(
                peer.call(rpc::POLL, json!({"subscription":1,"after":current.cursor}))
                    .await,
            );
        }
        let poll = peer
            .send(rpc::POLL, json!({"subscription":1,"after":current.cursor}))
            .await;
        let unsubscribe = peer.send(rpc::UNSUBSCRIBE, json!({"subscription":1})).await;
        timeout(Duration::from_secs(1), async {
            for _ in 0..2 {
                let (id, reply) = peer.receive().await;
                if id == poll {
                    assert!(
                        matches!(reply,Reply::Error(error) if error.code == RpcErrorCode::Gone)
                    );
                } else {
                    assert_eq!(id, unsubscribe);
                    assert!(decoded::<bool>(reply));
                }
            }
        })
        .await
        .expect("unsubscribe must interrupt a long poll");
        assert!(
            matches!(peer.call(rpc::SUBSCRIBE,json!({"subscription":1})).await,Reply::Error(error) if error.code == RpcErrorCode::Conflict)
        );
        let _: DocumentSubscribed =
            domain(peer.call(rpc::SUBSCRIBE, json!({"subscription":2})).await);
        runtime.stop().await;
    });
}

#[test]
fn receiver_lag_requires_resync_and_never_continues_past_missing_events() {
    run(async {
        let runtime = Runtime::new().await;
        let mut peer = runtime.peer(Some(1), false).await;
        let mut initial: DocumentSubscribed =
            domain(peer.call(rpc::SUBSCRIBE, json!({"subscription":1})).await);
        for index in 0..70 {
            let mut created = batch(&format!("panel-{index}"), "");
            if index > 0
                && let Operation::CreatePanel { target, .. } = &mut created.operations[0]
            {
                *target = PlacementTarget::Tab {
                    stack: DockId::new("main").unwrap(),
                    index: 0,
                };
            }
            runtime
                .document
                .handle
                .apply(mutation(&initial.snapshot, index + 1, created))
                .await
                .unwrap();
            initial.snapshot.sequence += 1;
        }
        let reply = peer
            .call(rpc::POLL, json!({"subscription":1,"after":0}))
            .await;
        let item: DocumentPollReply = decoded(reply.clone());
        assert!(matches!(
            item.item,
            DocumentFeedItem::ResyncRequired(DocumentFeedFailure::Lagged { .. })
        ));
        assert_eq!(
            peer.call(rpc::POLL, json!({"subscription":1,"after":0}))
                .await,
            reply
        );
        assert!(
            matches!(peer.call(rpc::POLL,json!({"subscription":1,"after":item.cursor})).await,Reply::Error(error) if error.code == RpcErrorCode::Gone)
        );
        let fresh: DocumentSubscribed =
            domain(peer.call(rpc::SUBSCRIBE, json!({"subscription":2})).await);
        assert_eq!(fresh.snapshot.sequence, 70);
        runtime.stop().await;
    });
}

#[test]
fn cancelling_a_poll_before_or_after_a_change_preserves_delivery_for_the_same_cursor() {
    run(async {
        for cancel_first in [true, false] {
            let runtime = Runtime::new().await;
            let mut peer = runtime.peer(Some(1), false).await;
            let initial: DocumentSubscribed =
                domain(peer.call(rpc::SUBSCRIBE, json!({"subscription":1})).await);
            let poll = peer
                .send(rpc::POLL, json!({"subscription":1,"after":0}))
                .await;
            if !cancel_first {
                runtime
                    .document
                    .handle
                    .apply(mutation(&initial.snapshot, 1, batch("panel", "")))
                    .await
                    .unwrap();
            }
            peer.write
                .enqueue(&Frame::Control(Message::Cancel { id: poll }))
                .unwrap();
            peer.write.flush().await.unwrap();
            if cancel_first {
                runtime
                    .document
                    .handle
                    .apply(mutation(&initial.snapshot, 1, batch("panel", "")))
                    .await
                    .unwrap();
            }
            let (id, reply) = peer.receive().await;
            assert_eq!(id, poll);
            assert!(matches!(
                reply,
                Reply::Ok(_)
                    | Reply::Error(cate_protocol::RpcError {
                        code: RpcErrorCode::Cancelled,
                        ..
                    })
            ));
            let retried: DocumentPollReply = decoded(
                peer.call(rpc::POLL, json!({"subscription":1,"after":0}))
                    .await,
            );
            assert_eq!(retried.cursor, 1);
            assert!(matches!(
                retried.item,
                DocumentFeedItem::Event(cate_protocol::DocumentEvent::Applied { sequence: 1, .. })
            ));
            runtime.stop().await;
        }
    });
}

#[test]
fn oversized_events_require_bulk_resync_and_oversized_snapshots_fail_without_replacing_the_feed() {
    run(async {
        let runtime = Runtime::new().await;
        let mut peer = runtime.peer(Some(1), false).await;
        let initial: DocumentSubscribed =
            domain(peer.call(rpc::SUBSCRIBE, json!({"subscription":1})).await);
        let empty = batch("large", "");
        let overhead = serde_json::to_vec(&empty).unwrap().len();
        let large = batch("large", &"x".repeat(1024 * 1024 - overhead - 16));
        runtime
            .document
            .handle
            .apply(mutation(&initial.snapshot, 1, large))
            .await
            .unwrap();
        let item: DocumentPollReply = decoded(
            peer.call(rpc::POLL, json!({"subscription":1,"after":0}))
                .await,
        );
        assert_eq!(
            item.item,
            DocumentFeedItem::ResyncRequired(DocumentFeedFailure::TooLarge)
        );
        for method in [rpc::SNAPSHOT, rpc::SUBSCRIBE] {
            let params = if method == rpc::SNAPSHOT {
                Value::Null
            } else {
                json!({"subscription":2})
            };
            assert!(
                matches!(peer.call(method,params).await,Reply::Error(error) if error.code == RpcErrorCode::ResourceExhausted)
            );
        }
        assert!(decoded::<bool>(
            peer.call(rpc::UNSUBSCRIBE, json!({"subscription":1})).await
        ));
        runtime.stop().await;
    });
}

#[test]
fn bulk_subscription_installs_a_large_atomic_snapshot_then_delivers_following_events() {
    run(async {
        let runtime = Runtime::start(true).await;
        for index in 0..4 {
            let snapshot = runtime.document.handle.snapshot().await.unwrap();
            let mut changes = batch(&format!("large-{index}"), &"x".repeat(350_000));
            if index > 0
                && let Operation::CreatePanel { target, .. } = &mut changes.operations[0]
            {
                *target = PlacementTarget::Tab {
                    stack: DockId::new("main").unwrap(),
                    index,
                };
            }
            runtime
                .document
                .handle
                .apply(mutation(&snapshot, index as u64 + 1, changes))
                .await
                .unwrap();
        }
        let mut peer = runtime.peer(Some(1), false).await;
        let mut core = DocumentConnection::new(ClientId::new("bulk-client").unwrap());
        let connection = core.attach().unwrap();
        send_core(&mut core, connection, &mut peer).await;
        let (id, reply) = peer.receive().await;
        core.receive(connection, Message::Response { id, reply })
            .unwrap();
        assert_eq!(core.state(), DocumentConnectionState::Synchronizing);
        assert!(core.take_requests().unwrap().is_empty());
        let fetch = core.take_bulk_fetch().unwrap();
        assert!(fetch.handle.descriptor.length > cate_protocol::MAX_CONTROL_BYTES as u64);
        // These events must follow the captured snapshot, including while its
        // immutable bytes are still waiting to be fetched on another socket.
        let before = runtime.document.handle.snapshot().await.unwrap();
        runtime
            .document
            .handle
            .apply(mutation(
                &before,
                5,
                Batch {
                    operations: vec![Operation::SetTitle {
                        id: PanelId::new("large-0").unwrap(),
                        title: "after capture".into(),
                    }],
                    discard: Default::default(),
                },
            ))
            .await
            .unwrap();
        runtime.document.handle.flush().await.unwrap();
        let stream = connect_local(&runtime.config.runtime.socket())
            .await
            .unwrap();
        let transfer = NegotiatedConnection::connect_bulk(
            stream,
            VersionInfo::default(),
            ClientDeclaration {
                public_key: vec![1],
                name: "fixture-1".into(),
                features: vec![],
            },
            fetch.handle.clone(),
            Instant::now() + Duration::from_secs(3),
        )
        .await
        .unwrap();
        let (read, write) = transfer.into_parts();
        let bytes = cate_transport::BulkChannel::from_parts(read, write)
            .unwrap()
            .receive(
                Vec::new(),
                fetch.handle.descriptor.clone(),
                cate_transport::BulkTransferLimits {
                    max_bytes: rpc::MAX_DOCUMENT_BULK_BYTES,
                    idle_timeout: Duration::from_secs(3),
                },
                std::future::pending(),
            )
            .await
            .unwrap();
        core.complete_bulk_fetch(&fetch, &bytes).unwrap();
        assert_eq!(core.projection().unwrap().confirmed().sequence, 4);
        assert_eq!(
            core.projection().unwrap().confirmed().document.panels
                [&PanelId::new("large-0").unwrap()]
                .title,
            "fixture"
        );
        // Release is the next effect; no poll or mutation races the release.
        send_core(&mut core, connection, &mut peer).await;
        let (id, reply) = peer.receive().await;
        core.receive(connection, Message::Response { id, reply })
            .unwrap();
        drive_core(&mut core, connection, &mut peer, 5).await;
        assert_eq!(
            core.projection().unwrap().confirmed().document.panels
                [&PanelId::new("large-0").unwrap()]
                .title,
            "after capture"
        );
        let mut retry_peer = runtime.peer(Some(2), false).await;
        let initial = retry_peer
            .call(rpc::SUBSCRIBE, json!({"subscription":1}))
            .await;
        assert_eq!(
            retry_peer
                .call(rpc::SUBSCRIBE, json!({"subscription":1}))
                .await,
            initial
        );
        let DocumentRpcResult::<DocumentSubscribed>::Bulk(handle) = decoded(initial) else {
            panic!("expected bulk snapshot");
        };
        assert!(decoded::<bool>(
            retry_peer
                .call(rpc::RELEASE_BULK, serde_json::to_value(&handle).unwrap())
                .await
        ));
        assert!(!decoded::<bool>(
            retry_peer
                .call(rpc::RELEASE_BULK, serde_json::to_value(&handle).unwrap())
                .await
        ));
        assert!(
            matches!(retry_peer.call(rpc::SUBSCRIBE, json!({"subscription":1})).await,
            Reply::Error(error) if error.code == RpcErrorCode::Conflict)
        );
        assert!(matches!(
            decoded::<DocumentRpcResult<DocumentSubscribed>>(
                retry_peer
                    .call(rpc::SUBSCRIBE, json!({"subscription":2}))
                    .await
            ),
            DocumentRpcResult::Bulk(_)
        ));
        peer.next = 1000;
        assert!(
            matches!(peer.call(rpc::SUBSCRIBE, json!({"subscription":fetch.subscription})).await,
            Reply::Error(error) if error.code == RpcErrorCode::Conflict)
        );
        runtime.stop().await;
    });
}

async fn download(runtime: &Runtime, key: u8, handle: cate_protocol::BulkHandle) -> Vec<u8> {
    let stream = connect_local(&runtime.config.runtime.socket())
        .await
        .unwrap();
    let transfer = NegotiatedConnection::connect_bulk(
        stream,
        VersionInfo::default(),
        ClientDeclaration {
            public_key: vec![key],
            name: format!("fixture-{key}"),
            features: vec![],
        },
        handle.clone(),
        Instant::now() + Duration::from_secs(3),
    )
    .await
    .unwrap();
    let (read, write) = transfer.into_parts();
    cate_transport::BulkChannel::from_parts(read, write)
        .unwrap()
        .receive(
            Vec::new(),
            handle.descriptor,
            cate_transport::BulkTransferLimits {
                max_bytes: rpc::MAX_DOCUMENT_BULK_BYTES,
                idle_timeout: Duration::from_secs(3),
            },
            std::future::pending(),
        )
        .await
        .unwrap()
}

struct EventTickets {
    calls: std::sync::atomic::AtomicU8,
    entered: tokio::sync::mpsc::UnboundedSender<()>,
    gate: std::sync::Mutex<bool>,
    wake: std::sync::Condvar,
}
impl cate_engine::BulkTicketSource for EventTickets {
    fn fresh(&self) -> std::io::Result<[u8; 16]> {
        let call = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        if call == 2 {
            self.entered.send(()).unwrap();
            let mut open = self.gate.lock().unwrap();
            while !*open {
                open = self.wake.wait(open).unwrap();
            }
        }
        Ok([call; 16])
    }
}

struct OpenEventGate(Arc<EventTickets>);
impl Drop for OpenEventGate {
    fn drop(&mut self) {
        *self.0.gate.lock().unwrap() = true;
        self.0.wake.notify_all();
    }
}

#[test]
fn cancelled_bulk_event_capture_retries_the_same_event_and_cursor_over_native_sockets() {
    run(async {
        let (entered, mut observed) = tokio::sync::mpsc::unbounded_channel();
        let tickets = Arc::new(EventTickets {
            calls: std::sync::atomic::AtomicU8::new(0),
            entered,
            gate: std::sync::Mutex::new(false),
            wake: std::sync::Condvar::new(),
        });
        let runtime = Runtime::start_with_tickets(true, Some(tickets.clone())).await;
        let _open_on_failure = OpenEventGate(tickets.clone());
        let mut peer = runtime.peer(Some(1), false).await;
        let mut core = DocumentConnection::new(ClientId::new("event-client").unwrap());
        let connection = core.attach().unwrap();
        send_core(&mut core, connection, &mut peer).await;
        let (id, reply) = peer.receive().await;
        core.receive(connection, Message::Response { id, reply })
            .unwrap();
        let initial = core.take_bulk_fetch().unwrap();
        let bytes = download(&runtime, 1, initial.handle.clone()).await;
        core.complete_bulk_fetch(&initial, &bytes).unwrap();
        send_core(&mut core, connection, &mut peer).await;
        let (id, reply) = peer.receive().await;
        core.receive(connection, Message::Response { id, reply })
            .unwrap();
        let before = runtime.document.handle.snapshot().await.unwrap();
        let overhead = serde_json::to_vec(&batch("large", "")).unwrap().len();
        runtime
            .document
            .handle
            .apply(mutation(
                &before,
                1,
                batch("large", &"x".repeat(1024 * 1024 - overhead - 16)),
            ))
            .await
            .unwrap();
        send_core(&mut core, connection, &mut peer).await;
        // Native entropy proves the handler has consumed its event and is
        // awaiting the actual worker, rather than still waiting for a change.
        observed.recv().await.unwrap();
        let poll = 3;
        core.request_expired(connection, poll);
        let mut retry = None;
        for effect in core.take_requests().unwrap() {
            if matches!(effect.message, Message::Cancel { .. }) {
                peer.write.enqueue(&Frame::Control(effect.message)).unwrap();
                peer.write.flush().await.unwrap();
            } else {
                retry = Some(effect.message);
            }
        }
        let (id, reply) = peer.receive().await;
        assert_eq!(id, poll);
        core.receive(connection, Message::Response { id, reply })
            .unwrap();
        peer.write.enqueue(&Frame::Control(retry.unwrap())).unwrap();
        peer.write.flush().await.unwrap();
        let fetch = loop {
            let (id, reply) = peer.receive().await;
            core.receive(connection, Message::Response { id, reply })
                .unwrap();
            if let Some(fetch) = core.take_bulk_fetch() {
                break fetch;
            }
        };
        assert_eq!(
            fetch.kind,
            cate_client::DocumentBulkKind::Poll {
                after: 0,
                cursor: 1
            }
        );
        assert_eq!(core.projection().unwrap().confirmed().sequence, 0);
        assert!(core.take_requests().unwrap().is_empty());
        *tickets.gate.lock().unwrap() = true;
        tickets.wake.notify_all();
        let bytes = download(&runtime, 1, fetch.handle.clone()).await;
        assert!(bytes.len() > cate_protocol::MAX_CONTROL_BYTES);
        core.complete_bulk_fetch(&fetch, &bytes).unwrap();
        assert_eq!(core.projection().unwrap().confirmed().sequence, 1);
        send_core(&mut core, connection, &mut peer).await;
        let (id, reply) = peer.receive().await;
        core.receive(connection, Message::Response { id, reply })
            .unwrap();
        runtime.document.handle.flush().await.unwrap();
        send_core(&mut core, connection, &mut peer).await;
        let (id, reply) = peer.receive().await;
        core.receive(connection, Message::Response { id, reply })
            .unwrap();
        assert_eq!(core.projection().unwrap().confirmed().durable_through, 1);
        // A live cached event handle is stable across lost-response retries;
        // after explicit release, the old cursor requires resubscription.
        let mut replay = runtime.peer(Some(2), false).await;
        let DocumentRpcResult::<DocumentSubscribed>::Bulk(initial) =
            decoded(replay.call(rpc::SUBSCRIBE, json!({"subscription":1})).await)
        else {
            panic!("expected snapshot handle");
        };
        assert!(decoded::<bool>(
            replay
                .call(rpc::RELEASE_BULK, serde_json::to_value(initial).unwrap())
                .await
        ));
        let before = runtime.document.handle.snapshot().await.unwrap();
        let overhead = serde_json::to_vec(&batch("second", "")).unwrap().len();
        let mut changes = batch("second", &"y".repeat(1024 * 1024 - overhead - 16));
        if let Operation::CreatePanel { target, .. } = &mut changes.operations[0] {
            *target = PlacementTarget::Tab {
                stack: DockId::new("main").unwrap(),
                index: 1,
            };
        }
        runtime
            .document
            .handle
            .apply(mutation(&before, 2, changes))
            .await
            .unwrap();
        let reply = replay
            .call(rpc::POLL, json!({"subscription":1,"after":0}))
            .await;
        assert_eq!(
            replay
                .call(rpc::POLL, json!({"subscription":1,"after":0}))
                .await,
            reply
        );
        let payload: DocumentPollReply = decoded(reply);
        let DocumentFeedItem::Bulk(handle) = payload.item else {
            panic!("expected event handle");
        };
        let bytes = download(&runtime, 2, handle.clone()).await;
        let actual: DocumentPollReply = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(actual.cursor, 1);
        assert!(matches!(
            actual.item,
            DocumentFeedItem::Event(cate_protocol::DocumentEvent::Applied { sequence: 2, .. })
        ));
        assert!(decoded::<bool>(
            replay
                .call(rpc::RELEASE_BULK, serde_json::to_value(handle).unwrap())
                .await
        ));
        assert!(
            matches!(replay.call(rpc::POLL, json!({"subscription":1,"after":0})).await, Reply::Error(error) if error.code == RpcErrorCode::Gone)
        );
        runtime.stop().await;
    });
}

async fn prepare_document_upload(
    peer: &mut Peer,
    id: u64,
    bytes: &[u8],
) -> cate_protocol::BulkHandle {
    use sha2::Digest;
    domain(
        peer.call(
            rpc::PREPARE_UPLOAD,
            serde_json::to_value(cate_protocol::DocumentUploadRequest {
                upload: id,
                length: bytes.len() as u64,
                sha256: sha2::Sha256::digest(bytes).into(),
            })
            .unwrap(),
        )
        .await,
    )
}
async fn upload_document_bytes(
    runtime: &Runtime,
    key: u8,
    handle: &cate_protocol::BulkHandle,
    bytes: &[u8],
) {
    let stream = connect_local(&runtime.config.runtime.socket())
        .await
        .unwrap();
    let transfer = NegotiatedConnection::connect_bulk(
        stream,
        VersionInfo::default(),
        ClientDeclaration {
            public_key: vec![key],
            name: format!("fixture-{key}"),
            features: vec![],
        },
        handle.clone(),
        Instant::now() + Duration::from_secs(3),
    )
    .await
    .unwrap();
    let (read, write) = transfer.into_parts();
    cate_transport::BulkChannel::from_parts(read, write)
        .unwrap()
        .send(
            bytes,
            handle.descriptor.clone(),
            cate_transport::BulkTransferLimits {
                max_bytes: rpc::MAX_DOCUMENT_UPLOAD_BYTES,
                idle_timeout: Duration::from_secs(3),
            },
            std::future::pending(),
        )
        .await
        .unwrap();
}
#[test]
fn document_upload_applies_beyond_control_limit_and_replays_after_losing_the_reply() {
    run(async {
        let runtime = Runtime::start(true).await;
        let mut peer = runtime.peer(Some(1), false).await;
        let initial: DocumentSnapshot = domain(peer.call(rpc::SNAPSHOT, Value::Null).await);
        let overhead = serde_json::to_vec(&batch("uploaded", "")).unwrap().len();
        let changes = batch("uploaded", &"x".repeat(1024 * 1024 - overhead - 1));
        let input = mutation(&initial, 1, changes);
        let bytes = serde_json::to_vec(&input).unwrap();
        assert!(bytes.len() > cate_protocol::MAX_CONTROL_BYTES);
        let handle = prepare_document_upload(&mut peer, 1, &bytes).await;
        assert_eq!(prepare_document_upload(&mut peer, 1, &bytes).await, handle);
        let mut foreign = runtime.peer(Some(1), false).await;
        assert!(
            matches!(foreign.call(rpc::APPLY_UPLOAD,serde_json::to_value(&handle).unwrap()).await,Reply::Error(error) if error.code==RpcErrorCode::Gone)
        );
        assert!(
            matches!(peer.call(rpc::APPLY_UPLOAD,serde_json::to_value(&handle).unwrap()).await,Reply::Error(error) if error.code==RpcErrorCode::Conflict)
        );
        upload_document_bytes(&runtime, 1, &handle, &bytes).await;
        peer.send(rpc::APPLY_UPLOAD, serde_json::to_value(&handle).unwrap())
            .await;
        loop {
            if runtime.document.handle.snapshot().await.unwrap().sequence == 1 {
                break;
            }
            tokio::task::yield_now().await;
        }
        // Discard the response without observing it. Reattach and resend the
        // identical mutation key and payload under a new control-owned grant.
        drop(peer);
        let mut peer = runtime.peer(Some(1), false).await;
        let retry = prepare_document_upload(&mut peer, 1, &bytes).await;
        upload_document_bytes(&runtime, 1, &retry, &bytes).await;
        let ack: DocumentAck = domain(
            peer.call(rpc::APPLY_UPLOAD, serde_json::to_value(&retry).unwrap())
                .await,
        );
        assert_eq!(ack.sequence, 1);
        assert!(ack.replayed);
        let snapshot = runtime.document.handle.snapshot().await.unwrap();
        assert_eq!(snapshot.sequence, 1);
        assert_eq!(
            snapshot.document.panels[&PanelId::new("uploaded").unwrap()].fields["data"],
            json!("x".repeat(1024 * 1024 - overhead - 1))
        );
        let flushed: u64 = domain(peer.call(rpc::FLUSH, Value::Null).await);
        assert_eq!(flushed, 1);
        assert!(decoded::<bool>(
            peer.call(rpc::RELEASE_BULK, serde_json::to_value(&retry).unwrap())
                .await
        ));
        assert!(
            matches!(peer.call(rpc::APPLY_UPLOAD,serde_json::to_value(&retry).unwrap()).await,Reply::Error(error) if error.code==RpcErrorCode::Gone)
        );
        drop(foreign);
        drop(peer);
        runtime.stop().await;
    });
}
struct UploadTickets;
impl cate_engine::BulkTicketSource for UploadTickets {
    fn fresh(&self) -> std::io::Result<[u8; 16]> {
        Ok([23; 16])
    }
}
#[test]
fn upload_preparation_retries_preserve_metadata_high_water_and_previous_grant_on_failure() {
    run(async {
        let runtime = Runtime::start_with_tickets(true, Some(Arc::new(UploadTickets))).await;
        let mut peer = runtime.peer(Some(1), false).await;
        let bytes = b"not valid document JSON";
        let first = prepare_document_upload(&mut peer, 1, bytes).await;
        assert!(
            matches!(peer.call(rpc::PREPARE_UPLOAD,json!({"upload":1,"length":5,"sha256":vec![0u8;32]})).await,Reply::Error(error) if error.code==RpcErrorCode::Conflict)
        );
        assert!(
            matches!(peer.call(rpc::PREPARE_UPLOAD,json!({"upload":2,"length":bytes.len(),"sha256":first.descriptor.sha256})).await,Reply::Error(error) if error.code==RpcErrorCode::ResourceExhausted)
        );
        assert_eq!(prepare_document_upload(&mut peer, 1, bytes).await, first);
        assert!(decoded::<bool>(
            peer.call(rpc::RELEASE_BULK, serde_json::to_value(&first).unwrap())
                .await
        ));
        assert!(
            matches!(peer.call(rpc::PREPARE_UPLOAD,json!({"upload":1,"length":bytes.len(),"sha256":first.descriptor.sha256})).await,Reply::Error(error) if error.code==RpcErrorCode::Conflict)
        );
        let second = prepare_document_upload(&mut peer, 2, bytes).await;
        assert_eq!(first.ticket, second.ticket);
        assert_ne!(first.descriptor.id, second.descriptor.id);
        upload_document_bytes(&runtime, 1, &second, bytes).await;
        assert!(
            matches!(peer.call(rpc::APPLY_UPLOAD,serde_json::to_value(&second).unwrap()).await,Reply::Error(error) if error.code==RpcErrorCode::InvalidRequest)
        );
        assert_eq!(
            runtime.document.handle.snapshot().await.unwrap().sequence,
            0
        );
        assert!(decoded::<bool>(
            peer.call(rpc::RELEASE_BULK, serde_json::to_value(&second).unwrap())
                .await
        ));
        let before = runtime.document.handle.snapshot().await.unwrap();
        let valid = serde_json::to_vec(&mutation(&before, 1, batch("strict", "payload"))).unwrap();
        let mut unknown: Value = serde_json::from_slice(&valid).unwrap();
        unknown["extra"] = json!(true);
        for (id, bytes) in [
            (3, serde_json::to_vec(&unknown).unwrap()),
            (4, [valid.clone(), b" null".to_vec()].concat()),
            (
                5,
                String::from_utf8(valid.clone())
                    .unwrap()
                    .replace(
                        "\"data\":\"payload\"",
                        "\"data\":\"other\",\"data\":\"payload\"",
                    )
                    .into_bytes(),
            ),
        ] {
            let handle = prepare_document_upload(&mut peer, id, &bytes).await;
            upload_document_bytes(&runtime, 1, &handle, &bytes).await;
            assert!(
                matches!(peer.call(rpc::APPLY_UPLOAD,serde_json::to_value(&handle).unwrap()).await,Reply::Error(error) if error.code==RpcErrorCode::InvalidRequest)
            );
            assert!(decoded::<bool>(
                peer.call(rpc::RELEASE_BULK, serde_json::to_value(&handle).unwrap())
                    .await
            ));
        }
        assert_eq!(
            runtime.document.handle.snapshot().await.unwrap().sequence,
            0
        );
        let handle = prepare_document_upload(&mut peer, 6, &valid).await;
        upload_document_bytes(&runtime, 1, &handle, &valid).await;
        let _: DocumentAck = domain(
            peer.call(rpc::APPLY_UPLOAD, serde_json::to_value(&handle).unwrap())
                .await,
        );
        assert!(decoded::<bool>(
            peer.call(rpc::RELEASE_BULK, serde_json::to_value(&handle).unwrap())
                .await
        ));
        let changed =
            serde_json::to_vec(&mutation(&before, 1, batch("strict", "different bytes"))).unwrap();
        let handle = prepare_document_upload(&mut peer, 7, &changed).await;
        upload_document_bytes(&runtime, 1, &handle, &changed).await;
        assert!(matches!(
            decoded::<DocumentRpcResult<DocumentAck>>(
                peer.call(rpc::APPLY_UPLOAD, serde_json::to_value(&handle).unwrap())
                    .await
            ),
            DocumentRpcResult::Rejected(cate_protocol::DocumentCommandError::DuplicateConflict)
        ));
        assert_eq!(
            runtime.document.handle.snapshot().await.unwrap().sequence,
            1
        );
        drop(peer);
        runtime.stop().await;
    });
}
#[test]
fn upload_methods_reject_recovery_scope_unavailable_resources_and_invalid_sizes() {
    run(async {
        let runtime = Runtime::new().await;
        let mut recovery = runtime.peer(None, false).await;
        for method in [rpc::PREPARE_UPLOAD, rpc::APPLY_UPLOAD] {
            assert!(
                matches!(recovery.call(method,Value::Null).await,Reply::Error(error) if error.code==RpcErrorCode::Unauthorized)
            );
        }
        let mut peer = runtime.peer(Some(1), false).await;
        let hash = [0u8; 32];
        for (id, length, code) in [
            (0, 1, RpcErrorCode::InvalidRequest),
            (1, 0, RpcErrorCode::InvalidRequest),
            (
                1,
                rpc::MAX_DOCUMENT_UPLOAD_BYTES + 1,
                RpcErrorCode::ResourceExhausted,
            ),
            (1, 1, RpcErrorCode::ResourceExhausted),
        ] {
            assert!(
                matches!(peer.call(rpc::PREPARE_UPLOAD,json!({"upload":id,"length":length,"sha256":hash})).await,Reply::Error(error) if error.code==code)
            );
        }
        drop(peer);
        drop(recovery);
        runtime.stop().await;
    });
}

#[test]
fn resume_rpc_retries_exact_metadata_then_follows_the_live_tail_and_falls_back() {
    run(async {
        use cate_protocol::{DocumentResumeState, DocumentResumed};
        let runtime = Runtime::new().await;
        let base = runtime.document.handle.snapshot().await.unwrap();
        runtime
            .document
            .handle
            .apply(mutation(&base, 1, batch("retained", "first")))
            .await
            .unwrap();
        runtime.document.handle.flush().await.unwrap();
        let mut peer = runtime.peer(Some(1), false).await;
        let params = json!({"subscription":1,"epoch":base.epoch,"after":0});
        let reply = peer.call(rpc::RESUME, params.clone()).await;
        let resumed: DocumentResumed = domain(reply.clone());
        let DocumentResumeState::Changes(changes) = resumed.state else {
            panic!("retained changes expected");
        };
        assert_eq!(
            (changes.after, changes.sequence, changes.durable_through),
            (0, 1, 1)
        );
        assert_eq!(changes.changes.len(), 1);
        assert_eq!(peer.call(rpc::RESUME, params.clone()).await, reply);
        for changed in [
            json!({"subscription":1,"epoch":base.epoch,"after":1}),
            json!({"subscription":1,"epoch":"other","after":0}),
        ] {
            assert!(
                matches!(peer.call(rpc::RESUME, changed).await, Reply::Error(error) if error.code == RpcErrorCode::Conflict)
            );
        }
        assert!(
            matches!(peer.call(rpc::SUBSCRIBE, json!({"subscription":1})).await, Reply::Error(error) if error.code == RpcErrorCode::Conflict)
        );
        let current = runtime.document.handle.snapshot().await.unwrap();
        runtime
            .document
            .handle
            .apply(mutation(&current, 2, resume_tab("live", "tail", 1)))
            .await
            .unwrap();
        let poll: DocumentPollReply = decoded(
            peer.call(rpc::POLL, json!({"subscription":1,"after":0}))
                .await,
        );
        assert!(matches!(
            poll.item,
            DocumentFeedItem::Event(cate_protocol::DocumentEvent::Applied { sequence: 2, .. })
        ));
        assert!(
            matches!(peer.call(rpc::RESUME, params).await, Reply::Error(error) if error.code == RpcErrorCode::Conflict)
        );
        let fallback: DocumentResumed = domain(
            peer.call(
                rpc::RESUME,
                json!({"subscription":2,"epoch":"other","after":0}),
            )
            .await,
        );
        assert!(
            matches!(fallback.state, DocumentResumeState::Snapshot(snapshot) if snapshot.sequence == 2)
        );
        for params in [
            json!({"subscription":0,"epoch":base.epoch,"after":0}),
            json!({"subscription":3,"epoch":base.epoch,"after":0,"unknown":true}),
        ] {
            assert!(
                matches!(peer.call(rpc::RESUME, params).await, Reply::Error(error) if error.code == RpcErrorCode::InvalidRequest)
            );
        }
        let mut recovery = runtime.peer(Some(2), true).await;
        assert!(
            matches!(recovery.call(rpc::RESUME,json!({"subscription":1,"epoch":base.epoch,"after":0})).await, Reply::Error(error) if error.code == RpcErrorCode::Incompatible)
        );
        drop((peer, recovery));
        runtime.stop().await;
    });
}

#[test]
fn native_controller_resumes_large_retained_changes_and_observes_writes_during_download() {
    run(async {
        let runtime = Runtime::start(true).await;
        let mut core = DocumentConnection::new(ClientId::new("resume-core").unwrap());
        let first = core.attach().unwrap();
        let mut peer = runtime.peer(Some(1), false).await;
        send_core(&mut core, first, &mut peer).await;
        let (id, reply) = peer.receive().await;
        core.receive(first, Message::Response { id, reply })
            .unwrap();
        let initial = core.take_bulk_fetch().unwrap();
        let bytes = download(&runtime, 1, initial.handle.clone()).await;
        core.complete_bulk_fetch(&initial, &bytes).unwrap();
        core.connection_lost(first);
        drop(peer);
        for counter in 1..=2 {
            let before = runtime.document.handle.snapshot().await.unwrap();
            runtime
                .document
                .handle
                .apply(mutation(
                    &before,
                    counter,
                    if counter == 1 {
                        batch("large-1", &"x".repeat(600 * 1024))
                    } else {
                        resume_tab("large-2", &"x".repeat(600 * 1024), 1)
                    },
                ))
                .await
                .unwrap();
        }
        runtime.document.handle.flush().await.unwrap();
        let connection = core.attach().unwrap();
        let mut peer = runtime.peer(Some(1), false).await;
        let effects = core.take_requests().unwrap();
        assert!(
            matches!(&effects[0].message, Message::Request {method,params,..} if method == rpc::RESUME && params["after"] == 0)
        );
        for effect in effects {
            peer.write.enqueue(&Frame::Control(effect.message)).unwrap();
        }
        peer.write.flush().await.unwrap();
        let (id, reply) = peer.receive().await;
        core.receive(connection, Message::Response { id, reply })
            .unwrap();
        let fetch = core.take_bulk_fetch().unwrap();
        assert_eq!(fetch.kind, cate_client::DocumentBulkKind::Resume);
        assert!(fetch.handle.descriptor.length > cate_protocol::MAX_CONTROL_BYTES as u64);
        let before = runtime.document.handle.snapshot().await.unwrap();
        runtime
            .document
            .handle
            .apply(mutation(
                &before,
                3,
                resume_tab("during-download", "live", 2),
            ))
            .await
            .unwrap();
        runtime.document.handle.flush().await.unwrap();
        let bytes = download(&runtime, 1, fetch.handle.clone()).await;
        let resumed: cate_protocol::DocumentResumed = serde_json::from_slice(&bytes).unwrap();
        assert!(
            matches!(resumed.state, cate_protocol::DocumentResumeState::Changes(ref changes) if changes.sequence == 2 && changes.changes.len() == 2)
        );
        core.complete_bulk_fetch(&fetch, &bytes).unwrap();
        assert_eq!(core.projection().unwrap().confirmed().sequence, 2);
        drive_core(&mut core, connection, &mut peer, 3).await;
        assert_eq!(
            core.projection().unwrap().confirmed().document,
            runtime.document.handle.snapshot().await.unwrap().document
        );
        drop(peer);
        runtime.stop().await;
    });
}

fn resume_tab(id: &str, data: &str, index: usize) -> Batch {
    let mut batch = batch(id, data);
    let Operation::CreatePanel { target, .. } = &mut batch.operations[0] else {
        unreachable!()
    };
    *target = PlacementTarget::Tab {
        stack: DockId::new("main").unwrap(),
        index,
    };
    batch
}

#[test]
fn ambiguous_native_control_closes_before_dispatch_and_never_processes_the_next_frame() {
    run(async {
        use tokio::io::AsyncWriteExt;
        let runtime = Runtime::new().await;
        let stream = connect_local(&runtime.config.runtime.socket())
            .await
            .unwrap();
        let (read, mut write) = tokio::io::split(stream);
        let mut read = FrameReader::new(read);
        let mut hello = cate_protocol::HelloInfo::from(VersionInfo::default());
        hello.client = Some(ClientDeclaration {
            public_key: vec![71],
            name: "ambiguous input fixture".into(),
            features: vec![],
        });
        write
            .write_all(
                &cate_transport::encode(&Frame::Control(Message::Hello { version: hello }))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert!(matches!(
            read.next_frame().await.unwrap(),
            Some(Frame::Control(Message::Hello { .. }))
        ));
        // Prove this exact control connection has workspace admission before
        // sending malformed input, so admission refusal cannot satisfy the test.
        write
            .write_all(
                &cate_transport::encode(&Frame::Control(Message::Request {
                    id: 1,
                    method: rpc::SNAPSHOT.into(),
                    params: Value::Null,
                }))
                .unwrap(),
            )
            .await
            .unwrap();
        let Some(Frame::Control(Message::Response {
            id: 1,
            reply: Reply::Ok(value),
        })) = read.next_frame().await.unwrap()
        else {
            panic!("workspace snapshot must succeed before ambiguous input");
        };
        let proof: DocumentRpcResult<DocumentSnapshot> = serde_json::from_value(value).unwrap();
        assert!(matches!(proof, DocumentRpcResult::Value(snapshot) if snapshot.sequence == 0));
        let base = runtime.document.handle.snapshot().await.unwrap();
        let mutation = mutation(&base, 1, batch("must-not-exist", "payload"));
        let valid = serde_json::to_string(&Message::Request {
            id: 2,
            method: rpc::APPLY.into(),
            params: serde_json::to_value(&mutation).unwrap(),
        })
        .unwrap();
        let ambiguous = valid.replace(
            "\"data\":\"payload\"",
            "\"data\":\"other\",\"data\":\"payload\"",
        );
        assert_ne!(ambiguous, valid);
        let mut wire = vec![1];
        wire.extend_from_slice(&(ambiguous.len() as u32).to_be_bytes());
        wire.extend_from_slice(ambiguous.as_bytes());
        wire.extend_from_slice(
            &cate_transport::encode(&Frame::Control(Message::Request {
                id: 3,
                method: rpc::APPLY.into(),
                params: serde_json::to_value(&mutation).unwrap(),
            }))
            .unwrap(),
        );
        write.write_all(&wire).await.unwrap();
        let closed = timeout(Duration::from_secs(5), read.next_frame())
            .await
            .unwrap();
        assert!(
            matches!(closed, Ok(None) | Err(_)),
            "ambiguous input must receive no RPC response"
        );
        let mut healthy = runtime.peer(Some(72), false).await;
        let snapshot: DocumentSnapshot = domain(healthy.call(rpc::SNAPSHOT, Value::Null).await);
        assert_eq!(snapshot.sequence, 0);
        assert!(snapshot.document.panels.is_empty());
        drop((healthy, read, write));
        runtime.stop().await;
    });
}
