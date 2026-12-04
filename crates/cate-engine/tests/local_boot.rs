#![cfg(unix)]
#[path = "local_boot/phase2_daemon.rs"]
mod phase2_daemon;

use cate_engine::{DocumentGuard, EngineConfig};
use cate_model::{
    Batch, Change, ClientId, DockId, DocumentError, Operation, Panel, PanelId, PanelKind,
    PlacementTarget, WindowId,
};
use cate_protocol::{
    ClientDeclaration, DocumentCommandError, DocumentMutation, DocumentRpcResult, DocumentSnapshot,
    DocumentSubscribed, Message, OperationKey, Reply, RpcErrorCode, VersionInfo,
    document_rpc as rpc,
};
use cate_test_support::TestRun;
use cate_transport::{
    BulkChannel, BulkTransferLimits, Frame, FrameReader, FrameWriter, NegotiatedConnection,
    connect_local,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    future::Future,
    io::{BufRead, BufReader, Read},
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Child, Command, ExitStatus, Stdio},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{ReadHalf, WriteHalf},
    net::UnixStream,
    time::{Instant, timeout},
};

fn run(test: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            timeout(Duration::from_secs(20), test)
                .await
                .expect("local boot test deadline");
        });
}
struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
impl Process {
    fn spawn(config: &EngineConfig) -> Self {
        Self::spawn_with_args(config, &[])
    }

