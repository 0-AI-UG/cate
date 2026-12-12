#![cfg(unix)]
//! Kill a real runtime process while it keeps mutating the workspace document
//! and a text buffer, then restart in the same data root. Every acknowledged
//! durable change must survive, nothing past the last attempt may appear, the
//! stores must agree with their own receipts, and the workspace registration
//! must hand the endpoint to the restarted runtime.
use cate_engine::{EngineConfig, PanelDocumentGuard};
use cate_model::{
    Batch, ClientId, DockId, Operation, Panel, PanelId, PanelKind, PlacementTarget, TextActorId,
    TextBufferId, TextEdit, WindowId,
};
use cate_protocol::{DocumentMutation, OperationKey};
use cate_test_support::TestRun;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    future::Future,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::Arc,
    time::Duration,
};
use tokio::time::{sleep, timeout};

const ROOT: &str = "CATE_DOMAIN_CRASH_ROOT";
const CLIENT: &str = "crash-client";

#[derive(Serialize, Deserialize)]
struct Progress {
    buffer: TextBufferId,
    /// Highest document sequence the runtime reported durable.
    durable: u64,
    /// Number of text appends the runtime acknowledged.
    appended: u64,
}

fn run(test: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            timeout(Duration::from_secs(60), test)
                .await
                .expect("domain crash fixture deadline");
        });
}

fn config(root: &Path) -> EngineConfig {
    EngineConfig::new(&root.join("p"), &root.join("d")).unwrap()
}

fn mutation(epoch: &cate_model::EpochId, counter: u64, operation: Operation) -> DocumentMutation {
    DocumentMutation {
        epoch: epoch.clone(),
        base_sequence: counter - 1,
        key: OperationKey {
            client: ClientId::new(CLIENT).unwrap(),
            counter,
        },
        batch: Batch {
            operations: vec![operation],
            discard: Default::default(),
        },
    }
}

fn operation(counter: u64) -> Operation {
    let id = PanelId::new("a").unwrap();
    if counter == 1 {
        return Operation::CreatePanel {
            id,
            panel: Panel {
                kind: PanelKind::Surface,
                title: "t1".into(),
                canvas: None,
                worktree: None,
                fields: BTreeMap::new(),
            },
            target: PlacementTarget::Window {
                window: WindowId::main(),
                stack: DockId::new("stack").unwrap(),
            },
        };
    }
    Operation::SetTitle {
        id,
        title: format!("t{counter}"),
    }
}

fn appended_text(count: u64) -> String {
    let mut text = String::from("base");
    for index in 1..=count {
        text.push_str(&format!(" {index}"));
    }
    text
}

