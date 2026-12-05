#![cfg(unix)]
use cate_client::PresenceProjection;
use cate_engine::{EngineConfig, PanelDocumentGuard, PresenceError};
use cate_model::PanelId;
use cate_protocol::{
    ClientDeclaration, Message, Reply, RpcErrorCode, RpcMethod, VersionInfo, document_rpc,
    presence_rpc::{
        self as rpc, Attention, PresenceCursor, PresencePollRequest, PresenceReport,
        PresenceSnapshot,
    },
};
use cate_test_support::TestRun;
use cate_transport::{Frame, FrameReader, FrameWriter, NegotiatedConnection, connect_local};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet, fs, future::Future, path::Path, pin::Pin, sync::Arc, task::Poll,
    time::Duration,
};
use tokio::{
    io::{ReadHalf, WriteHalf},
    net::UnixStream,
    sync::oneshot,
    time::{Instant, timeout},
};

fn run(test: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            timeout(Duration::from_secs(60), test)
                .await
                .expect("presence fixture deadline");
        });
}
fn fixture_config() -> (TestRun, EngineConfig) {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let project = fixture.root().join("project");
    fs::create_dir(&project).unwrap();
    let config = EngineConfig::new(&project, &fixture.root().join("d")).unwrap();
    (fixture, config)
}
fn declaration(key: u8, name: &str, features: &[&str]) -> ClientDeclaration {
    ClientDeclaration {
        public_key: vec![key],
        name: name.into(),
        features: features.iter().map(|value| (*value).into()).collect(),
    }
}
fn report(id: u64) -> PresenceReport {
    PresenceReport {
        report: id,
        viewed: BTreeSet::from([PanelId::new("panel").unwrap()]),
        focused: Some(PanelId::new("panel").unwrap()),
        attention: Attention::Active,
        active: false,
    }
}
async fn pending<F: Future>(mut future: Pin<&mut F>) {
    std::future::poll_fn(|cx| match future.as_mut().poll(cx) {
        Poll::Pending => Poll::Ready(()),
        Poll::Ready(_) => panic!("expected a pending presence poll"),
    })
    .await;
}
struct Peer {
    read: FrameReader<ReadHalf<UnixStream>>,
    write: FrameWriter<WriteHalf<UnixStream>>,
    next: u64,
}
impl Peer {
    async fn open(
        config: &EngineConfig,
        client: Option<ClientDeclaration>,
        incompatible: bool,
    ) -> Self {
        let stream = connect_local(&config.runtime.socket()).await.unwrap();
        let mut version = VersionInfo::default();
        if incompatible {
            version.compatibility -= 1;
        }
        let connection = if let Some(client) = client {
            NegotiatedConnection::connect_client(
                stream,
                version,
                client,
                Instant::now() + Duration::from_secs(5),
            )
            .await
        } else {
            NegotiatedConnection::connect(stream, version, Instant::now() + Duration::from_secs(5))
                .await
        }
        .unwrap();
        let (read, write) = connection.into_parts();
        Self {
            read,
            write,
            next: 0,
        }
    }
    fn enqueue(&mut self, method: &str, params: Value) -> u64 {
        self.next += 1;
        self.write
            .enqueue(&Frame::Control(Message::Request {
                id: self.next,
                method: method.into(),
                params,
            }))
            .unwrap();
        self.next
    }
    async fn response(&mut self) -> (u64, Reply) {
        let Some(Frame::Control(Message::Response { id, reply })) =
            self.read.next_frame().await.unwrap()
        else {
            panic!("missing presence response")
        };
        (id, reply)
    }
    async fn call(&mut self, method: &str, params: Value) -> Reply {
        let expected = self.enqueue(method, params);
        self.write.flush().await.unwrap();
        let (id, reply) = self.response().await;
        assert_eq!(id, expected);
        reply
    }
    async fn typed<M: RpcMethod>(&mut self, params: &M::Params) -> M::Output {
        let Reply::Ok(value) = self
            .call(M::SPEC.name, serde_json::to_value(params).unwrap())
            .await
        else {
            panic!("presence operation rejected")
        };
        M::decode_output(value).unwrap()
    }
    async fn snapshot(&mut self, after: Option<PresenceCursor>) -> PresenceSnapshot {
        self.typed::<rpc::Poll>(&PresencePollRequest { after })
            .await
    }
}
async fn admitted(
    config: &EngineConfig,
    endpoint: Arc<cate_engine::RuntimeEndpoint>,
    declaration: ClientDeclaration,
) -> (
    cate_engine::LocalClient,
    Peer,
    oneshot::Sender<()>,
    tokio::task::JoinHandle<()>,
) {
    let registry = endpoint.clone().open_local_devices().await.unwrap();
    let (clients, mut observed) = tokio::sync::mpsc::channel(1);
    let (stop, stopped) = oneshot::channel();
    let task = tokio::spawn(async move {
        endpoint
            .serve_local_devices(
                registry,
                move |client| {
                    if let Some(client) = client {
                        clients.try_send(client).unwrap();
                    }
                    Arc::new(cate_engine::VersionService)
                },
                async {
                    let _ = stopped.await;
                },
            )
            .await
            .unwrap();
    });
    let peer = Peer::open(config, Some(declaration), false).await;
    let client = observed.recv().await.unwrap();
    (client, peer, stop, task)
}