    fn spawn_with_args(config: &EngineConfig, args: &[&str]) -> Self {
        Self(
            Command::new(env!("CARGO_BIN_EXE_cate-engine"))
                .arg("serve")
                .arg(config.runtime.workspace())
                .arg("--data-root")
                .arg(&config.data.root)
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        )
    }
    async fn ready(&mut self) -> serde_json::Value {
        let stdout = self.0.stdout.take().unwrap();
        let read = tokio::task::spawn_blocking(move || {
            let mut line = String::new();
            BufReader::new(stdout.take(64 * 1024))
                .read_line(&mut line)
                .unwrap();
            line
        });
        let line = timeout(Duration::from_secs(5), read)
            .await
            .expect("readiness deadline")
            .unwrap();
        serde_json::from_str(&line).expect("one readiness JSON line")
    }
    async fn exited(&mut self) -> ExitStatus {
        timeout(Duration::from_secs(5), async {
            loop {
                if let Some(status) = self.0.try_wait().unwrap() {
                    return status;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("graceful exit deadline")
    }
    fn signal(&mut self, signal: rustix::process::Signal) {
        assert!(self.0.try_wait().unwrap().is_none());
        rustix::process::kill_process(
            rustix::process::Pid::from_raw(self.0.id().try_into().unwrap()).unwrap(),
            signal,
        )
        .unwrap();
    }
}
fn fixture() -> (TestRun, EngineConfig) {
    let run = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = run.root().join("project");
    fs::create_dir(&root).unwrap();
    let config = EngineConfig::new(&root, &run.root().join("d")).unwrap();
    (run, config)
}
struct TestGuard;
impl DocumentGuard for TestGuard {
    fn check(&self, _: Change<'_>) -> Result<(), DocumentError> {
        Ok(())
    }
}
fn create() -> Batch {
    Batch {
        operations: vec![Operation::CreatePanel {
            id: PanelId::new("saved").unwrap(),
            panel: Panel {
                kind: PanelKind::Editor,
                title: "restored".into(),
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
type Reader = FrameReader<ReadHalf<UnixStream>>;
type Writer = FrameWriter<WriteHalf<UnixStream>>;
async fn connect(config: &EngineConfig, admitted: bool) -> (Reader, Writer) {
    connect_as(config, admitted.then(declaration)).await
}
async fn connect_as(
    config: &EngineConfig,
    declaration: Option<ClientDeclaration>,
) -> (Reader, Writer) {
    let stream = connect_local(&config.runtime.socket()).await.unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    let connection = if let Some(declaration) = declaration {
        NegotiatedConnection::connect_client(stream, VersionInfo::default(), declaration, deadline)
            .await
    } else {
        NegotiatedConnection::connect(stream, VersionInfo::default(), deadline).await
    }
    .unwrap();
    connection.into_parts()
}
fn declaration() -> ClientDeclaration {
    ClientDeclaration {
        public_key: vec![77],
        name: "boot fixture".into(),
        features: vec![],
    }
}
async fn call(
    read: &mut Reader,
    write: &mut Writer,
    id: u64,
    method: &str,
    params: serde_json::Value,
) -> Reply {
    write
        .enqueue(&Frame::Control(Message::Request {
            id,
            method: method.into(),
            params,
        }))
        .unwrap();
    write.flush().await.unwrap();
    let Some(Frame::Control(Message::Response { id: actual, reply })) =
        read.next_frame().await.unwrap()
    else {
        panic!("missing RPC reply")
    };
    assert_eq!(actual, id);
    reply
}

#[test]
fn executable_rotates_an_oversized_runtime_log_before_announcing_readiness() {
    use std::os::unix::fs::PermissionsExt;

    run(async {
        let (_fixture, config) = fixture();
        let directory = config.runtime.directory();
        cate_foundation::prepare_private_directory(directory).unwrap();
        let active = directory.join("runtime.log");
        let previous = directory.join("runtime.log.previous");
        let old_log = b"previous runtime output\n";
        fs::write(&active, old_log).unwrap();
        fs::set_permissions(&active, fs::Permissions::from_mode(0o600)).unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(&active)
            .unwrap()
            .set_len(6 * 1024 * 1024)
            .unwrap();

        let mut process = Process::spawn_with_args(&config, &["--new-session"]);
        let ready = process.ready().await;
        let epoch = ready["epoch"].as_str().unwrap();
        assert!(fs::metadata(&active).unwrap().len() < 512);
        let current = fs::read_to_string(&active).unwrap();
        let (timestamp, outcome) = current
            .split_once("] [info] [runtime] ")
            .expect("structured runtime readiness log");
        assert!(timestamp.starts_with('[') && timestamp.ends_with('Z'));
        assert_eq!(outcome, format!("{epoch} ready\n"));
        let rotated = fs::read(&previous).unwrap();
        assert_eq!(rotated.len(), 6 * 1024 * 1024);
        assert!(rotated.starts_with(old_log));

        process.signal(rustix::process::Signal::TERM);
        assert!(process.exited().await.success());
        assert!(!config.runtime.socket().exists());
    });
}

#[test]
#[ignore = "gap: runtime-log-failure-blocks-readiness"]
fn legacy_runtime_log_sink_failure_does_not_interrupt_startup() {
    run(async {
        let (_fixture, config) = fixture();
        let launch = || {
            let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_cate-engine"));
            command
                .env_clear()
                .arg("serve")
                .arg(config.runtime.workspace())
                .arg("--data-root")
                .arg(config.runtime.data_root())
                .args(["--new-session", "--idle-timeout-seconds", "1"])
                .kill_on_drop(true);
            command
        };
        let control = launch().output().await.unwrap();
        assert!(
            control.status.success(),
            "control runtime: {}",
            String::from_utf8_lossy(&control.stderr)
        );
        let readiness: serde_json::Value = serde_json::from_slice(&control.stdout).unwrap();
        assert!(readiness["epoch"].as_str().is_some());

        let obstructed = config.runtime.directory().join("runtime.log");
        fs::remove_file(&obstructed).unwrap();
        fs::create_dir(&obstructed).unwrap();

        let output = launch().output().await.unwrap();
        assert!(obstructed.is_dir());
        assert!(!config.runtime.socket().exists());
        assert!(
            output.status.success(),
            "runtime made its log sink a startup dependency: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let readiness: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(readiness["epoch"].as_str().is_some());
    });
}

#[test]
#[ignore = "gap: runtime-log-failure-interrupts-shutdown"]
fn runtime_log_rotation_failure_does_not_change_successful_shutdown() {
    use std::io::{Seek, SeekFrom};

    run(async {
        const LOG_LIMIT: u64 = 5 * 1024 * 1024;
        let (_fixture, config) = fixture();
        let directory = config.runtime.directory();
        let active = directory.join("runtime.log");
        let previous = directory.join("runtime.log.previous");

        let mut baseline = Process::spawn_with_args(&config, &["--new-session"]);
        baseline.ready().await;
        baseline.signal(rustix::process::Signal::TERM);
        assert!(baseline.exited().await.success());
        let records = fs::read_to_string(&active).unwrap();
        let (ready, stopped) = records.split_once('\n').unwrap();
        assert!(ready.ends_with(" ready") && stopped.ends_with(" stopped\n"));
        assert_eq!(stopped.lines().count(), 1);

        // Leave enough room for startup and one byte less than shutdown needs.
        let seed_bytes = LOG_LIMIT - records.len() as u64 + 1;
        fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(&active)
            .unwrap()
            .set_len(seed_bytes)
            .unwrap();

        let mut runtime = Process::spawn_with_args(&config, &["--new-session"]);
        let readiness = runtime.ready().await;
        let epoch = readiness["epoch"].as_str().unwrap();
        let peer = connect(&config, true).await;
        let mut active_log = fs::File::open(&active).unwrap();
        active_log.seek(SeekFrom::Start(seed_bytes)).unwrap();
        let mut written = String::new();
        active_log.read_to_string(&mut written).unwrap();
        assert_eq!(written.len(), ready.len() + 1);
        assert!(written.ends_with(&format!("] {epoch} ready\n")));

        fs::create_dir(&previous).unwrap();
        runtime.signal(rustix::process::Signal::TERM);
        let status = runtime.exited().await;
        drop(peer);
        assert!(previous.is_dir());
        assert!(!config.runtime.socket().exists());
        let mut error = String::new();
        runtime
            .0
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut error)
            .unwrap();
        assert!(
            status.success(),
            "runtime made log rotation a shutdown dependency: {error}"
        );
    });
}

#[test]
fn confirmed_shared_stop_rechecks_membership_and_notifies_each_admitted_client() {
    use cate_protocol::runtime_rpc::{
        COMMIT_CONFIRMED_STOP, COMMIT_IDLE_STOP, Readiness, RuntimeStopped, STOP_READINESS,
        StopStatus,
    };
    async fn status(read: &mut Reader, write: &mut Writer, id: u64) -> StopStatus {
        let Reply::Ok(value) = call(read, write, id, STOP_READINESS, serde_json::Value::Null).await
        else {
            panic!("missing stop readiness");
        };
        serde_json::from_value(value).unwrap()
    }
    run(async {
        let (_fixture, config) = fixture();
        let mut engine = Process::spawn(&config);
        engine.ready().await;
        let (mut pending, _pending_writer) = connect(&config, false).await;
        let (mut read, mut write) = connect(&config, true).await;
        let (mut observer, mut observer_writer) = connect(&config, true).await;
        assert_eq!(
            status(&mut observer, &mut observer_writer, 1).await.clients,
            2
        );
        let previous = status(&mut read, &mut write, 1).await;
        assert_eq!(previous.readiness, Readiness::Shared);
        assert!(!previous.busy);
        assert_eq!(
            call(
                &mut read,
                &mut write,
                2,
                COMMIT_IDLE_STOP,
                serde_json::to_value(&previous).unwrap()
            )
            .await,
            Reply::Ok(serde_json::json!("shared"))
        );
        drop((observer, observer_writer));
        let (mut observer, mut observer_writer) = connect(&config, true).await;
        status(&mut observer, &mut observer_writer, 1).await;
        let mut id = 3;
        let current = loop {
            let current = status(&mut read, &mut write, id).await;
            id += 1;
            if current.clients == previous.clients
                && current.membership_revision != previous.membership_revision
            {
                break current;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        };
        assert_eq!(current.readiness, Readiness::Shared);
        assert!(matches!(
            call(&mut read, &mut write, id, COMMIT_CONFIRMED_STOP, serde_json::to_value(previous).unwrap()).await,
            Reply::Error(error) if error.code == RpcErrorCode::Conflict
        ));
        assert!(
            cate_foundation::read_workspace_stop(&config.runtime)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            call(
                &mut read,
                &mut write,
                id + 1,
                COMMIT_CONFIRMED_STOP,
                serde_json::to_value(&current).unwrap()
            )
            .await,
            Reply::Ok(serde_json::json!("committed"))
        );
        let epoch = current.epoch;
        let notice = Frame::Control(Message::RuntimeStopped(RuntimeStopped {
            epoch: epoch.clone(),
        }));
        assert_eq!(read.next_frame().await.unwrap(), Some(notice.clone()));
        assert_eq!(observer.next_frame().await.unwrap(), Some(notice));
        assert_eq!(
            cate_foundation::read_workspace_stop(&config.runtime)
                .unwrap()
                .unwrap()
                .epoch,
            epoch
        );
        assert_eq!(read.next_frame().await.unwrap(), None);
        assert_eq!(observer.next_frame().await.unwrap(), None);
        assert_eq!(pending.next_frame().await.unwrap(), None);
        assert!(engine.exited().await.success());
        assert!(!config.runtime.socket().exists());
        assert!(!config.runtime.status_file().exists());

        let mut successor =
            Process::spawn_with_args(&config, &["--resume-stopped", epoch.as_str()]);
        let ready = successor.ready().await;
        assert_eq!(ready["runtime_id"], config.runtime.runtime_id());
        assert_ne!(ready["epoch"], epoch.as_str());
        successor.signal(rustix::process::Signal::TERM);
        assert!(successor.exited().await.success());
    });
}

#[test]
fn executable_restores_document_serves_admitted_bulk_reads_and_stops_on_both_signals() {
    run(async {
        let (_fixture, config) = fixture();
        let owner = config
            .acquire_local_endpoint()
            .unwrap()
            .start_document(Arc::new(TestGuard))
            .await
            .unwrap();
        let initial = owner.handle.snapshot().await.unwrap();
        let mut batch = create();
        let Operation::CreatePanel { panel, .. } = &mut batch.operations[0] else {
            unreachable!()
        };
        panel
            .fields
            .insert("filePath".into(), serde_json::json!("legacy-path"));
        owner
            .handle
            .apply(DocumentMutation {
                epoch: initial.epoch.clone(),
                base_sequence: 0,
                key: OperationKey {
                    client: ClientId::new("seed").unwrap(),
                    counter: 1,
                },
                batch,
            })
            .await
            .unwrap();
        owner.handle.shutdown().await.unwrap();
        owner.task.await.unwrap().unwrap();
        drop(owner.handle);
        drop(owner.endpoint);
        let mut previous_epoch = None;
        for signal in [rustix::process::Signal::TERM, rustix::process::Signal::INT] {
            let mut process = Process::spawn(&config);
            let ready = process.ready().await;
            assert_eq!(
                ready["document_mutations"]["panel_kinds"],
                serde_json::json!([
                    "terminal", "editor", "browser", "review", "canvas", "surface"
                ])
            );
            assert_eq!(ready["local_only"], true);
            assert_eq!(
                ready["socket"],
                config.runtime.socket().to_string_lossy().as_ref()
            );
            assert_eq!(ready["socket_native"]["encoding"], "unixBytes");
            let socket_bytes: Vec<u8> =
                serde_json::from_value(ready["socket_native"]["bytes"].clone()).unwrap();
            assert_eq!(
                socket_bytes,
                std::os::unix::ffi::OsStrExt::as_bytes(config.runtime.socket().as_os_str())
            );
            assert_ne!(previous_epoch, Some(ready["epoch"].clone()));
            previous_epoch = Some(ready["epoch"].clone());
            assert_eq!(
                fs::metadata(config.runtime.socket())
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
            let (mut public_read, mut public_write) = connect(&config, false).await;
            assert!(
                matches!(call(&mut public_read,&mut public_write,1,rpc::SNAPSHOT,serde_json::Value::Null).await,Reply::Error(error) if error.code == RpcErrorCode::Unauthorized)
            );
            let (mut read, mut write) = connect(&config, true).await;
            let Reply::Ok(value) = call(
                &mut read,
                &mut write,
                1,
                rpc::SUBSCRIBE,
                serde_json::json!({"subscription":1}),
            )
            .await
            else {
                panic!("subscribe failed")
            };
            let DocumentRpcResult::<DocumentSubscribed>::Bulk(handle) =
                serde_json::from_value(value).unwrap()
            else {
                panic!("expected snapshot ticket")
            };
            let bulk = NegotiatedConnection::connect_bulk(
                connect_local(&config.runtime.socket()).await.unwrap(),
                VersionInfo::default(),
                declaration(),
                handle.clone(),
                Instant::now() + Duration::from_secs(3),
            )
            .await
            .unwrap();
            let (bulk_read, bulk_write) = bulk.into_parts();
            let bytes = BulkChannel::from_parts(bulk_read, bulk_write)
                .unwrap()
                .receive(
                    Vec::new(),
                    handle.descriptor.clone(),
                    BulkTransferLimits {
                        max_bytes: rpc::MAX_DOCUMENT_BULK_BYTES,
                        idle_timeout: Duration::from_secs(3),
                    },
                    std::future::pending(),
                )
                .await
                .unwrap();
            let subscribed: DocumentSubscribed = serde_json::from_slice(&bytes).unwrap();
            let snapshot: DocumentSnapshot = subscribed.snapshot;
            assert_eq!(snapshot.sequence, 1);
            assert_eq!(snapshot.durable_through, 1);
            assert_eq!(snapshot.epoch.as_str(), ready["epoch"].as_str().unwrap());
            assert_eq!(
                snapshot.document.panels[&PanelId::new("saved").unwrap()].title,
                "restored"
            );
            let mutation = DocumentMutation {
                epoch: snapshot.epoch,
                base_sequence: 1,
                key: OperationKey {
                    client: ClientId::new("boot-client").unwrap(),
                    counter: 1,
                },
                batch: Batch {
                    operations: vec![Operation::SetTitle {
                        id: PanelId::new("saved").unwrap(),
                        title: "must reject".into(),
                    }],
                    discard: BTreeSet::new(),
                },
            };
            let Reply::Ok(value) = call(
                &mut read,
                &mut write,
                2,
                rpc::APPLY,
                serde_json::to_value(mutation).unwrap(),
            )
            .await
            else {
                panic!("expected typed rejection")
            };
            assert!(
                matches!(serde_json::from_value::<DocumentRpcResult<cate_protocol::DocumentAck>>(value).unwrap(),DocumentRpcResult::Rejected(DocumentCommandError::InvalidBatch(reason)) if reason.contains("workspace-relative file path"))
            );
            // A competing process cannot announce readiness or replace the socket.
            let mut duplicate = Process::spawn(&config);
            assert!(!duplicate.exited().await.success());
            let mut announcement = String::new();
            duplicate
                .0
                .stdout
                .take()
                .unwrap()
                .read_to_string(&mut announcement)
                .unwrap();
            assert!(announcement.is_empty());
            assert!(process.0.try_wait().unwrap().is_none());
            process.signal(signal);
            assert!(process.exited().await.success());
            assert!(!config.runtime.socket().exists());
            assert!(
                !config.runtime.status_file().exists(),
                "partial composition must not publish full workspace readiness"
            );
            let reacquired = config.acquire_local_endpoint().unwrap();
            drop(reacquired);
        }
        assert!(
            fs::read_dir(config.runtime.workspace())
                .unwrap()
                .next()
                .is_none()
        );
    });
}

#[test]
fn native_boot_cleans_private_state_staging_only_after_writer_admission() {
    use std::os::unix::fs::OpenOptionsExt;

    run(async {
        let (_fixture, config) = fixture();
        let current = config.acquire_local_endpoint().unwrap();
        let directory = current.paths().directory();
        let staging = directory.join(".cate-state.tmp-abc-1");
        let retained = directory.join("record.json.corrupt-abc-1");
        let nested = directory.join("separate-owner");
        fs::create_dir(&nested).unwrap();
        let nested_staging = nested.join(".cate-state.tmp-abc-1");
        for path in [&staging, &retained, &nested_staging] {
            fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(path)
                .unwrap();
        }

        let mut competing = Process::spawn(&config);
        assert!(!competing.exited().await.success());
        assert!(staging.exists());
        drop(current);

        let mut accepted = Process::spawn(&config);
        accepted.ready().await;
        assert!(!staging.exists());
        assert!(retained.exists());
        assert!(nested_staging.exists());
        accepted.signal(rustix::process::Signal::TERM);
        assert!(accepted.exited().await.success());
    });
}

#[test]
fn failed_security_startup_preserves_evidence_and_releases_the_endpoint() {
    run(async {
        let (_fixture, config) = fixture();
        let endpoint = config.acquire_local_endpoint().unwrap();
        let devices = endpoint.paths().directory().join("devices.json");
        fs::write(&devices, b"invalid security evidence").unwrap();
        fs::set_permissions(&devices, fs::Permissions::from_mode(0o600)).unwrap();
        drop(endpoint);
        let mut process = Process::spawn(&config);
        assert!(!process.exited().await.success());
        let mut announcement = String::new();
        process
            .0
            .stdout
            .take()
            .unwrap()
            .read_to_string(&mut announcement)
            .unwrap();
        assert!(announcement.is_empty());
        assert_eq!(fs::read(&devices).unwrap(), b"invalid security evidence");
        assert!(!config.runtime.socket().exists());
        let acquired = config.acquire_local_endpoint().unwrap();
        drop(acquired);
    });
}

#[test]
fn injected_guards_enable_document_writes_and_shutdown_durably_flushes_them() {
    run(async {
        let (_fixture, config) = fixture();
        let runtime = config.start_local(Arc::new(TestGuard)).await.unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let (mut read, mut write) = connect(&config, true).await;
        let Reply::Ok(value) = call(
            &mut read,
            &mut write,
            1,
            rpc::SNAPSHOT,
            serde_json::Value::Null,
        )
        .await
        else {
            panic!("snapshot failed")
        };
        let DocumentRpcResult::<DocumentSnapshot>::Value(before) =
            serde_json::from_value(value).unwrap()
        else {
            panic!("expected inline snapshot")
        };
        let mutation = DocumentMutation {
            epoch: before.epoch,
            base_sequence: 0,
            key: OperationKey {
                client: ClientId::new("guarded-writer").unwrap(),
                counter: 1,
            },
            batch: create(),
        };
        let Reply::Ok(value) = call(
            &mut read,
            &mut write,
            2,
            rpc::APPLY,
            serde_json::to_value(mutation).unwrap(),
        )
        .await
        else {
            panic!("mutation failed")
        };
        assert!(
            matches!(serde_json::from_value::<DocumentRpcResult<cate_protocol::DocumentAck>>(value).unwrap(),DocumentRpcResult::Value(ack) if ack.sequence == 1)
        );
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
        assert!(!config.runtime.socket().exists());
        let restored = config
            .acquire_local_endpoint()
            .unwrap()
            .start_document(Arc::new(TestGuard))
            .await
            .unwrap();
        let snapshot = restored.handle.snapshot().await.unwrap();
        assert_eq!(snapshot.sequence, 1);
        assert_eq!(snapshot.durable_through, 1);
        assert_eq!(
            snapshot.client_counters[&ClientId::new("guarded-writer").unwrap()],
            1
        );
        restored.handle.shutdown().await.unwrap();
        restored.task.await.unwrap().unwrap();
        drop(restored.handle);
        drop(restored.endpoint);
    });
}

#[test]
fn document_owner_failure_stops_the_composed_server_and_releases_its_endpoint() {
    run(async {
        struct BrokenGuard;
        impl DocumentGuard for BrokenGuard {
            fn check(&self, _: Change<'_>) -> Result<(), DocumentError> {
                panic!("injected document owner failure");
            }
        }
        let (_fixture, config) = fixture();
        let runtime = config.start_local(Arc::new(BrokenGuard)).await.unwrap();
        let serving = tokio::spawn(runtime.serve(std::future::pending()));
        let (mut read, mut write) = connect(&config, true).await;
        let Reply::Ok(value) = call(
            &mut read,
            &mut write,
            1,
            rpc::SNAPSHOT,
            serde_json::Value::Null,
        )
        .await
        else {
            panic!("snapshot failed")
        };
        let DocumentRpcResult::<DocumentSnapshot>::Value(before) =
            serde_json::from_value(value).unwrap()
        else {
            panic!("expected snapshot")
        };
        write
            .enqueue(&Frame::Control(Message::Request {
                id: 2,
                method: rpc::APPLY.into(),
                params: serde_json::to_value(DocumentMutation {
                    epoch: before.epoch,
                    base_sequence: 0,
                    key: OperationKey {
                        client: ClientId::new("failed-writer").unwrap(),
                        counter: 1,
                    },
                    batch: create(),
                })
                .unwrap(),
            }))
            .unwrap();
        write.flush().await.unwrap();
        assert!(serving.await.unwrap().is_err());
        assert!(!config.runtime.socket().exists());
        let reacquired = config.acquire_local_endpoint().unwrap();
        drop(reacquired);
    });
}

#[test]
fn executable_commits_stateless_picker_canvas_edits_and_rejects_invalid_panel_fields() {
    run(async {
        let (_fixture, config) = fixture();
        let mut process = Process::spawn(&config);
        let readiness = process.ready().await;
        assert_eq!(
            readiness["document_mutations"]["panel_kinds"],
            serde_json::json!([
                "terminal", "editor", "browser", "review", "canvas", "surface"
            ])
        );
        let (mut read, mut write) = connect(&config, true).await;
        let Reply::Ok(value) = call(
            &mut read,
            &mut write,
            1,
            rpc::SNAPSHOT,
            serde_json::Value::Null,
        )
        .await
        else {
            panic!("snapshot failed")
        };
        let DocumentRpcResult::<DocumentSnapshot>::Value(initial) =
            serde_json::from_value(value).unwrap()
        else {
            panic!("expected initial snapshot")
        };
        let id = PanelId::new("saved").unwrap();
        let child = PanelId::new("child").unwrap();
        let canvas = cate_model::CanvasId::new("canvas").unwrap();
        let record = |kind, canvas| Panel {
            kind,
            title: "picker".into(),
            canvas,
            worktree: None,
            fields: BTreeMap::new(),
        };
        let mut invalid = record(PanelKind::Surface, None);
        invalid
            .fields
            .insert("unknown".into(), serde_json::json!(true));
        let mut invalid_editor = record(PanelKind::Editor, None);
        invalid_editor.fields.insert(
            "filePath".into(),
            serde_json::to_value(cate_model::FilePath::Utf8("../outside.md".into())).unwrap(),
        );
        let tab = || PlacementTarget::Tab {
            stack: DockId::new("main").unwrap(),
            index: 1,
        };
        let operations = vec![
            (
                Operation::CreatePanel {
                    id: id.clone(),
                    panel: record(PanelKind::Surface, None),
                    target: PlacementTarget::Window {
                        window: WindowId::main(),
                        stack: DockId::new("main").unwrap(),
                    },
                },
                None,
            ),
            (
                Operation::ReplacePanel {
                    id: id.clone(),
                    panel: record(PanelKind::Canvas, Some(canvas.clone())),
                },
                None,
            ),
            (
                Operation::CreatePanel {
                    id: child.clone(),
                    panel: record(PanelKind::Surface, None),
                    target: PlacementTarget::CanvasNode {
                        canvas,
                        node: cate_model::NodeId::new("node").unwrap(),
                        stack: DockId::new("node-stack").unwrap(),
                        rect: cate_model::Rect {
                            x: 10.0,
                            y: 20.0,
                            width: 540.0,
                            height: 500.0,
                        },
                    },
                },
                None,
            ),
            (
                Operation::ReplacePanel {
                    id: id.clone(),
                    panel: record(PanelKind::Surface, None),
                },
                Some("nonempty canvas"),
            ),
            (Operation::RemovePanel { id: child }, None),
            (
                Operation::ReplacePanel {
                    id: id.clone(),
                    panel: record(PanelKind::Surface, None),
                },
                None,
            ),
            (
                Operation::CreatePanel {
                    id: PanelId::new("unavailable").unwrap(),
                    panel: invalid_editor,
                    target: tab(),
                },
                Some("workspace-relative file path"),
            ),
            (
                Operation::CreatePanel {
                    id: PanelId::new("unavailable").unwrap(),
                    panel: invalid,
                    target: tab(),
                },
                Some("declares no fields"),
            ),
            (
                Operation::SetTitle {
                    id: id.clone(),
                    title: "after rejections".into(),
                },
                None,
            ),
        ];
        let mut sequence = 0;
        for (index, (operation, rejection)) in operations.into_iter().enumerate() {
            let request = DocumentMutation {
                epoch: initial.epoch.clone(),
                base_sequence: sequence,
                key: OperationKey {
                    client: ClientId::new("stateless-writer").unwrap(),
                    counter: sequence + 1,
                },
                batch: Batch {
                    operations: vec![operation],
                    discard: BTreeSet::new(),
                },
            };
            let Reply::Ok(value) = call(
                &mut read,
                &mut write,
                index as u64 + 2,
                rpc::APPLY,
                serde_json::to_value(request).unwrap(),
            )
            .await
            else {
                panic!("expected typed result")
            };
            let result: DocumentRpcResult<cate_protocol::DocumentAck> =
                serde_json::from_value(value).unwrap();
            if let Some(reason) = rejection {
                assert!(
                    matches!(result,DocumentRpcResult::Rejected(DocumentCommandError::InvalidBatch(message)) if message.contains(reason))
                );
            } else {
                sequence += 1;
                assert!(matches!(result,DocumentRpcResult::Value(ack) if ack.sequence==sequence));
            }
        }
        assert_eq!(sequence, 6);
        process.signal(rustix::process::Signal::TERM);
        assert!(process.exited().await.success());
        let mut restarted = Process::spawn(&config);
        let next = restarted.ready().await;
        assert_ne!(next["epoch"], readiness["epoch"]);
        let (mut read, mut write) = connect(&config, true).await;
        let Reply::Ok(value) = call(
            &mut read,
            &mut write,
            1,
            rpc::SNAPSHOT,
            serde_json::Value::Null,
        )
        .await
        else {
            panic!("restored snapshot failed")
        };
        let DocumentRpcResult::<DocumentSnapshot>::Value(snapshot) =
            serde_json::from_value(value).unwrap()
        else {
            panic!("expected snapshot")
        };
        assert_eq!(snapshot.sequence, 6);
        assert_eq!(snapshot.durable_through, 6);
        assert_eq!(snapshot.document.panels.len(), 1);
        assert!(snapshot.document.canvases.is_empty());
        assert_eq!(snapshot.document.panels[&id].kind, PanelKind::Surface);
        assert_eq!(snapshot.document.panels[&id].title, "after rejections");
        assert_eq!(
            snapshot.document.placements().unwrap()[&id],
            cate_model::Placement::Window {
                window: WindowId::main(),
                stack: DockId::new("main").unwrap(),
                index: 0
            }
        );
        restarted.signal(rustix::process::Signal::INT);
        assert!(restarted.exited().await.success());
        assert!(!config.runtime.socket().exists());
    });
}

#[test]
fn executable_persists_resized_mini_docks_and_closes_a_detached_window_with_all_contents() {
    run(async {
        let (_fixture, config) = fixture();
        let mut process = Process::spawn(&config);
        let ready = process.ready().await;
        let (mut read, mut write) = connect(&config, true).await;
        let Reply::Ok(value) = call(
            &mut read,
            &mut write,
            1,
            rpc::SNAPSHOT,
            serde_json::Value::Null,
        )
        .await
        else {
            panic!("snapshot failed")
        };
        let DocumentRpcResult::<DocumentSnapshot>::Value(initial) =
            serde_json::from_value(value).unwrap()
        else {
            panic!("expected snapshot")
        };
        let canvas = cate_model::CanvasId::new("canvas").unwrap();
        let detached = WindowId::new("detached").unwrap();
        let id = |value: &str| PanelId::new(value).unwrap();
        let dock = |value: &str| DockId::new(value).unwrap();
        let record = |kind, canvas| Panel {
            kind,
            title: "layout".into(),
            canvas,
            worktree: None,
            fields: BTreeMap::new(),
        };
        let operations = vec![
            (
                Operation::CreatePanel {
                    id: id("owner"),
                    panel: record(PanelKind::Canvas, Some(canvas.clone())),
                    target: PlacementTarget::Window {
                        window: detached.clone(),
                        stack: dock("window"),
                    },
                },
                true,
            ),
            (
                Operation::CreatePanel {
                    id: id("a"),
                    panel: record(PanelKind::Surface, None),
                    target: PlacementTarget::CanvasNode {
                        canvas: canvas.clone(),
                        node: cate_model::NodeId::new("node").unwrap(),
                        stack: dock("a"),
                        rect: cate_model::Rect {
                            x: 0.0,
                            y: 0.0,
                            width: 1000.0,
                            height: 700.0,
                        },
                    },
                },
                true,
            ),
            (
                Operation::CreatePanel {
                    id: id("b"),
                    panel: record(PanelKind::Surface, None),
                    target: PlacementTarget::Split {
                        stack: dock("a"),
                        new_stack: dock("b"),
                        split: dock("split"),
                        axis: cate_model::Axis::Horizontal,
                        ratio: 0.5,
                        before: false,
                    },
                },
                true,
            ),
            (
                Operation::SetSplitRatios {
                    split: dock("split"),
                    ratios: vec![f64::MAX, f64::MAX],
                },
                true,
            ),
            (
                Operation::SetSplitRatios {
                    split: dock("split"),
                    ratios: vec![3.0, 1.0],
                },
                true,
            ),
            (
                Operation::CreatePanel {
                    id: id("c"),
                    panel: record(PanelKind::Surface, None),
                    target: PlacementTarget::Split {
                        stack: dock("split"),
                        new_stack: dock("c"),
                        split: dock("unused"),
                        axis: cate_model::Axis::Horizontal,
                        ratio: 0.8,
                        before: false,
                    },
                },
                true,
            ),
            (
                Operation::SetSplitRatios {
                    split: dock("split"),
                    ratios: vec![1.0, 1.0],
                },
                false,
            ),
            (
                Operation::CloseWindow {
                    window: WindowId::main(),
                },
                false,
            ),
            (
                Operation::AddRelation {
                    id: cate_model::RelationId::new("linked").unwrap(),
                    relation: cate_model::Relation {
                        from: id("a"),
                        to: id("b"),
                        kind: cate_model::RelationKind::Context,
                        label: None,
                        from_side: None,
                        to_side: None,
                        waypoint: None,
                    },
                },
                true,
            ),
        ];
        let mut sequence = 0;
        for (index, (operation, accepted)) in operations.into_iter().enumerate() {
            let mutation = DocumentMutation {
                epoch: initial.epoch.clone(),
                base_sequence: sequence,
                key: OperationKey {
                    client: ClientId::new("layout-writer").unwrap(),
                    counter: sequence + 1,
                },
                batch: Batch {
                    operations: vec![operation],
                    discard: BTreeSet::new(),
                },
            };
            let Reply::Ok(value) = call(
                &mut read,
                &mut write,
                index as u64 + 2,
                rpc::APPLY,
                serde_json::to_value(mutation).unwrap(),
            )
            .await
            else {
                panic!("expected typed result")
            };
            let result: DocumentRpcResult<cate_protocol::DocumentAck> =
                serde_json::from_value(value).unwrap();
            if accepted {
                sequence += 1;
                assert!(matches!(result,DocumentRpcResult::Value(ack)if ack.sequence==sequence));
            } else {
                assert!(matches!(
                    result,
                    DocumentRpcResult::Rejected(DocumentCommandError::InvalidBatch(_))
                ));
            }
        }
        assert_eq!(sequence, 7);
        process.signal(rustix::process::Signal::TERM);
        assert!(process.exited().await.success());
        let mut restarted = Process::spawn(&config);
        let next = restarted.ready().await;
        assert_ne!(ready["epoch"], next["epoch"]);
        let (mut read, mut write) = connect(&config, true).await;
        let Reply::Ok(value) = call(
            &mut read,
            &mut write,
            1,
            rpc::SNAPSHOT,
            serde_json::Value::Null,
        )
        .await
        else {
            panic!("snapshot failed")
        };
        let DocumentRpcResult::<DocumentSnapshot>::Value(restored) =
            serde_json::from_value(value).unwrap()
        else {
            panic!("expected snapshot")
        };
        assert_eq!(restored.durable_through, 7);
        assert!(restored.document.windows.contains_key(&detached));
        let cate_model::Dock::Split {
            id: split,
            ratios,
            children,
            ..
        } = &restored.document.canvases[&canvas].nodes[&cate_model::NodeId::new("node").unwrap()]
            .dock
        else {
            panic!("expected mini dock split")
        };
        assert_eq!(split, &dock("split"));
        assert_eq!(children.len(), 3);
        // Same-direction splits make every sibling equal, like legacy.
        for (actual, expected) in ratios.iter().zip([1.0 / 3.0; 3]) {
            assert!((actual - expected).abs() < 1e-12);
        }
        let close = DocumentMutation {
            epoch: restored.epoch,
            base_sequence: 7,
            key: OperationKey {
                client: ClientId::new("layout-writer").unwrap(),
                counter: 8,
            },
            batch: Batch {
                operations: vec![Operation::CloseWindow { window: detached }],
                discard: BTreeSet::new(),
            },
        };
        let Reply::Ok(value) = call(
            &mut read,
            &mut write,
            2,
            rpc::APPLY,
            serde_json::to_value(close).unwrap(),
        )
        .await
        else {
            panic!("close failed")
        };
        assert!(
            matches!(serde_json::from_value::<DocumentRpcResult<cate_protocol::DocumentAck>>(value).unwrap(),DocumentRpcResult::Value(ack)if ack.sequence==8)
        );
        let Reply::Ok(value) = call(
            &mut read,
            &mut write,
            3,
            rpc::FLUSH,
            serde_json::Value::Null,
        )
        .await
        else {
            panic!("flush failed")
        };
        assert_eq!(
            serde_json::from_value::<DocumentRpcResult<u64>>(value).unwrap(),
            DocumentRpcResult::Value(8)
        );
        let Reply::Ok(value) = call(
            &mut read,
            &mut write,
            4,
            rpc::SNAPSHOT,
            serde_json::Value::Null,
        )
        .await
        else {
            panic!("snapshot failed")
        };
        let DocumentRpcResult::<DocumentSnapshot>::Value(closed) =
            serde_json::from_value(value).unwrap()
        else {
            panic!("expected snapshot")
        };
        assert_eq!(closed.document.windows.len(), 1);
        assert!(closed.document.windows[&WindowId::main()].dock.is_none());
        assert!(closed.document.panels.is_empty());
        assert!(closed.document.canvases.is_empty());
        assert!(closed.document.relations.is_empty());
        restarted.signal(rustix::process::Signal::INT);
        assert!(restarted.exited().await.success());
    });
}

#[test]
fn executable_advertises_and_restores_idle_terminal_panels_without_starting_programs() {
    run(async {
        use cate_protocol::{RpcMethod, terminal_rpc};
        let (_fixture, config) = fixture();
        for restart in [false, true] {
            let mut process = Process::spawn(&config);
            let ready = process.ready().await;
            assert_eq!(
                ready["document_mutations"]["panel_kinds"],
                serde_json::json!([
                    "terminal", "editor", "browser", "review", "canvas", "surface"
                ])
            );
            let (mut read, mut write) = connect(&config, true).await;
            let Reply::Ok(value) = call(
                &mut read,
                &mut write,
                1,
                rpc::SNAPSHOT,
                serde_json::Value::Null,
            )
            .await
            else {
                panic!("snapshot")
            };
            let DocumentRpcResult::<DocumentSnapshot>::Value(snapshot) =
                serde_json::from_value(value).unwrap()
            else {
                panic!("inline snapshot")
            };
            let id = PanelId::new("idle-terminal").unwrap();
            assert_eq!(snapshot.document.panels.contains_key(&id), restart);
            if !restart {
                let mut batch = create();
                let Operation::CreatePanel {
                    id: panel_id,
                    panel,
                    ..
                } = &mut batch.operations[0]
                else {
                    unreachable!()
                };
                *panel_id = id.clone();
                panel.kind = PanelKind::Terminal;
                let mutation = DocumentMutation {
                    epoch: snapshot.epoch,
                    base_sequence: 0,
                    key: OperationKey {
                        client: ClientId::new("terminal-boot").unwrap(),
                        counter: 1,
                    },
                    batch,
                };
                let Reply::Ok(value) = call(
                    &mut read,
                    &mut write,
                    2,
                    rpc::APPLY,
                    serde_json::to_value(mutation).unwrap(),
                )
                .await
                else {
                    panic!("apply")
                };
                assert!(matches!(
                    serde_json::from_value::<DocumentRpcResult<cate_protocol::DocumentAck>>(value)
                        .unwrap(),
                    DocumentRpcResult::Value(_)
                ));
            }
            let Reply::Ok(value) = call(
                &mut read,
                &mut write,
                3,
                terminal_rpc::LIST,
                serde_json::Value::Null,
            )
            .await
            else {
                panic!("catalog")
            };
            assert!(
                terminal_rpc::List::decode_output(value)
                    .unwrap()
                    .terminals
                    .is_empty()
            );
            drop((read, write));
            process.signal(rustix::process::Signal::TERM);
            assert!(process.exited().await.success());
        }
    });
}

#[test]
fn executable_restores_browser_tabs_and_rejects_stale_navigation_intents() {
    use cate_model::{
        BROWSER_NEW_TAB_URL, BrowserPanelState, BrowserTabOperation, BrowserViewport,
    };
    use cate_protocol::browser_data_rpc::{BrowserPageTarget, ClaimPage, PageDriverLease};
    run(Box::pin(async {
        let (_fixture, config) = fixture();
        let id = PanelId::new("browser").unwrap();
        let client = ClientId::new("browser-boot").unwrap();
        for restart in [false, true] {
            let mut process = Process::spawn(&config);
            let ready = process.ready().await;
            assert_eq!(
                ready["document_mutations"]["panel_kinds"],
                serde_json::json!([
                    "terminal", "editor", "browser", "review", "canvas", "surface"
                ])
            );
            let mut driver = declaration();
            driver.features.push("pageDriver".into());
            let (mut read, mut write) = connect_as(&config, Some(driver)).await;
            let mut wire = 0;
            let DocumentRpcResult::Value(snapshot) =
                lifecycle_call::<rpc::Snapshot>(&mut read, &mut write, &mut wire, &()).await
            else {
                panic!("expected browser fixture snapshot");
            };
            let edit = |operation| Operation::EditBrowser {
                id: id.clone(),
                operation,
            };
            let title = |lease: &PageDriverLease, title| edit(lease.title_operation(title));
            let mutate = |snapshot: &DocumentSnapshot, counter, operations| DocumentMutation {
                epoch: snapshot.epoch.clone(),
                base_sequence: snapshot.sequence,
                key: OperationKey {
                    client: client.clone(),
                    counter,
                },
                batch: Batch {
                    operations,
                    discard: BTreeSet::new(),
                },
            };
            if !restart {
                let mutation = DocumentMutation {
                    epoch: snapshot.epoch.clone(),
                    base_sequence: snapshot.sequence,
                    key: OperationKey {
                        client: client.clone(),
                        counter: 1,
                    },
                    batch: Batch {
                        operations: vec![
                            Operation::CreatePanel {
                                id: id.clone(),
                                panel: Panel {
                                    kind: PanelKind::Browser,
                                    title: "Browser".into(),
                                    canvas: None,
                                    worktree: None,
                                    fields: BTreeMap::from([(
                                        "url".into(),
                                        serde_json::json!("https://example.test/first"),
                                    )]),
                                },
                                target: PlacementTarget::Window {
                                    window: WindowId::main(),
                                    stack: DockId::new("main").unwrap(),
                                },
                            },
                            edit(BrowserTabOperation::Open { url: None }),
                            edit(BrowserTabOperation::SetPinned {
                                tab: 2,
                                pinned: true,
                            }),
                            edit(BrowserTabOperation::Navigate {
                                tab: 2,
                                expected_navigation: 0,
                                url: "https://example.test/second".into(),
                            }),
                            edit(BrowserTabOperation::Navigate {
                                tab: 1,
                                expected_navigation: 0,
                                url: "https://example.test/first".into(),
                            }),
                            edit(BrowserTabOperation::SetViewport {
                                expected: BrowserViewport::Compact,
                                viewport: BrowserViewport::Mobile,
                            }),
                        ],
                        discard: BTreeSet::new(),
                    },
                };
                assert!(matches!(
                    lifecycle_call::<rpc::Apply>(&mut read, &mut write, &mut wire, &mutation).await,
                    DocumentRpcResult::Value(_)
                ));
                let DocumentRpcResult::Value(current) =
                    lifecycle_call::<rpc::Snapshot>(&mut read, &mut write, &mut wire, &()).await
                else {
                    panic!("missing opened browser state")
                };
                let target = BrowserPageTarget::capture(&current, &id, 2).unwrap();
                let lease =
                    lifecycle_call::<ClaimPage>(&mut read, &mut write, &mut wire, &target).await;
                let invalid_viewport = mutate(
                    &current,
                    2,
                    vec![edit(BrowserTabOperation::SetViewport {
                        expected: BrowserViewport::Mobile,
                        viewport: BrowserViewport::Custom {
                            width: 0,
                            height: 10,
                        },
                    })],
                );
                assert!(matches!(
                    lifecycle_call::<rpc::Apply>(&mut read, &mut write, &mut wire, &invalid_viewport).await,
                    DocumentRpcResult::Rejected(DocumentCommandError::InvalidBatch(reason))
                        if reason == "invalid browser viewport dimensions"
                ));

                let peer = ClientDeclaration {
                    public_key: vec![78],
                    name: "browser peer".into(),
                    ..declaration()
                };
                let (mut other, mut other_write) = connect_as(&config, Some(peer)).await;
                let mut other_wire = 0;
                let mut blank_navigation = mutate(
                    &current,
                    1,
                    vec![edit(BrowserTabOperation::Navigate {
                        tab: 2,
                        expected_navigation: 1,
                        url: "   ".into(),
                    })],
                );
                blank_navigation.key.client = ClientId::new("browser-peer-boot").unwrap();
                assert!(matches!(
                    lifecycle_call::<rpc::Apply>(&mut other, &mut other_write, &mut other_wire, &blank_navigation).await,
                    DocumentRpcResult::Rejected(DocumentCommandError::InvalidBatch(reason))
                        if reason == "invalid browser navigation URL"
                ));
                let DocumentRpcResult::Value(peer_snapshot) = lifecycle_call::<rpc::Snapshot>(
                    &mut other,
                    &mut other_write,
                    &mut other_wire,
                    &(),
                )
                .await
                else {
                    panic!("missing peer browser state")
                };
                assert_eq!(peer_snapshot.sequence, current.sequence);
                let peer_browser =
                    BrowserPanelState::from_panel(&peer_snapshot.document.panels[&id]).unwrap();
                assert_eq!(peer_browser.viewport, BrowserViewport::Mobile);
                assert_eq!(peer_browser.viewport.dimensions(), Some((390, 844)));

                let mutation = mutate(&current, 2, vec![title(&lease, Some("Second page".into()))]);
                assert!(matches!(
                    lifecycle_call::<rpc::Apply>(&mut other, &mut other_write, &mut other_wire, &mutation).await,
                    DocumentRpcResult::Rejected(DocumentCommandError::InvalidBatch(reason))
                        if reason == "browser title requires a single update from the current page driver"
                ));
                let mixed = mutate(
                    &current,
                    2,
                    vec![
                        title(&lease, Some("Mixed title".into())),
                        edit(BrowserTabOperation::Select { tab: 1 }),
                    ],
                );
                assert!(matches!(
                    lifecycle_call::<rpc::Apply>(&mut read, &mut write, &mut wire, &mixed).await,
                    DocumentRpcResult::Rejected(DocumentCommandError::InvalidBatch(_))
                ));
                for replayed in [false, true] {
                    assert!(matches!(
                        lifecycle_call::<rpc::Apply>(&mut read, &mut write, &mut wire, &mutation).await,
                        DocumentRpcResult::Value(ack) if ack.replayed == replayed
                    ));
                }
            }
            let DocumentRpcResult::Value(current) =
                lifecycle_call::<rpc::Snapshot>(&mut read, &mut write, &mut wire, &()).await
            else {
                panic!("expected persisted browser snapshot");
            };
            let state = BrowserPanelState::from_panel(&current.document.panels[&id]).unwrap();
            assert_eq!(state.viewport, BrowserViewport::Mobile);
            assert_eq!(state.viewport.dimensions(), Some((390, 844)));
            assert_eq!(
                state.tabs.iter().map(|tab| tab.id).collect::<Vec<_>>(),
                [2, 1]
            );
            assert_eq!(state.active_tab, 2);
            assert_eq!(state.tabs[0].url, "https://example.test/second");
            assert_eq!(state.tabs[0].navigation, 1);
            assert!(state.tabs[0].pinned);
            assert_eq!(state.tabs[0].title.as_deref(), Some("Second page"));
            assert_eq!(state.tabs[1].url, "https://example.test/first");
            assert_eq!(state.tabs[1].navigation, 1);
            assert_eq!(state.tabs[1].title, None);

            if restart {
                let target = BrowserPageTarget::capture(&current, &id, 2).unwrap();
                let lease =
                    lifecycle_call::<ClaimPage>(&mut read, &mut write, &mut wire, &target).await;
                // Rejected mutations do not consume the client's next counter.
                let mutate = |operations| mutate(&current, 3, operations);
                for (expected, viewport, reason) in [
                    (
                        BrowserViewport::Compact,
                        BrowserViewport::Desktop,
                        "browser viewport changed",
                    ),
                    (
                        BrowserViewport::Mobile,
                        BrowserViewport::Custom {
                            width: 0,
                            height: 900,
                        },
                        "invalid browser viewport dimensions",
                    ),
                ] {
                    let change = mutate(vec![edit(BrowserTabOperation::SetViewport {
                        expected,
                        viewport,
                    })]);
                    assert!(matches!(
                        lifecycle_call::<rpc::Apply>(&mut read, &mut write, &mut wire, &change).await,
                        DocumentRpcResult::Rejected(DocumentCommandError::InvalidBatch(message)) if message == reason
                    ));
                }
                let stale = mutate(vec![edit(BrowserTabOperation::Navigate {
                    tab: 2,
                    expected_navigation: 0,
                    url: "https://example.test/stale".into(),
                })]);
                assert!(matches!(
                    lifecycle_call::<rpc::Apply>(&mut read, &mut write, &mut wire, &stale).await,
                    DocumentRpcResult::Rejected(DocumentCommandError::InvalidBatch(reason))
                        if reason == "browser navigation changed"
                ));
                let mut wrong_generation = lease.clone();
                wrong_generation.generation += 1;
                let stale_title = mutate(vec![title(
                    &wrong_generation,
                    Some("Stale page title".into()),
                )]);
                assert!(matches!(
                    lifecycle_call::<rpc::Apply>(&mut read, &mut write, &mut wire, &stale_title).await,
                    DocumentRpcResult::Rejected(DocumentCommandError::InvalidBatch(reason))
                        if reason == "browser title requires a single update from the current page driver"
                ));
                let invalid_title = mutate(vec![title(&lease, Some("a".repeat(1025)))]);
                assert!(matches!(
                    lifecycle_call::<rpc::Apply>(&mut read, &mut write, &mut wire, &invalid_title).await,
                    DocumentRpcResult::Rejected(DocumentCommandError::InvalidBatch(reason))
                        if reason == "invalid browser tab title"
                ));
                let old_operation = serde_json::from_value(serde_json::json!({
                    "kind": "setTitle", "tab": 2, "expectedNavigation": 1, "title": "Old title"
                }))
                .unwrap();
                let unleased = mutate(vec![edit(old_operation)]);
                assert!(matches!(
                    lifecycle_call::<rpc::Apply>(&mut read, &mut write, &mut wire, &unleased).await,
                    DocumentRpcResult::Rejected(DocumentCommandError::InvalidBatch(reason))
                        if reason == "browser title requires a single update from the current page driver"
                ));
                let invalid_url = mutate(vec![edit(BrowserTabOperation::Navigate {
                    tab: 2,
                    expected_navigation: 1,
                    url: "javascript:alert(1)".into(),
                })]);
                assert!(matches!(
                    lifecycle_call::<rpc::Apply>(&mut read, &mut write, &mut wire, &invalid_url).await,
                    DocumentRpcResult::Rejected(DocumentCommandError::InvalidBatch(reason))
                        if reason == "invalid browser navigation URL"
                ));
                let mut replacement = current.document.panels[&id].clone();
                replacement.fields.clear();
                let replace = mutate(vec![Operation::ReplacePanel {
                    id: id.clone(),
                    panel: replacement,
                }]);
                assert!(matches!(
                    lifecycle_call::<rpc::Apply>(&mut read, &mut write, &mut wire, &replace).await,
                    DocumentRpcResult::Rejected(DocumentCommandError::InvalidBatch(reason))
                        if reason == "browser tab fields require a browser operation"
                ));
                let close = mutate(vec![
                    edit(BrowserTabOperation::Select { tab: 1 }),
                    edit(BrowserTabOperation::Close { tab: 2 }),
                    edit(BrowserTabOperation::Close { tab: 1 }),
                    edit(BrowserTabOperation::SetViewport {
                        expected: BrowserViewport::Mobile,
                        viewport: BrowserViewport::Custom {
                            width: 800,
                            height: 600,
                        },
                    }),
                ]);
                assert!(matches!(
                    lifecycle_call::<rpc::Apply>(&mut read, &mut write, &mut wire, &close).await,
                    DocumentRpcResult::Value(_)
                ));
                let DocumentRpcResult::Value(closed) =
                    lifecycle_call::<rpc::Snapshot>(&mut read, &mut write, &mut wire, &()).await
                else {
                    panic!("expected final browser snapshot");
                };
                let state = BrowserPanelState::from_panel(&closed.document.panels[&id]).unwrap();
                assert_eq!(state.active_tab, 3);
                assert_eq!(state.tabs.len(), 1);
                assert_eq!(state.tabs[0].url, BROWSER_NEW_TAB_URL);
                assert_eq!(state.viewport.dimensions(), Some((800, 600)));
            }
            drop((read, write));
            process.signal(rustix::process::Signal::TERM);
            assert!(process.exited().await.success());
        }
    }));
}

#[test]
#[ignore = "bounded native PTY child entry point used by the executable lifecycle test"]
fn session_rpc_child_fixture() {
    use std::io::{IsTerminal, Write};
    let Some(marker) = std::env::var_os("CATE_SESSION_MARKER") else {
        return;
    };
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(10));
        std::process::exit(3);
    });
    assert!(std::io::stdin().is_terminal());
    let mut termios = rustix::termios::tcgetattr(std::io::stdin()).unwrap();
    termios.make_raw();
    rustix::termios::tcsetattr(
        std::io::stdin(),
        rustix::termios::OptionalActions::Now,
        &termios,
    )
    .unwrap();
    let caller_token_valid = std::env::var("CATE_TOKEN")
        .ok()
        .and_then(cate_protocol::CallerToken::parse)
        .is_some();
    let cli = std::env::var_os("CATE_TEST_CLI").expect("injected Cargo CLI artifact");
    let output = Command::new(&cli)
        .args(["panels", "list", "--json"])
        .output()
        .unwrap();
    assert!(output.status.success(), "caller CLI failed");
    let page: cate_protocol::external_api::PanelsReply =
        serde_json::from_slice(&output.stdout).expect("typed CLI panel page");
    let selected = Command::new(&cli)
        .args([
            "panels",
            "target",
            "--target",
            page.panels[0].id.as_str(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(selected.status.success(), "CLI target selection failed");
    let selected: cate_protocol::external_api::TargetChanged =
        serde_json::from_slice(&selected.stdout).unwrap();
    assert_eq!(selected.state.target.as_ref(), Some(&page.panels[0].id));
    let inspected = Command::new(&cli)
        .args(["panels", "get", "--json"])
        .output()
        .unwrap();
    assert!(inspected.status.success(), "CLI sticky inspection failed");
    let inspected: cate_protocol::external_api::PanelReply =
        serde_json::from_slice(&inspected.stdout).unwrap();
    assert!(
        matches!(&inspected.resolution,cate_protocol::external_api::PanelResolution::Resolved { panel,source: cate_protocol::external_api::TargetSource::Sticky } if panel.id == page.panels[0].id)
    );
    fs::write(
        std::path::PathBuf::from(&marker).with_extension("target"),
        serde_json::to_vec(&inspected).unwrap(),
    )
    .unwrap();
    let cleared = Command::new(cli)
        .args(["panels", "target", "--clear", "--json"])
        .output()
        .unwrap();
    assert!(cleared.status.success(), "CLI target clear failed");
    fs::write(
        std::path::PathBuf::from(&marker).with_extension("cli"),
        serde_json::to_vec(&page).unwrap(),
    )
    .unwrap();
    fs::write(&marker,serde_json::to_vec(&serde_json::json!({"pid":std::process::id(),"cwd":std::env::current_dir().unwrap(),"home":std::env::var_os("HOME").is_some(),"caller_token_valid":caller_token_valid,"caller_socket":std::env::var("CATE_SOCKET").ok()})).unwrap()).unwrap();
    let mut bytes = vec![0; "standalone-λ\n".len()];
    std::io::stdin().read_exact(&mut bytes).unwrap();
    assert_eq!(bytes, "standalone-λ\n".as_bytes());
    let input = std::path::PathBuf::from(&marker).with_extension("input");
    let staged = input.with_extension("staging");
    fs::write(&staged, &bytes).unwrap();
    fs::rename(staged, input).unwrap();
    std::io::stdout().write_all("SEEN-λ".as_bytes()).unwrap();
    std::io::stdout().flush().unwrap();
    std::thread::sleep(Duration::from_secs(9));
}
async fn lifecycle_call<M: cate_protocol::RpcMethod>(
    read: &mut Reader,
    write: &mut Writer,
    wire: &mut u64,
    params: &M::Params,
) -> M::Output {
    loop {
        *wire += 1;
        match call(
            read,
            write,
            *wire,
            M::SPEC.name,
            serde_json::to_value(params).unwrap(),
        )
        .await
        {
            Reply::Ok(value) => return M::decode_output(value).unwrap(),
            Reply::Error(e) if e.code == RpcErrorCode::ResourceExhausted => {
                tokio::time::sleep(Duration::from_millis(5)).await
            }
            other => panic!("lifecycle RPC failed: {other:?}"),
        }
    }
}
async fn lifecycle_screen_bytes(
    config: &EngineConfig,
    handle: cate_protocol::BulkHandle,
) -> Vec<u8> {
    let connection = NegotiatedConnection::connect_bulk(
        connect_local(&config.runtime.socket()).await.unwrap(),
        VersionInfo::default(),
        declaration(),
        handle.clone(),
        Instant::now() + Duration::from_secs(3),
    )
    .await
    .unwrap();
    let (read, write) = connection.into_parts();
    BulkChannel::from_parts(read, write)
        .unwrap()
        .receive(
            Vec::new(),
            handle.descriptor,
            BulkTransferLimits {
                max_bytes: cate_protocol::terminal_screen::MAX_PACKET_BYTES as u64,
                idle_timeout: Duration::from_secs(3),
            },
            std::future::pending(),
        )
        .await
        .unwrap()
}
#[test]
fn executable_launches_a_real_terminal_retries_once_controls_it_and_returns_joined_stop_proof() {
    run(async {
        use cate_protocol::{
            RpcMethod, screen_rpc as screen, terminal_rpc as terminal,
            terminal_screen::{Packet, Size},
            trust_rpc as trust,
        };
        let (fixture, config) = fixture();
        let mut process = Process::spawn(&config);
        let ready = process.ready().await;
        let pid = process.0.id();
        let (mut read, mut write) = connect(&config, true).await;
        let mut wire = 0;
        let snapshot = lifecycle_call::<rpc::Snapshot>(&mut read, &mut write, &mut wire, &()).await;
        let DocumentRpcResult::Value(snapshot) = snapshot else {
            panic!("inline snapshot")
        };
        let mut batch = create();
        let Operation::CreatePanel { panel, .. } = &mut batch.operations[0] else {
            unreachable!()
        };
        panel.kind = PanelKind::Terminal;
        let mutation = DocumentMutation {
            epoch: snapshot.epoch,
            base_sequence: 0,
            key: OperationKey {
                client: ClientId::new("executable-launch").unwrap(),
                counter: 1,
            },
            batch,
        };
        assert!(matches!(
            lifecycle_call::<rpc::Apply>(&mut read, &mut write, &mut wire, &mutation).await,
            DocumentRpcResult::Value(_)
        ));
        let observed =
            lifecycle_call::<trust::Snapshot>(&mut read, &mut write, &mut wire, &()).await;
        lifecycle_call::<trust::Change>(
            &mut read,
            &mut write,
            &mut wire,
            &trust::TrustChange {
                expected: observed.cursor,
                trusted: true,
            },
        )
        .await;
        // The catalog defaults admit the CLI with panel read and control.
        let cate_protocol::runtime_rpc::WorkspaceSettingsFeed::Snapshot { values, .. } =
            lifecycle_call::<cate_protocol::runtime_rpc::WorkspaceSettings>(
                &mut read,
                &mut write,
                &mut wire,
                &(),
            )
            .await
        else {
            panic!("workspace settings did not answer with a snapshot")
        };
        let policy = cate_protocol::cli_rpc::CliPolicy::from_settings(&values);
        assert!(policy.enabled && policy.panels.read && policy.panels.control);
        let catalog =
            lifecycle_call::<terminal::Sessions>(&mut read, &mut write, &mut wire, &()).await;
        assert!(catalog.valid());
        let session = catalog.sessions[0].clone();
        assert_eq!(session.state, terminal::SessionState::Idle);
        assert_eq!(session.launch_operation, 0);
        assert_eq!(session.stop_operation, 0);
        assert_eq!(catalog.epoch.as_str(), ready["epoch"].as_str().unwrap());
        let marker = fixture.root().join("executable-session");
        let launch = terminal::LaunchRequest {
            session: session.id.clone(),
            operation: 2,
            program: cate_protocol::file_rpc::FilePath::Utf8(
                std::env::current_exe().unwrap().to_str().unwrap().into(),
            ),
            args: vec![
                "--ignored".into(),
                "--exact".into(),
                "session_rpc_child_fixture".into(),
                "--nocapture".into(),
            ],
            environment: BTreeMap::from([
                (
                    "CATE_SESSION_MARKER".into(),
                    marker.to_str().unwrap().into(),
                ),
                ("RUST_TEST_THREADS".into(), "1".into()),
                (
                    "CATE_TEST_CLI".into(),
                    std::env::var("CATE_TEST_CLI").expect("inject the actual Cargo CLI artifact"),
                ),
            ]),
            size: Size {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            },
            history_lines: 100,
            palette: terminal::LaunchPalette {
                ansi: [[0; 3]; 16],
                foreground: [255; 3],
                background: [0; 3],
                cursor: [255; 3],
            },
        };
        let missing = config.runtime.workspace().join("missing-pty-program");
        assert_eq!(
            missing.symlink_metadata().unwrap_err().kind(),
            std::io::ErrorKind::NotFound
        );
        let failed = terminal::LaunchRequest {
            operation: 1,
            program: cate_protocol::file_rpc::FilePath::Utf8(missing.to_str().unwrap().into()),
            args: Vec::new(),
            environment: BTreeMap::new(),
            ..launch.clone()
        };
        let rejected =
            lifecycle_call::<terminal::Launch>(&mut read, &mut write, &mut wire, &failed).await;
        assert!(rejected.matches(&failed));
        assert_eq!(
            rejected.outcome,
            terminal::LaunchOutcome::Rejected {
                reason: terminal::LaunchRejection::Internal,
            }
        );

        let (mut reused_read, mut reused_write) = connect(&config, true).await;
        let mut reused_wire = 0;
        // Make the original request runnable to distinguish returning its receipt
        // from attempting native launch again.
        fs::write(&missing, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&missing, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(
            lifecycle_call::<terminal::Launch>(
                &mut reused_read,
                &mut reused_write,
                &mut reused_wire,
                &failed,
            )
            .await,
            rejected
        );
        let reused = lifecycle_call::<terminal::Sessions>(
            &mut reused_read,
            &mut reused_write,
            &mut reused_wire,
            &(),
        )
        .await;
        assert_eq!(reused.epoch, catalog.epoch);
        let mut expected = session.clone();
        expected.launch_operation = failed.operation;
        assert_eq!(reused.sessions, [expected]);
        let after_failure = lifecycle_call::<terminal::List>(
            &mut reused_read,
            &mut reused_write,
            &mut reused_wire,
            &(),
        )
        .await;
        assert_eq!(after_failure.epoch, catalog.epoch);
        assert!(
            after_failure.terminals.is_empty(),
            "a rejected PTY launch must not publish a terminal or its caller"
        );
        assert!(
            process.0.try_wait().unwrap().is_none(),
            "runtime {pid} exited"
        );
        drop((reused_read, reused_write));

        let reply =
            lifecycle_call::<terminal::Launch>(&mut read, &mut write, &mut wire, &launch).await;
        assert!(reply.matches(&launch));
        let terminal::LaunchOutcome::Started { terminal: id } = reply.outcome else {
            panic!("native launch failed")
        };
        assert_eq!(
            lifecycle_call::<terminal::Launch>(&mut read, &mut write, &mut wire, &launch).await,
            reply
        );
        wire += 1;
        assert!(matches!(
            call(
                &mut read,
                &mut write,
                wire,
                terminal::Launch::SPEC.name,
                serde_json::to_value(&failed).unwrap(),
            )
            .await,
            Reply::Error(error) if error.code == RpcErrorCode::Conflict
        ));
        let metadata = loop {
            if let Ok(bytes) = fs::read(&marker)
                && let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes)
            {
                break value;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        };
        assert_eq!(metadata["home"], false);
        let page: cate_protocol::external_api::PanelsReply =
            serde_json::from_slice(&fs::read(marker.with_extension("cli")).unwrap()).unwrap();
        assert!(page.matches(&cate_protocol::external_api::PanelsRequest {
            after: None,
            limit: cate_protocol::external_api::DEFAULT_LIMIT
        }));
        assert_eq!(page.caller, session.id);
        let targeted: cate_protocol::external_api::PanelReply =
            serde_json::from_slice(&fs::read(marker.with_extension("target")).unwrap()).unwrap();
        assert_eq!(targeted.caller, session.id);
        assert!(
            targeted.matches(&cate_protocol::external_api::PanelRequest {
                target: None,
                kind: None
            })
        );
        assert_eq!(page.panels.len(), 1);
        let after_success =
            lifecycle_call::<terminal::List>(&mut read, &mut write, &mut wire, &()).await;
        assert_eq!(after_success.epoch, catalog.epoch);
        let [running] = after_success.terminals.as_slice() else {
            panic!("only the successful launch may publish a terminal");
        };
        assert_eq!(running.cursor.terminal, id);
        assert_eq!(metadata["caller_token_valid"], true);
        assert_eq!(
            metadata["caller_socket"],
            config.runtime.socket().to_str().unwrap()
        );
        assert_eq!(
            metadata["cwd"],
            config.runtime.workspace().to_str().unwrap()
        );
        let control = terminal::TerminalCommand {
            epoch: session.id.epoch.clone(),
            sequence: 1,
            terminal: id,
            action: terminal::TerminalAction::Input {
                bytes: "standalone-λ\n".as_bytes().to_vec(),
            },
        };
        let accepted =
            lifecycle_call::<terminal::Control>(&mut read, &mut write, &mut wire, &control).await;
        assert!(accepted.matches(&control));
        assert_eq!(
            accepted.outcome,
            terminal::TerminalOutcome::Input {
                accepted: "standalone-λ\n".len() as u32
            }
        );
        let received = loop {
            if let Ok(bytes) = fs::read(marker.with_extension("input")) {
                break bytes;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        };
        assert_eq!(received, "standalone-λ\n".as_bytes());
        let mut projection = cate_client::ScreenProjection::default();
        let attached = projection.attach(session.id.epoch.clone(), id).unwrap();
        let mut after = None;
        loop {
            let response = lifecycle_call::<screen::Next>(
                &mut read,
                &mut write,
                &mut wire,
                &screen::ScreenNext {
                    history_offset: 0,
                    view: 1,
                    terminal: id,
                    after: after.clone(),
                    hidden: false,
                },
            )
            .await;
            let screen::ScreenReply::Update { cursor, frame, .. } = response else {
                panic!("screen update")
            };
            let bytes = lifecycle_screen_bytes(&config, frame).await;
            projection
                .install(attached, Packet::decode_binary(&bytes).unwrap())
                .unwrap();
            after = Some(cursor);
            if projection
                .frame()
                .unwrap()
                .cells
                .iter()
                .any(|c| c.text.contains('λ'))
            {
                break;
            }
        }
        let stopping = terminal::StopRequest {
            session: session.id,
            operation: 1,
            discard: true,
        };
        let stopped = loop {
            let reply =
                lifecycle_call::<terminal::Stop>(&mut read, &mut write, &mut wire, &stopping).await;
            assert!(reply.matches(&stopping));
            if !matches!(reply.outcome, terminal::StopOutcome::Pending) {
                break reply;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        };
        assert!(
            matches!(stopped.outcome,terminal::StopOutcome::Stopped{terminal,exit}if terminal==id&&exit.valid())
        );
        assert_eq!(
            lifecycle_call::<terminal::Stop>(&mut read, &mut write, &mut wire, &stopping).await,
            stopped
        );
        let catalog =
            lifecycle_call::<terminal::Sessions>(&mut read, &mut write, &mut wire, &()).await;
        assert_eq!(catalog.epoch, reused.epoch);
        assert_eq!(catalog.sessions[0].state, terminal::SessionState::Exited);
        assert_eq!(catalog.sessions[0].launch_operation, launch.operation);
        assert_eq!(catalog.sessions[0].stop_operation, 1);
        drop((read, write));
        process.signal(rustix::process::Signal::TERM);
        assert!(process.exited().await.success());
    });
}

#[test]
fn standalone_engine_composes_explicit_shell_flags_and_launches_through_workspace_rpc() {
    use cate_protocol::{RpcMethod, terminal_rpc as terminal, trust_rpc as trust};
    run(async {
        let (fixture, config) = fixture();
        let home = fixture.root().join("home");
        fs::create_dir(&home).unwrap();
        let capture = fixture.root().join("shell-capture");
        let script =
            "printf '%s\\n' \"$HOME\" \"$SHELL\" \"$TERM\" > \"$CATE_TEST_CAPTURE\"; exec /bin/cat";
        let mut process = Process(
            Command::new(env!("CARGO_BIN_EXE_cate-engine"))
                .arg("serve")
                .arg(config.runtime.workspace())
                .arg("--data-root")
                .arg(&config.data.root)
                .args(["--shell", "/bin/sh", "--shell-home"])
                .arg(&home)
                .args(["--shell-arg", "-c", "--shell-arg", script, "--shell-env"])
                .arg(format!("CATE_TEST_CAPTURE={}", capture.display()))
                .env_clear()
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        process.ready().await;
        let (mut read, mut write) = connect(&config, true).await;
        let mut wire = 0;
        let profile =
            lifecycle_call::<terminal::ShellProfile>(&mut read, &mut write, &mut wire, &()).await;
        assert!(profile.valid());
        assert!(profile.resolution.is_some());
        let encoded = serde_json::to_string(&profile).unwrap();
        assert!(!encoded.contains(home.to_str().unwrap()));
        assert!(!encoded.contains("CATE_TEST_CAPTURE"));
        assert!(!capture.exists());
        let DocumentRpcResult::Value(snapshot) =
            lifecycle_call::<rpc::Snapshot>(&mut read, &mut write, &mut wire, &()).await
        else {
            panic!("snapshot")
        };
        let mut batch = create();
        let Operation::CreatePanel { panel, .. } = &mut batch.operations[0] else {
            unreachable!()
        };
        panel.kind = PanelKind::Terminal;
        let mutation = DocumentMutation {
            epoch: snapshot.epoch,
            base_sequence: 0,
            key: OperationKey {
                client: ClientId::new("shell-executable").unwrap(),
                counter: 1,
            },
            batch,
        };
        assert!(matches!(
            lifecycle_call::<rpc::Apply>(&mut read, &mut write, &mut wire, &mutation).await,
            DocumentRpcResult::Value(_)
        ));
        let observed =
            lifecycle_call::<trust::Snapshot>(&mut read, &mut write, &mut wire, &()).await;
        lifecycle_call::<trust::Change>(
            &mut read,
            &mut write,
            &mut wire,
            &trust::TrustChange {
                expected: observed.cursor,
                trusted: true,
            },
        )
        .await;
        let session = lifecycle_call::<terminal::Sessions>(&mut read, &mut write, &mut wire, &())
            .await
            .sessions
            .remove(0)
            .id;
        let request = terminal::ShellLaunchRequest {
            session: session.clone(),
            operation: 1,
            size: cate_protocol::terminal_screen::Size {
                rows: 26,
                cols: 89,
                pixel_width: 0,
                pixel_height: 0,
            },
            history_lines: 100,
            palette: terminal::LaunchPalette {
                ansi: [[0; 3]; 16],
                foreground: [255; 3],
                background: [0; 3],
                cursor: [255; 3],
            },
        };
        let launched =
            lifecycle_call::<terminal::Shell>(&mut read, &mut write, &mut wire, &request).await;
        assert!(launched.matches(&request));
        assert!(matches!(
            launched.launch.outcome,
            terminal::LaunchOutcome::Started { .. }
        ));
        let expected = format!("{}\n/bin/sh\nxterm-256color\n", home.display());
        loop {
            if fs::read(&capture).is_ok_and(|b| b == expected.as_bytes()) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(
            lifecycle_call::<terminal::Shell>(&mut read, &mut write, &mut wire, &request).await,
            launched
        );
        let stopped = loop {
            let reply = lifecycle_call::<terminal::Stop>(
                &mut read,
                &mut write,
                &mut wire,
                &terminal::StopRequest {
                    session: session.clone(),
                    operation: 1,
                    discard: true,
                },
            )
            .await;
            if reply.outcome != terminal::StopOutcome::Pending {
                break reply;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        };
        assert!(matches!(
            stopped.outcome,
            terminal::StopOutcome::Stopped { .. }
        ));
        drop((read, write));
        process.signal(rustix::process::Signal::TERM);
        assert!(process.exited().await.success());
        assert_eq!(
            terminal::Shell::SPEC.scope,
            cate_protocol::MethodScope::Workspace
        );
    });
}

#[test]
fn standalone_shell_requires_explicit_home_before_creating_workspace_state() {
    let (_fixture, config) = fixture();
    let output = Command::new(env!("CARGO_BIN_EXE_cate-engine"))
        .arg("serve")
        .arg(config.runtime.workspace())
        .arg("--data-root")
        .arg(&config.data.root)
        .args(["--shell", "/bin/sh"])
        .env_clear()
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(!config.data.root.exists());
    assert!(!config.runtime.socket().exists());
    assert!(String::from_utf8_lossy(&output.stderr).contains("--shell-home"));
}

#[test]
fn standalone_startup_login_waits_for_trusted_shell_intent_and_seals_its_summary() {
    use cate_protocol::{RpcMethod, terminal_rpc as terminal, trust_rpc as trust};
    run(async {
        let (fixture, config) = fixture();
        let home = fixture.root().join("home");
        fs::create_dir(&home).unwrap();
        let capture = fixture.root().join("shell-capture");
        let count = fixture.root().join("login-count");
        let shell = fixture.root().join("sh");
        fs::write(&shell, "#!/bin/sh\nif [ \"$1\" = '-ilc' ]; then . \"$HOME/.profile\"; exec /bin/sh -c \"$2\"; fi\nexec /bin/sh \"$@\"\n").unwrap();
        fs::set_permissions(&shell, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(home.join(".profile"), "printf x >>\"$CATE_TEST_LOGIN_COUNT\"\n/bin/sleep 0.2\nexport CAPTURED=standalone-private-value PATH=/login/bin\n").unwrap();
        let script = "printf '%s\\n' \"$CAPTURED\" \"$PATH\" \"$HOME\" > \"$CATE_TEST_CAPTURE\"; exec /bin/cat";
        let mut process = Process(
            Command::new(env!("CARGO_BIN_EXE_cate-engine"))
                .arg("serve")
                .arg(config.runtime.workspace())
                .arg("--data-root")
                .arg(&config.data.root)
                .arg("--shell")
                .arg(&shell)
                .arg("--shell-home")
                .arg(&home)
                .args(["--shell-arg", "-c", "--shell-arg", script, "--shell-env"])
                .arg(format!("CATE_TEST_CAPTURE={}", capture.display()))
                .arg("--shell-env")
                .arg(format!("CATE_TEST_LOGIN_COUNT={}", count.display()))
                .args(["--login-environment-program", "/usr/bin/env"])
                .env_clear()
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        process.ready().await;
        let (mut read, mut write) = connect(&config, true).await;
        let mut wire = 0;
        let profile =
            lifecycle_call::<terminal::ShellProfile>(&mut read, &mut write, &mut wire, &()).await;
        assert!(profile.valid());
        assert!(profile.resolution.is_some());
        let encoded = serde_json::to_string(&profile).unwrap();
        assert!(!encoded.contains(home.to_str().unwrap()));
        assert!(!encoded.contains("CATE_TEST_CAPTURE"));
        assert!(!capture.exists());
        let initial =
            lifecycle_call::<terminal::LoginStatus>(&mut read, &mut write, &mut wire, &()).await;
        assert!(initial.valid() && initial.configured && !initial.sealed);
        assert!(matches!(
            initial.summary.unwrap().outcome,
            terminal::LoginCaptureOutcome::Failed {
                reason: terminal::LoginCaptureFailure::Untrusted
            }
        ));
        assert!(!count.exists());
        let DocumentRpcResult::Value(snapshot) =
            lifecycle_call::<rpc::Snapshot>(&mut read, &mut write, &mut wire, &()).await
        else {
            panic!("snapshot")
        };
        let mut batch = create();
        let Operation::CreatePanel { panel, .. } = &mut batch.operations[0] else {
            unreachable!()
        };
        panel.kind = PanelKind::Terminal;
        let mutation = DocumentMutation {
            epoch: snapshot.epoch,
            base_sequence: 0,
            key: OperationKey {
                client: ClientId::new("shell-executable").unwrap(),
                counter: 1,
            },
            batch,
        };
        assert!(matches!(
            lifecycle_call::<rpc::Apply>(&mut read, &mut write, &mut wire, &mutation).await,
            DocumentRpcResult::Value(_)
        ));
        let observed =
            lifecycle_call::<trust::Snapshot>(&mut read, &mut write, &mut wire, &()).await;
        lifecycle_call::<trust::Change>(
            &mut read,
            &mut write,
            &mut wire,
            &trust::TrustChange {
                expected: observed.cursor,
                trusted: true,
            },
        )
        .await;
        assert!(!count.exists(), "grant alone must not execute login files");
        let session = lifecycle_call::<terminal::Sessions>(&mut read, &mut write, &mut wire, &())
            .await
            .sessions
            .remove(0)
            .id;
        let request = terminal::ShellLaunchRequest {
            session: session.clone(),
            operation: 1,
            size: cate_protocol::terminal_screen::Size {
                rows: 26,
                cols: 89,
                pixel_width: 0,
                pixel_height: 0,
            },
            history_lines: 100,
            palette: terminal::LaunchPalette {
                ansi: [[0; 3]; 16],
                foreground: [255; 3],
                background: [0; 3],
                cursor: [255; 3],
            },
        };
        let launched =
            lifecycle_call::<terminal::Shell>(&mut read, &mut write, &mut wire, &request).await;
        assert!(launched.matches(&request));
        assert!(matches!(
            launched.launch.outcome,
            terminal::LaunchOutcome::Started { .. }
        ));
        let summary = launched.login_capture.clone().unwrap();
        assert_eq!(summary.operation, 2);
        assert!(matches!(
            summary.outcome,
            terminal::LoginCaptureOutcome::Captured { .. }
        ));
        assert_eq!(fs::read(&count).unwrap(), b"x");
        let state =
            lifecycle_call::<terminal::LoginStatus>(&mut read, &mut write, &mut wire, &()).await;
        assert!(state.valid() && state.sealed);
        assert_eq!(state.summary, Some(summary));
        let expected = format!("standalone-private-value\n/login/bin\n{}\n", home.display());
        loop {
            if fs::read(&capture).is_ok_and(|b| b == expected.as_bytes()) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(
            lifecycle_call::<terminal::Shell>(&mut read, &mut write, &mut wire, &request).await,
            launched
        );
        let stopped = loop {
            let reply = lifecycle_call::<terminal::Stop>(
                &mut read,
                &mut write,
                &mut wire,
                &terminal::StopRequest {
                    session: session.clone(),
                    operation: 1,
                    discard: true,
                },
            )
            .await;
            if reply.outcome != terminal::StopOutcome::Pending {
                break reply;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        };
        assert!(matches!(
            stopped.outcome,
            terminal::StopOutcome::Stopped { .. }
        ));
        drop((read, write));
        process.signal(rustix::process::Signal::TERM);
        assert!(process.exited().await.success());
        assert_eq!(
            terminal::Shell::SPEC.scope,
            cate_protocol::MethodScope::Workspace
        );
    });
}