struct Fixture(Child);
impl Drop for Fixture {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

#[test]
#[ignore = "owned process fixture; invoked only by the domain crash test"]
fn domain_crash_process_fixture() {
    run(async {
        let root = PathBuf::from(std::env::var_os(ROOT).expect("explicit fixture root"));
        let runtime = config(&root)
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let document = runtime.document_handle().clone();
        let epoch = document.snapshot().await.unwrap().epoch.clone();
        let files = runtime.text_buffers();
        let mut replica = files
            .open("file".into(), TextActorId::new([1; 16]).unwrap())
            .await
            .unwrap();
        let progress = root.join("progress.json");
        let staged = root.join("progress.tmp");
        // Keep mutating until killed; publish acknowledged progress atomically.
        let mut counter = 0;
        loop {
            counter += 1;
            document
                .apply(mutation(&epoch, counter, operation(counter)))
                .await
                .unwrap();
            let durable = document.flush().await.unwrap();
            let end = replica.snapshot().unwrap().text.len() as u32;
            replica
                .edit(&TextEdit {
                    expected: replica.snapshot().unwrap().version,
                    start: end,
                    delete_bytes: 0,
                    insert: format!(" {counter}"),
                })
                .unwrap();
            let saved = files
                .merge(Arc::new(replica.branch(replica.actor())))
                .await
                .unwrap();
            fs::write(
                &staged,
                serde_json::to_vec(&Progress {
                    buffer: saved.text.buffer,
                    durable,
                    appended: counter,
                })
                .unwrap(),
            )
            .unwrap();
            fs::rename(&staged, &progress).unwrap();
        }
    });
}

#[test]
fn killed_runtime_restarts_with_consistent_document_text_and_registration() {
    run(async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root();
        fs::create_dir(root.join("p")).unwrap();
        fs::write(root.join("p/file"), "base").unwrap();
        let mut child = Fixture(
            Command::new(std::env::current_exe().unwrap())
                .args(["--ignored", "--exact", "domain_crash_process_fixture"])
                .env(ROOT, root)
                .env("RUST_TEST_THREADS", "1")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let progress = root.join("progress.json");
        // Let several operations complete, then kill while the loop is busy.
        loop {
            if let Ok(bytes) = fs::read(&progress)
                && serde_json::from_slice::<Progress>(&bytes).unwrap().appended >= 8
            {
                break;
            }
            assert!(
                child.0.try_wait().unwrap().is_none(),
                "crash fixture exited before publishing progress"
            );
            sleep(Duration::from_millis(5)).await;
        }
        sleep(Duration::from_millis(7)).await;
        child.0.kill().unwrap();
        assert!(!child.0.wait().unwrap().success());
        let acknowledged: Progress = serde_json::from_slice(&fs::read(&progress).unwrap()).unwrap();

        let config = config(root);
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .expect("registration must hand the killed runtime's endpoint over");
        let paths = runtime.endpoint().paths().clone();
        assert!(
            fs::read_dir(paths.directory()).unwrap().all(|entry| !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".cate-state.tmp-")),
            "startup must prune interrupted staging"
        );

        // The document holds every durable change and at most the one in flight.
        let document = runtime.document_handle().clone();
        let snapshot = document.snapshot().await.unwrap();
        let sequence = snapshot.sequence;
        assert!(
            (acknowledged.durable..=acknowledged.appended + 1).contains(&sequence),
            "sequence {sequence} outside acknowledged {} and attempted {}",
            acknowledged.durable,
            acknowledged.appended + 1
        );
        assert_eq!(snapshot.durable_through, sequence);
        assert_eq!(
            snapshot.client_counters[&ClientId::new(CLIENT).unwrap()],
            sequence
        );
        assert_eq!(
            snapshot.document.panels[&PanelId::new("a").unwrap()].title,
            format!("t{sequence}")
        );
        assert!(snapshot.warnings.is_empty());
        // The last committed operation replays from its receipt, not again.
        let replay = document
            .apply(mutation(&snapshot.epoch, sequence, operation(sequence)))
            .await
            .unwrap();
        assert!(replay.replayed);
        assert_eq!(replay.sequence, sequence);
        let next = document
            .apply(mutation(
                &snapshot.epoch,
                sequence + 1,
                operation(sequence + 1),
            ))
            .await
            .unwrap();
        assert!(!next.replayed);
        assert_eq!(next.sequence, sequence + 1);

        // The text buffer holds every acknowledged append, and at most one more.
        let files = runtime.text_buffers();
        let text = files.snapshot(acknowledged.buffer).await.unwrap();
        assert!(
            [
                appended_text(acknowledged.appended),
                appended_text(acknowledged.appended + 1)
            ]
            .contains(&text.text.text),
            "recovered text {:?} after {} acknowledged appends",
            text.text.text,
            acknowledged.appended
        );
        assert!(text.dirty);
        assert_eq!(fs::read_to_string(root.join("p/file")).unwrap(), "base");

        // A second runtime cannot take the live registration.
        let second = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await;
        assert!(second.is_err(), "registration admitted a second runtime");

        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        stop.send(()).unwrap();
        task.await.unwrap().unwrap();
        let restarted = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        assert_eq!(
            restarted.endpoint().paths().runtime_id(),
            paths.runtime_id()
        );
        let after = restarted.document_handle().snapshot().await.unwrap();
        assert_eq!(after.sequence, sequence + 1);
        assert_eq!(after.durable_through, sequence + 1);
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(restarted.serve(async {
            let _ = stopped.await;
        }));
        stop.send(()).unwrap();
        task.await.unwrap().unwrap();
    });
}