fn decode<T: DeserializeOwned>(reply: Reply) -> T {
    let Reply::Ok(value) = reply else {
        panic!("RPC rejected")
    };
    serde_json::from_value(value).unwrap()
}
async fn start(config: &EngineConfig) -> (oneshot::Sender<()>, tokio::task::JoinHandle<()>) {
    let runtime = config
        .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
        .await
        .unwrap();
    let (stop, stopped) = oneshot::channel();
    let task = tokio::spawn(async move {
        runtime
            .serve(async {
                let _ = stopped.await;
            })
            .await
            .unwrap();
    });
    (stop, task)
}

#[cfg(target_os = "macos")]
async fn idle_runtime_with_an_admitted_client(clients: bool, attention: Attention) -> bool {
    use cate_protocol::runtime_rpc::{
        LifetimeActivity, LifetimeActivityChange, LifetimePolicy, SetLifetimeActivity,
    };

    let (_fixture, config) = fixture_config();
    let runtime = config.start_local_terminals().await.unwrap();
    let grace = Duration::from_secs(1);
    let (stop, stopped) = oneshot::channel();
    let mut serving = tokio::spawn(runtime.serve_with_idle(
        async {
            let _ = stopped.await;
        },
        Some(grace),
    ));
    let mut first = Peer::open(&config, Some(declaration(1, "idle-first", &[])), false).await;
    let mut second = Peer::open(&config, Some(declaration(2, "idle-second", &[])), false).await;
    let policy = first.typed::<LifetimePolicy>(&()).await;
    assert!(!policy.always_available);
    let change = LifetimeActivityChange {
        epoch: policy.epoch,
        expected_revision: policy.revision,
        activity: LifetimeActivity {
            agents: false,
            clients,
            commands: false,
        },
    };
    assert_eq!(
        first.typed::<SetLifetimeActivity>(&change).await.activity,
        change.activity
    );
    let mut presence = report(1);
    presence.attention = attention;
    presence.active = attention == Attention::Active;
    second.typed::<rpc::Update>(&presence).await;
    drop(first);

    let held = match timeout(grace + grace / 2, &mut serving).await {
        Ok(result) => {
            result.unwrap().unwrap();
            false
        }
        Err(_) => {
            assert!(config.runtime.socket().exists());
            drop(second);
            stop.send(()).unwrap();
            timeout(Duration::from_secs(3), serving)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            true
        }
    };
    assert!(!config.runtime.socket().exists());
    held
}

