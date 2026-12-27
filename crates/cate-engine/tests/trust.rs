#![cfg(unix)]
use cate_engine::{EngineConfig, PanelDocumentGuard};
use cate_protocol::{
    ClientDeclaration, Message, Reply, RpcErrorCode, RpcMethod, VersionInfo,
    trust_rpc::{self as rpc, TrustChange, TrustHealth, TrustPoll, TrustSnapshot},
};
use cate_test_support::TestRun;
use cate_transport::{Frame, FrameReader, FrameWriter, NegotiatedConnection, connect_local};
use std::{
    fs,
    future::Future,
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
    sync::Arc,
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
            timeout(Duration::from_secs(40), test)
                .await
                .expect("native trust fixture deadline");
        });
}
fn config() -> (TestRun, EngineConfig) {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root().join("p");
    fs::create_dir(&root).unwrap();
    let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
    (fixture, config)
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
struct Peer {
    read: FrameReader<ReadHalf<UnixStream>>,
    write: FrameWriter<WriteHalf<UnixStream>>,
    next: u64,
}
impl Peer {
    async fn open(config: &EngineConfig, key: Option<u8>, incompatible: bool) -> Self {
        let stream = connect_local(&config.runtime.socket()).await.unwrap();
        let mut version = VersionInfo::default();
        if incompatible {
            version.compatibility -= 1;
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        let connection = match key {
            Some(key) => {
                NegotiatedConnection::connect_client(
                    stream,
                    version,
                    ClientDeclaration {
                        kind: Default::default(),
                        public_key: vec![key],
                        name: format!("trust-fixture-{key}"),
                        features: vec![],
                    },
                    deadline,
                )
                .await
            }
            None => NegotiatedConnection::connect(stream, version, deadline).await,
        }
        .unwrap();
        let (read, write) = connection.into_parts();
        Self {
            read,
            write,
            next: 0,
        }
    }
    async fn call<M: RpcMethod>(&mut self, params: &M::Params) -> Reply {
        self.next += 1;
        self.write
            .enqueue(&Frame::Control(M::request(self.next, params).unwrap()))
            .unwrap();
        self.write.flush().await.unwrap();
        let Some(Frame::Control(Message::Response { id, reply })) =
            self.read.next_frame().await.unwrap()
        else {
            panic!("missing trust reply")
        };
        assert_eq!(id, self.next);
        reply
    }
    async fn snapshot(&mut self) -> TrustSnapshot {
        decode(self.call::<rpc::Snapshot>(&()).await)
    }
}
fn decode(reply: Reply) -> TrustSnapshot {
    let Reply::Ok(value) = reply else {
        panic!("trust request failed: {reply:?}")
    };
    let snapshot = rpc::Snapshot::decode_output(value).unwrap();
    assert!(snapshot.valid());
    snapshot
}
fn rejected(reply: Reply, code: RpcErrorCode) {
    assert!(
        matches!(reply,Reply::Error(ref error)if error.code==code),
        "unexpected reply: {reply:?}"
    );
}
#[test]
fn admitted_workspace_session_serves_location_and_trust_changes() {
    use cate_protocol::runtime_rpc::WorkspaceLocation;

    run(async {
        let (_fixture, config) = config();
        let (stop, task) = start(&config).await;
        let mut owner = Peer::open(&config, Some(1), false).await;
        let mut observer = Peer::open(&config, Some(2), false).await;
        let Reply::Ok(location) = owner.call::<WorkspaceLocation>(&()).await else {
            panic!("workspace location unavailable");
        };
        assert_eq!(
            WorkspaceLocation::decode_output(location)
                .unwrap()
                .as_deref(),
            config.runtime.workspace().to_str()
        );
        let initial = decode(observer.call::<rpc::Poll>(&TrustPoll { after: None }).await);
        assert!(!initial.trusted);
        assert!(!initial.decided);

        let trusted = decode(
            owner
                .call::<rpc::Change>(&TrustChange {
                    expected: initial.cursor.clone(),
                    trusted: true,
                })
                .await,
        );
        assert!(trusted.trusted);
        assert_eq!(owner.snapshot().await, trusted);
        assert_eq!(
            decode(
                observer
                    .call::<rpc::Poll>(&TrustPoll {
                        after: Some(initial.cursor)
                    })
                    .await
            ),
            trusted
        );

        drop((owner, observer));
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn a_foreground_workspace_announces_identity_and_observes_trust_on_its_admitted_socket() {
    use cate_client::TrustState;
    use cate_desktop::{LocalDocumentSession, LocalReconnectSession};
    use cate_model::ClientId;
    use cate_protocol::runtime_rpc::WorkspaceLocation;
    use cate_test_support::FixtureProcess;
    use rustix::process::{Pid, Signal, kill_process};
    use std::process::Command;

    run(async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("project");
        let alias = fixture.root().join("open-here");
        let home = fixture.root().join("home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        symlink(&workspace, &alias).unwrap();
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let mut engine = FixtureProcess::spawn(
            Command::new(env!("CARGO_BIN_EXE_cate-engine"))
                .arg("serve")
                .arg(&alias)
                .arg("--data-root")
                .arg(config.runtime.data_root())
                .args(["--shell", "/bin/sh", "--shell-home"])
                .arg(&home)
                .current_dir(&workspace)
                .env_clear(),
        )
        .unwrap();
        let ready = engine.read_json("").await.unwrap();
        assert_eq!(ready["runtime_id"], config.runtime.runtime_id());
        assert_eq!(ready["socket"], config.runtime.socket().to_str().unwrap());
        assert_eq!(ready["local_only"], true);

        let mut owner = Peer::open(&config, Some(1), false).await;
        let location = owner.call::<WorkspaceLocation>(&()).await;
        let Reply::Ok(location) = location else {
            panic!("workspace location unavailable: {location:?}");
        };
        let folder = WorkspaceLocation::decode_output(location).unwrap().unwrap();
        let folder = Path::new(&folder);
        assert_eq!(folder, config.runtime.workspace());
        assert_eq!(folder.file_name().unwrap(), "project");
        let mut observer = LocalReconnectSession::new(
            LocalDocumentSession::new(ClientId::new("workspace-lifecycle-observer").unwrap()),
            config.runtime.socket(),
            ClientDeclaration {
                kind: Default::default(),
                public_key: vec![2],
                name: "workspace-lifecycle-observer".into(),
                features: vec![],
            },
        );
        observer.enable_trust().unwrap();
        let initial = loop {
            if let Some(snapshot) = observer.session().trust().unwrap().snapshot() {
                break snapshot.clone();
            }
            observer.step().await.unwrap();
        };
        assert_eq!(
            observer.session().trust().unwrap().state(),
            TrustState::AwaitingDecision
        );
        assert_eq!(ready["epoch"], initial.cursor.epoch.as_str());
        assert!(!initial.trusted && !initial.decided);

        let trusted = decode(
            owner
                .call::<rpc::Change>(&TrustChange {
                    expected: initial.cursor.clone(),
                    trusted: true,
                })
                .await,
        );
        assert!(trusted.trusted && trusted.decided);
        assert_eq!(ready["epoch"], trusted.cursor.epoch.as_str());
        assert!(trusted.cursor.revision > initial.cursor.revision);
        while observer.session().trust().unwrap().state() != TrustState::Trusted
            || !observer.session().workspace_ready()
        {
            observer.step().await.unwrap();
        }
        assert_eq!(
            observer.session().trust().unwrap().snapshot(),
            Some(&trusted)
        );
        assert_eq!(owner.snapshot().await, trusted);
        drop((owner, observer));
        kill_process(
            Pid::from_raw(i32::try_from(engine.id()).unwrap()).unwrap(),
            Signal::TERM,
        )
        .unwrap();
        assert!(engine.wait().await.unwrap().success());
        assert!(!config.runtime.socket().exists());
    });
}

#[test]
fn admitted_trust_decisions_are_durable_shared_cas_updates_with_exact_retries() {
    run(async {
        let (_fixture, config) = config();
        let (stop, task) = start(&config).await;
        let path = config.runtime.directory().join("trust.json");
        let mut owner = Peer::open(&config, Some(1), false).await;
        let mut other = Peer::open(&config, Some(2), false).await;
        let mut public = Peer::open(&config, None, false).await;
        let mut incompatible = Peer::open(&config, Some(3), true).await;
        let initial = owner.snapshot().await;
        assert!(!initial.trusted);
        assert_eq!(initial.health, TrustHealth::Ready);
        assert!(!path.exists());
        let grant = TrustChange {
            expected: initial.cursor.clone(),
            trusted: true,
        };
        rejected(
            public.call::<rpc::Snapshot>(&()).await,
            RpcErrorCode::Unauthorized,
        );
        rejected(
            public.call::<rpc::Change>(&grant).await,
            RpcErrorCode::Unauthorized,
        );
        rejected(
            incompatible.call::<rpc::Change>(&grant).await,
            RpcErrorCode::Incompatible,
        );
        let trusted = decode(owner.call::<rpc::Change>(&grant).await);
        assert!(trusted.trusted);
        assert_eq!(trusted.health, TrustHealth::Ready);
        assert!(trusted.cursor.revision > initial.cursor.revision);
        assert_eq!(decode(owner.call::<rpc::Change>(&grant).await), trusted);
        assert_eq!(
            decode(
                other
                    .call::<rpc::Poll>(&TrustPoll {
                        after: Some(initial.cursor.clone())
                    })
                    .await
            ),
            trusted
        );
        let stored = fs::read(&path).unwrap();
        let repeated = decode(
            owner
                .call::<rpc::Change>(&TrustChange {
                    expected: trusted.cursor.clone(),
                    trusted: true,
                })
                .await,
        );
        assert_eq!(repeated, trusted);
        assert_eq!(other.snapshot().await, trusted);
        assert_eq!(fs::read(&path).unwrap(), stored);
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&stored).unwrap()["trusted"],
            true
        );
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        rejected(
            other
                .call::<rpc::Change>(&TrustChange {
                    expected: initial.cursor,
                    trusted: false,
                })
                .await,
            RpcErrorCode::Conflict,
        );
        let revoked = decode(
            other
                .call::<rpc::Change>(&TrustChange {
                    expected: trusted.cursor,
                    trusted: false,
                })
                .await,
        );
        assert!(!revoked.trusted);
        assert_eq!(owner.snapshot().await, revoked);
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&fs::read(&path).unwrap()).unwrap()["trusted"],
            false
        );
        drop((owner, other, public, incompatible));
        stop.send(()).unwrap();
        task.await.unwrap();
        assert!(!config.runtime.socket().exists());
    });
}
#[test]
fn restart_restores_the_decision_and_rejects_old_epoch_changes() {
    run(async {
        let (_fixture, config) = config();
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(1), false).await;
        let initial = peer.snapshot().await;
        let trusted = decode(
            peer.call::<rpc::Change>(&TrustChange {
                expected: initial.cursor,
                trusted: true,
            })
            .await,
        );
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(1), false).await;
        let restored = peer.snapshot().await;
        assert!(restored.trusted);
        assert_ne!(restored.cursor.epoch, trusted.cursor.epoch);
        rejected(
            peer.call::<rpc::Change>(&TrustChange {
                expected: trusted.cursor,
                trusted: false,
            })
            .await,
            RpcErrorCode::Conflict,
        );
        assert!(
            !decode(
                peer.call::<rpc::Change>(&TrustChange {
                    expected: restored.cursor,
                    trusted: false
                })
                .await
            )
            .trusted
        );
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}
#[test]
fn external_edits_and_publication_conflicts_block_trust_without_replacing_evidence() {
    run(async {
        for semantic in [true, false] {
            let (_fixture, config) = config();
            let (stop, task) = start(&config).await;
            let mut peer = Peer::open(&config, Some(1), false).await;
            let initial = peer.snapshot().await;
            let trusted = decode(
                peer.call::<rpc::Change>(&TrustChange {
                    expected: initial.cursor,
                    trusted: true,
                })
                .await,
            );
            let path = config.runtime.directory().join("trust.json");
            let edited = if semantic {
                b"{\"format\":1,\"trusted\":false}".as_slice()
            } else {
                b"{\n \"format\":1,\n \"trusted\":true\n}\n".as_slice()
            };
            fs::write(&path, edited).unwrap();
            if !semantic {
                rejected(
                    peer.call::<rpc::Change>(&TrustChange {
                        expected: trusted.cursor.clone(),
                        trusted: false,
                    })
                    .await,
                    RpcErrorCode::Internal,
                );
            }
            let blocked = peer.snapshot().await;
            assert!(!blocked.trusted);
            assert_eq!(blocked.health, TrustHealth::Blocked);
            assert_eq!(
                decode(
                    peer.call::<rpc::Poll>(&TrustPoll {
                        after: Some(trusted.cursor)
                    })
                    .await
                ),
                blocked
            );
            rejected(
                peer.call::<rpc::Change>(&TrustChange {
                    expected: blocked.cursor,
                    trusted: true,
                })
                .await,
                RpcErrorCode::Internal,
            );
            assert_eq!(fs::read(&path).unwrap(), edited);
            assert!(
                matches!(
                    peer.call::<cate_protocol::document_rpc::Snapshot>(&())
                        .await,
                    Reply::Ok(_)
                ),
                "safe document reads remain available"
            );
            drop(peer);
            stop.send(()).unwrap();
            task.await.unwrap();
        }
    });
}
#[test]
fn invalid_or_unsafe_trust_records_fail_startup_and_keep_security_evidence() {
    run(async {
        let (fixture, config) = config();
        let (stop, task) = start(&config).await;
        stop.send(()).unwrap();
        task.await.unwrap();
        let path = config.runtime.directory().join("trust.json");
        for bytes in [
            b"{\"format\":1,\"trusted\":true,\"trusted\":false}".as_slice(),
            b"{\"format\":2,\"trusted\":true}".as_slice(),
            b"not-json".as_slice(),
        ] {
            fs::write(&path, bytes).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
            assert!(
                config
                    .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
                    .await
                    .is_err()
            );
            assert_eq!(fs::read(&path).unwrap(), bytes);
            assert!(!config.runtime.socket().exists());
        }
        fs::remove_file(&path).unwrap();
        let outside = fixture.root().join("sentinel");
        fs::write(&outside, b"private evidence").unwrap();
        symlink(&outside, &path).unwrap();
        assert!(
            config
                .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
                .await
                .is_err()
        );
        assert_eq!(fs::read(&outside).unwrap(), b"private evidence");
        assert!(
            fs::symlink_metadata(&path)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert!(!config.runtime.socket().exists());
    });
}

#[test]
fn choosing_untrusted_is_a_durable_decision_distinct_from_an_unresolved_workspace() {
    run(async {
        let (_fixture, config) = config();
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(1), false).await;
        let initial = peer.snapshot().await;
        assert!(!initial.decided);
        assert!(!initial.trusted);
        let choice = TrustChange {
            expected: initial.cursor,
            trusted: false,
        };
        let declined = decode(peer.call::<rpc::Change>(&choice).await);
        assert!(declined.decided);
        assert!(!declined.trusted);
        assert_eq!(decode(peer.call::<rpc::Change>(&choice).await), declined);
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(1), false).await;
        let restored = peer.snapshot().await;
        assert!(restored.decided);
        assert!(!restored.trusted);
        assert_eq!(restored.health, TrustHealth::Ready);
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}