#[test]
#[ignore = "gap: idle-lifetime-away-admitted-client"]
fn legacy_idle_runtime_exits_with_an_away_client_when_only_clients_can_hold_it() {
    run(async {
        assert!(
            !idle_runtime_with_an_admitted_client(true, Attention::Away).await,
            "an away client kept the admitted runtime alive past the idle grace"
        );
    });
}

#[test]
#[ignore = "gap: idle-lifetime-empty-triggers-admitted-client"]
fn legacy_idle_runtime_exits_with_an_attentive_client_and_no_triggers() {
    run(async {
        assert!(
            !idle_runtime_with_an_admitted_client(false, Attention::Active).await,
            "an attentive client kept the admitted runtime alive with all triggers disabled"
        );
    });
}

#[test]
fn attentive_clients_hold_automatic_power_until_away_or_disconnected() {
    use cate_protocol::runtime_rpc::{
        LifetimeActivityChange, LifetimePolicy, PowerStatus, SetLifetimeActivity,
    };

    async fn wait_for_power(observer: &mut Peer, automatic: bool) {
        timeout(Duration::from_secs(3), async {
            while observer.typed::<PowerStatus>(&()).await.automatic != automatic {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }

    run(async {
        let (_fixture, config) = fixture_config();
        let (stop, task) = start(&config).await;
        let mut observer = Peer::open(&config, Some(declaration(1, "observer", &[])), false).await;
        let mut first = Peer::open(&config, Some(declaration(2, "first", &[])), false).await;
        let mut second = Peer::open(&config, Some(declaration(3, "second", &[])), false).await;

        first.typed::<rpc::Update>(&report(1)).await;
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(
            !observer.typed::<PowerStatus>(&()).await.automatic,
            "attention without an interaction activated automatic power"
        );

        let mut update = report(2);
        update.active = true;
        first.typed::<rpc::Update>(&update).await;
        wait_for_power(&mut observer, true).await;
        let policy = observer.typed::<LifetimePolicy>(&()).await;
        let mut change = LifetimeActivityChange {
            epoch: policy.epoch,
            expected_revision: policy.revision,
            activity: policy.activity,
        };
        change.activity.clients = false;
        let disabled = observer.typed::<SetLifetimeActivity>(&change).await;
        wait_for_power(&mut observer, false).await;
        change.expected_revision = disabled.revision;
        change.activity.clients = true;
        observer.typed::<SetLifetimeActivity>(&change).await;
        wait_for_power(&mut observer, true).await;
        update.active = false;
        update.report += 1;
        update.attention = Attention::Away;
        first.typed::<rpc::Update>(&update).await;
        wait_for_power(&mut observer, false).await;

        update.attention = Attention::Active;
        update.active = true;
        update.report += 1;
        first.typed::<rpc::Update>(&update).await;
        second.typed::<rpc::Update>(&update).await;
        wait_for_power(&mut observer, true).await;
        drop(first);
        let mut snapshot = observer.snapshot(None).await;
        while snapshot.entries.len() != 1 {
            snapshot = observer.snapshot(Some(snapshot.cursor)).await;
        }
        assert!(observer.typed::<PowerStatus>(&()).await.automatic);
        drop(second);
        wait_for_power(&mut observer, false).await;
        drop(observer);
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn presence_delivers_connect_and_disconnect_after_another_observer_fails_and_cancels() {
    run(async {
        let (_fixture, config) = fixture_config();
        let (stop, task) = start(&config).await;
        let mut healthy = Peer::open(&config, Some(declaration(1, "healthy", &[])), false).await;
        let mut unsubscribed =
            Peer::open(&config, Some(declaration(2, "unsubscribed", &[])), false).await;
        let cancelled_observer_cursor = unsubscribed.snapshot(None).await.cursor;
        let initial = healthy.snapshot(None).await;
        assert_eq!(cancelled_observer_cursor, initial.cursor);
        let poll = serde_json::to_value(PresencePollRequest {
            after: Some(initial.cursor.clone()),
        })
        .unwrap();
        let healthy_poll = healthy.enqueue(rpc::POLL, poll.clone());
        healthy.write.flush().await.unwrap();
        let first = unsubscribed.enqueue(rpc::POLL, poll.clone());
        unsubscribed.write.flush().await.unwrap();
        let second = unsubscribed.enqueue(rpc::POLL, poll.clone());
        unsubscribed.write.flush().await.unwrap();

        let (failed, reply) = unsubscribed.response().await;
        assert!(matches!(reply, Reply::Error(error) if error.code == RpcErrorCode::Conflict));
        let pending = if failed == first {
            second
        } else {
            assert_eq!(failed, second);
            first
        };
        let repeated = unsubscribed.enqueue(rpc::POLL, poll);
        unsubscribed.write.flush().await.unwrap();
        let (id, reply) = unsubscribed.response().await;
        assert_eq!(id, repeated);
        assert!(matches!(reply, Reply::Error(error) if error.code == RpcErrorCode::Conflict));
        unsubscribed
            .write
            .enqueue(&Frame::Control(Message::Cancel { id: pending }))
            .unwrap();
        unsubscribed.write.flush().await.unwrap();
        let (id, reply) = unsubscribed.response().await;
        assert_eq!(id, pending);
        assert!(matches!(reply, Reply::Error(error) if error.code == RpcErrorCode::Cancelled));

        let mut publisher = Peer::open(
            &config,
            Some(declaration(3, "publisher", &["clipboard"])),
            false,
        )
        .await;
        let publisher_connection = publisher.snapshot(None).await.connection;
        let published = publisher.typed::<rpc::Update>(&report(1)).await;
        let (id, reply) = healthy.response().await;
        assert_eq!(id, healthy_poll);
        let joined: PresenceSnapshot = decode(reply);
        assert_eq!(joined.cursor.revision, initial.cursor.revision + 1);
        assert_eq!(joined.cursor.epoch, published.epoch);
        assert!(joined.cursor.revision <= published.revision);
        assert_eq!(joined.entries.len(), initial.entries.len() + 1);
        let joined_peer = joined
            .entries
            .iter()
            .find(|entry| entry.connection == publisher_connection)
            .expect("the joining peer must be present in the surviving poll");
        assert_eq!(joined_peer.name, "publisher");
        assert_eq!(
            joined_peer.features,
            [cate_protocol::ClientFeature::Clipboard].into()
        );

        drop(publisher);
        let left = healthy.snapshot(Some(published.clone())).await;
        assert_eq!(left.cursor.revision, published.revision + 1);
        assert_eq!(left.entries, initial.entries);
        // The cancelled poll sends neither later update, while the same peer
        // can still make a separate request.
        assert_eq!(unsubscribed.snapshot(None).await.cursor, left.cursor);

        drop((healthy, unsubscribed));
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
#[ignore = "gap: kernel-lifecycle-does-not-publish-admission-before-report"]
fn presence_announces_the_admitted_peer_before_its_first_report() {
    run(async {
        let (_fixture, config) = fixture_config();
        let (stop, task) = start(&config).await;
        let mut observer = Peer::open(&config, Some(declaration(1, "observer", &[])), false).await;
        let initial = observer.snapshot(None).await;
        let mut silent = Peer::open(
            &config,
            Some(declaration(2, "silent peer", &["clipboard"])),
            false,
        )
        .await;
        // A typed workspace poll proves the peer was admitted without
        // publishing presence as a side effect of the control request.
        let connection = silent.snapshot(None).await.connection;
        let before_report = observer.snapshot(None).await;
        let published = silent.typed::<rpc::Update>(&report(1)).await;
        let after_report = observer.snapshot(None).await;
        drop((silent, observer));
        stop.send(()).unwrap();
        task.await.unwrap();

        assert_eq!(after_report.cursor, published);
        let published_peer = after_report
            .entries
            .iter()
            .find(|entry| entry.connection == connection)
            .expect("a first report should publish the admitted fixture peer");
        assert_eq!(published_peer.name, "silent peer");
        assert_eq!(
            published_peer.features,
            [cate_protocol::ClientFeature::Clipboard].into()
        );
        assert!(
            before_report.cursor.revision > initial.cursor.revision
                && before_report.entries.iter().any(|entry| {
                    entry.connection == connection
                        && entry.name == published_peer.name
                        && entry.features == published_peer.features
                }),
            "admitted peer {connection} should be visible before its first report: {before_report:?}"
        );
    });
}

#[test]
fn native_presence_uses_admission_metadata_exact_reports_and_disconnect_cleanup_without_disk_state()
{
    run(async {
        let (_fixture, config) = fixture_config();
        let (stop, task) = start(&config).await;
        let mut observer = Peer::open(&config, Some(declaration(2, "observer", &[])), false).await;
        let empty = observer.snapshot(None).await;
        assert_eq!(empty.cursor.revision, 0);
        assert!(empty.entries.is_empty());
        let mut first = Peer::open(
            &config,
            Some(declaration(1, "first", &["canvas", "clipboard", "unknown"])),
            false,
        )
        .await;
        let mut update = report(1);
        update.active = true;
        let accepted = first.typed::<rpc::Update>(&update).await;
        let initial = observer.snapshot(Some(empty.cursor)).await;
        assert_eq!(initial.entries.len(), 1);
        assert_eq!(initial.entries[0].name, "first");
        assert_eq!(initial.entries[0].features.len(), 2);
        let mut projection = PresenceProjection::default();
        let attachment = projection.attach().unwrap();
        projection.install(attachment, initial.clone()).unwrap();
        let mut second =
            Peer::open(&config, Some(declaration(1, "second", &["osFiles"])), false).await;
        second.typed::<rpc::Update>(&report(1)).await;
        let both = observer.snapshot(Some(initial.cursor.clone())).await;
        assert_eq!(both.entries.len(), 2);
        assert_eq!(both.entries[0].device, both.entries[1].device);
        assert_ne!(both.entries[0].connection, both.entries[1].connection);
        assert_eq!(
            (both.entries[0].name.as_str(), both.entries[1].name.as_str()),
            ("first", "second")
        );
        projection.install(attachment, both.clone()).unwrap();
        tokio::time::sleep(Duration::from_millis(5)).await;
        assert_eq!(first.typed::<rpc::Update>(&update).await, accepted);
        let retry = observer.snapshot(None).await;
        assert_eq!(retry.cursor, both.cursor);
        assert_eq!(retry.entries, both.entries);
        let mut spoof = serde_json::to_value(report(2)).unwrap();
        spoof["device"] = json!("another-device");
        assert!(
            matches!(first.call(rpc::UPDATE,spoof).await,Reply::Error(error) if error.code==RpcErrorCode::InvalidRequest)
        );
        let mut invalid = report(2);
        invalid.focused = Some(PanelId::new("not-viewed").unwrap());
        assert!(
            matches!(first.call(rpc::UPDATE,serde_json::to_value(invalid).unwrap()).await,Reply::Error(error) if error.code==RpcErrorCode::InvalidRequest)
        );
        let mut latest = report(2);
        latest.attention = Attention::Away;
        first.typed::<rpc::Update>(&latest).await;
        assert!(
            matches!(first.call(rpc::UPDATE,serde_json::to_value(&update).unwrap()).await,Reply::Error(error) if error.code==RpcErrorCode::Conflict)
        );
        drop(first);
        let remaining = timeout(Duration::from_secs(5), async {
            loop {
                let snapshot = observer.snapshot(None).await;
                if snapshot.entries.len() == 1 {
                    break snapshot;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(remaining.entries[0].name, "second");
        // The same endpoint still serves document and recovery contracts.
        let _: cate_protocol::DocumentRpcResult<cate_protocol::DocumentSnapshot> =
            decode(observer.call(document_rpc::SNAPSHOT, Value::Null).await);
        let old = remaining.cursor.clone();
        drop((second, observer));
        stop.send(()).unwrap();
        task.await.unwrap();
        let (stop, task) = start(&config).await;
        let mut reopened = Peer::open(&config, Some(declaration(2, "observer", &[])), false).await;
        let snapshot = reopened.snapshot(Some(old.clone())).await;
        assert_ne!(snapshot.cursor.epoch, old.epoch);
        assert_eq!(snapshot.cursor.revision, 0);
        assert!(snapshot.entries.is_empty());
        drop(reopened);
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
#[ignore = "gap: workspace-document-edit-does-not-refresh-presence"]
fn an_accepted_document_edit_advances_the_editing_peers_last_activity() {
    use cate_model::{
        Batch, ClientId, DockId, Operation, Panel, PanelKind, PlacementTarget, WindowId,
    };
    use cate_protocol::{DocumentMutation, DocumentRpcResult, OperationKey};

    fn focused<'a>(snapshot: &'a PresenceSnapshot, name: &str) -> &'a rpc::PresenceEntry {
        snapshot
            .entries
            .iter()
            .find(|peer| peer.name == name)
            .unwrap()
    }

    run(async {
        let (_fixture, config) = fixture_config();
        let runtime = config.start_local_terminals().await.unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let (stop, ending) = oneshot::channel();
        let task = tokio::spawn(runtime.serve(async { ending.await.unwrap() }));
        let mut a = Peer::open(
            &config,
            Some(declaration(41, "first", &["pageDriver", "webview"])),
            false,
        )
        .await;
        let mut b = Peer::open(&config, Some(declaration(42, "second", &[])), false).await;
        let mut observer = Peer::open(&config, Some(declaration(43, "observer", &[])), false).await;
        let pane = PanelId::new("presence-pane").unwrap();
        let active = |report, attention, active| PresenceReport {
            report,
            viewed: BTreeSet::from([pane.clone()]),
            focused: Some(pane.clone()),
            attention,
            active,
        };
        a.typed::<rpc::Update>(&active(1, Attention::Active, true))
            .await;
        let first = observer.snapshot(None).await;
        assert_eq!(focused(&first, "first").name, "first");
        assert_eq!(
            focused(&first, "first").features,
            [
                cate_protocol::ClientFeature::PageDriver,
                cate_protocol::ClientFeature::Webview,
            ]
            .into()
        );
        tokio::time::sleep(Duration::from_millis(12)).await;
        b.typed::<rpc::Update>(&active(1, Attention::Active, true))
            .await;
        let both = observer.snapshot(None).await;
        assert!(
            focused(&both, "second").last_activity_ms > focused(&first, "first").last_activity_ms
        );
        a.typed::<rpc::Update>(&active(2, Attention::Away, false))
            .await;
        let away = observer.snapshot(None).await;
        assert_eq!(focused(&away, "first").attention, Attention::Away);
        assert_eq!(focused(&away, "first").focused, Some(pane.clone()));
        assert_eq!(
            focused(&away, "first").last_activity_ms,
            focused(&first, "first").last_activity_ms
        );
        tokio::time::sleep(Duration::from_millis(12)).await;
        a.typed::<rpc::Update>(&active(3, Attention::Active, true))
            .await;
        let before_edit = observer.snapshot(None).await;
        assert!(
            focused(&before_edit, "first").last_activity_ms
                > focused(&before_edit, "second").last_activity_ms
        );
        tokio::time::sleep(Duration::from_millis(12)).await;

        let DocumentRpcResult::Value(ack) = b
            .typed::<document_rpc::Apply>(&DocumentMutation {
                epoch,
                base_sequence: 0,
                key: OperationKey {
                    client: ClientId::new("editing-second").unwrap(),
                    counter: 1,
                },
                batch: Batch {
                    operations: vec![Operation::CreatePanel {
                        id: pane,
                        panel: Panel {
                            kind: PanelKind::Surface,
                            title: "Native presence edit".into(),
                            canvas: None,
                            worktree: None,
                            fields: Default::default(),
                        },
                        target: PlacementTarget::Window {
                            window: WindowId::main(),
                            stack: DockId::new("presence-stack").unwrap(),
                        },
                    }],
                    discard: Default::default(),
                },
            })
            .await
        else {
            panic!("the actual document owner rejected the second client's edit");
        };
        assert_eq!(ack.sequence, 1);
        let after_edit = observer.snapshot(None).await;
        drop(a);
        let only_second = timeout(Duration::from_secs(3), async {
            loop {
                let snapshot = observer.snapshot(None).await;
                if snapshot.entries.len() == 1 {
                    break snapshot;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(only_second.entries[0].name, "second");
        drop((b, observer));
        stop.send(()).unwrap();
        task.await.unwrap().unwrap();
        assert!(
            focused(&after_edit, "second").last_activity_ms
                > focused(&after_edit, "first").last_activity_ms,
            "accepted document edit did not make its author the most recently active peer: {after_edit:?}"
        );
    });
}

#[test]
fn presence_poll_cancellation_coalescing_idle_refresh_and_shutdown_preserve_current_state() {
    run(async {
        let (_fixture, config) = fixture_config();
        let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
        let (client, peer, stop, task) = admitted(
            &config,
            endpoint.clone(),
            declaration(1, "native owner fixture", &[]),
        )
        .await;
        let owner = endpoint.clone().open_presence().unwrap();
        let publisher = owner.session(client.clone()).unwrap();
        let observer = owner.session(client).unwrap();
        let initial = observer.poll(None).await.unwrap();
        tokio::time::pause();
        let mut waiting = Box::pin(observer.poll(Some(initial.cursor.clone())));
        pending(waiting.as_mut()).await;
        assert_eq!(
            observer.poll(Some(initial.cursor.clone())).await,
            Err(PresenceError::ConcurrentPoll)
        );
        drop(waiting); // cancellation consumes no presence state
        let mut retry = Box::pin(observer.poll(Some(initial.cursor.clone())));
        pending(retry.as_mut()).await;
        let mut first = report(1);
        first.active = true;
        let accepted = publisher.update(first.clone()).unwrap();
        let changed = retry.await.unwrap();
        assert_eq!(changed.cursor, accepted);
        assert_eq!(changed.entries.len(), 1);
        let mut idle = Box::pin(observer.poll(Some(changed.cursor.clone())));
        pending(idle.as_mut()).await;
        tokio::time::advance(Duration::from_secs(25)).await;
        let refreshed = idle.await.unwrap();
        assert_eq!(refreshed.cursor, changed.cursor);
        assert!(refreshed.observed_at_ms >= changed.observed_at_ms + 25000);
        assert_eq!(refreshed.entries, changed.entries);
        assert_eq!(publisher.update(first).unwrap(), accepted); // retry does not refresh activity
        assert_eq!(publisher.update(report(2)).unwrap(), accepted);
        for id in 3..=5 {
            let mut update = report(id);
            update.attention = if id % 2 == 1 {
                Attention::Away
            } else {
                Attention::Active
            };
            publisher.update(update).unwrap();
        }
        let coalesced = observer.poll(Some(changed.cursor)).await.unwrap();
        assert_eq!(coalesced.cursor.revision, 4);
        assert_eq!(coalesced.entries[0].attention, Attention::Away);
        let mut closing = Box::pin(observer.poll(Some(coalesced.cursor)));
        pending(closing.as_mut()).await;
        owner.shutdown().unwrap();
        assert_eq!(closing.await, Err(PresenceError::Stopped));
        assert_eq!(publisher.update(report(6)), Err(PresenceError::Stopped));
        tokio::time::resume();
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn presence_capacity_is_bounded_failed_reports_do_not_consume_ids_and_largest_snapshot_fits_control()
 {
    run(async {
        let (_fixture, config) = fixture_config();
        let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
        let name = "\"\\".repeat(64);
        let (client, peer, stop, task) = admitted(
            &config,
            endpoint.clone(),
            declaration(
                1,
                &name,
                &[
                    "webview",
                    "pageDriver",
                    "passkeys",
                    "windows",
                    "canvas",
                    "fileDrop",
                    "osFiles",
                    "osNotifications",
                    "screenCapture",
                    "clipboard",
                    "camera",
                ],
            ),
        )
        .await;
        let owner = endpoint.clone().open_presence().unwrap();
        let mut sessions = Vec::new();
        let mut update = report(1);
        update.viewed = (0..rpc::MAX_VIEWED_PANELS)
            .map(|index| PanelId::new(format!("{index:02}{}", "x".repeat(126))).unwrap())
            .collect();
        update.focused = update.viewed.first().cloned();
        for _ in 0..rpc::MAX_CONNECTIONS {
            let session = owner.session(client.clone()).unwrap();
            session.update(update.clone()).unwrap();
            sessions.push(session);
        }
        let overflow = owner.session(client.clone()).unwrap();
        assert_eq!(
            overflow.update(update.clone()),
            Err(PresenceError::Capacity)
        );
        let snapshot = overflow.poll(None).await.unwrap();
        assert_eq!(snapshot.entries.len(), rpc::MAX_CONNECTIONS);
        assert_eq!(snapshot.local_device, client.device_id());
        assert!(
            snapshot
                .entries
                .iter()
                .all(|entry| entry.connection != snapshot.connection)
        );
        let reply = rpc::Poll::reply(&snapshot).unwrap();
        assert!(
            cate_transport::encode(&Frame::Control(Message::Response {
                id: u64::MAX,
                reply
            }))
            .is_ok()
        );
        sessions.pop();
        assert!(overflow.update(update.clone()).is_ok());
        let (_other_fixture, other) = fixture_config();
        let other_endpoint = Arc::new(other.acquire_local_endpoint().unwrap());
        let foreign = other_endpoint.clone().open_presence().unwrap();
        assert!(matches!(
            foreign.session(client),
            Err(PresenceError::WrongRuntime)
        ));
        owner.shutdown().unwrap();
        foreign.shutdown().unwrap();
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn presence_workspace_methods_reject_pending_and_incompatible_peers() {
    run(async {
        let (_fixture, config) = fixture_config();
        let (stop, task) = start(&config).await;
        for (client, incompatible, code) in [
            (None, false, RpcErrorCode::Unauthorized),
            (
                Some(declaration(1, "old peer", &[])),
                true,
                RpcErrorCode::Incompatible,
            ),
        ] {
            let mut peer = Peer::open(&config, client, incompatible).await;
            for method in [rpc::UPDATE, rpc::POLL] {
                assert!(
                    matches!(peer.call(method,Value::Null).await,Reply::Error(error) if error.code==code)
                );
            }
        }
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn presence_authority_cannot_restart_its_namespace_inside_one_runtime_epoch() {
    run(async {
        let (_fixture, config) = fixture_config();
        let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
        let epoch = endpoint.epoch().clone();
        let owner = endpoint.clone().open_presence().unwrap();
        assert!(matches!(
            endpoint.clone().open_presence(),
            Err(PresenceError::AlreadyStarted)
        ));
        owner.shutdown().unwrap();
        drop(owner);
        assert!(matches!(
            endpoint.clone().open_presence(),
            Err(PresenceError::AlreadyStarted)
        ));
        drop(endpoint);
        let restarted = Arc::new(config.acquire_local_endpoint().unwrap());
        assert_ne!(restarted.epoch(), &epoch);
        restarted.open_presence().unwrap().shutdown().unwrap();
    });
}
