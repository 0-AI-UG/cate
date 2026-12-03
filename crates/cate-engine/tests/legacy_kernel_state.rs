#![cfg(unix)]

use cate_engine::{DocumentTask, EngineConfig, PanelDocumentGuard};
use cate_model::{
    Batch, ClientId, DockId, EpochId, Operation, Panel, PanelId, PanelKind, PlacementTarget,
    WindowId,
};
use cate_protocol::{
    DocumentCommandError as Error, DocumentEvent, DocumentMutation, OperationKey,
    PersistenceProblem,
};
use cate_test_support::TestRun;
use std::{fs, future::Future, path::Path, sync::Arc, time::Duration};

fn run(test: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .unwrap()
        .block_on(async {
            tokio::time::timeout(Duration::from_secs(10), test)
                .await
                .expect("kernel state test deadline");
        });
}

fn fixture() -> (TestRun, EngineConfig) {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let workspace = fixture.root().join("project");
    fs::create_dir(&workspace).unwrap();
    let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
    (fixture, config)
}

async fn start(config: &EngineConfig) -> DocumentTask {
    config
        .acquire_local_endpoint()
        .unwrap()
        .start_document(Arc::new(PanelDocumentGuard::stateless().unwrap()))
        .await
        .unwrap()
}

fn mutation(
    epoch: &EpochId,
    counter: u64,
    base_sequence: u64,
    operation: Operation,
) -> DocumentMutation {
    DocumentMutation {
        epoch: epoch.clone(),
        base_sequence,
        key: OperationKey {
            client: ClientId::new("client").unwrap(),
            counter,
        },
        batch: Batch {
            operations: vec![operation],
            discard: Default::default(),
        },
    }
}

fn create(id: &str) -> Operation {
    Operation::CreatePanel {
        id: PanelId::new(id).unwrap(),
        panel: Panel {
            kind: PanelKind::Surface,
            title: "untitled".into(),
            canvas: None,
            worktree: None,
            fields: Default::default(),
        },
        target: PlacementTarget::Window {
            window: WindowId::main(),
            stack: DockId::new("stack").unwrap(),
        },
    }
}

fn title(text: &str) -> Operation {
    Operation::SetTitle {
        id: PanelId::new("a").unwrap(),
        title: text.into(),
    }
}

#[test]
fn concurrent_document_subscribers_share_the_validated_initial_revision() {
    run(async {
        let (_fixture, config) = fixture();
        let running = start(&config).await;
        running
            .handle
            .apply(mutation(running.endpoint.epoch(), 1, 0, create("a")))
            .await
            .unwrap();
        running.handle.shutdown().await.unwrap();
        running.task.await.unwrap().unwrap();
        let path = running.endpoint.paths().directory().join("document.json");
        let withheld = path.with_extension("withheld");
        drop(running.handle);
        drop(running.endpoint);

        let restored = start(&config).await;
        tokio::time::pause();
        // The owner has already loaded the file and serves both readers from
        // its validated snapshot even when the file is temporarily absent.
        fs::rename(&path, &withheld).unwrap();
        let (first, second) =
            tokio::join!(restored.handle.subscribe(), restored.handle.subscribe());
        let first = first.unwrap().snapshot;
        let second = second.unwrap().snapshot;
        assert_eq!((first.sequence, first.durable_through), (1, 1));
        assert_eq!((second.sequence, second.durable_through), (1, 1));
        assert_eq!(first.document, second.document);
        assert_eq!(
            first.document.panels[&PanelId::new("a").unwrap()].title,
            "untitled"
        );
        fs::rename(&withheld, &path).unwrap();
        restored.handle.shutdown().await.unwrap();
        restored.task.await.unwrap().unwrap();
    });
}

#[test]
#[ignore = "gap: typed document loads do not normalize unknown or malformed fields"]
fn hand_edited_state_preserves_valid_entries_while_dropping_malformed_fields() {
    run(async {
        let (_fixture, config) = fixture();
        let running = start(&config).await;
        running
            .handle
            .apply(mutation(running.endpoint.epoch(), 1, 0, create("a")))
            .await
            .unwrap();
        running.handle.shutdown().await.unwrap();
        running.task.await.unwrap().unwrap();
        let path = running.endpoint.paths().directory().join("document.json");
        let mut saved: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        saved["unknown"] = true.into();
        saved["terminal_incarnations"] = serde_json::json!({"a": 42});
        fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
        drop(running.handle);
        drop(running.endpoint);

        let reopened = start(&config).await;
        let snapshot = reopened.handle.snapshot().await.unwrap();
        assert_eq!(snapshot.sequence, 1, "preserve valid state");
        assert_eq!(
            snapshot.document.panels[&PanelId::new("a").unwrap()].title,
            "untitled"
        );
        assert!(snapshot.warnings.is_empty());
        reopened.handle.shutdown().await.unwrap();
        reopened.task.await.unwrap().unwrap();
    });
}

#[test]
fn local_updates_notify_in_order_and_coalesce_into_one_durable_revision() {
    run(async {
        let (_fixture, config) = fixture();
        let running = start(&config).await;
        tokio::time::pause();
        let mut subscription = running.handle.subscribe().await.unwrap();

        let insertion = mutation(running.endpoint.epoch(), 1, 0, create("a"));
        let change = mutation(running.endpoint.epoch(), 2, 1, title("latest"));
        assert_eq!(
            running
                .handle
                .apply(insertion.clone())
                .await
                .unwrap()
                .durable_through,
            0
        );
        assert_eq!(
            running
                .handle
                .apply(change.clone())
                .await
                .unwrap()
                .durable_through,
            0
        );
        for (sequence, expected) in [(1, insertion), (2, change)] {
            assert!(matches!(
                subscription.events.recv().await.unwrap(),
                DocumentEvent::Applied { sequence: actual, key, batch, .. }
                    if actual == sequence && key == expected.key && batch == expected.batch
            ));
        }
        assert!(matches!(
            subscription.events.recv().await.unwrap(),
            DocumentEvent::Durable { through: 2, .. }
        ));
        let path = running.endpoint.paths().directory().join("document.json");
        let saved: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_eq!(saved["sequence"], 2);
        assert_eq!(saved["document"]["panels"]["a"]["title"], "latest");
        assert_eq!(running.handle.flush().await.unwrap(), 2);
        assert!(matches!(
            subscription.events.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
        ));
        running.handle.shutdown().await.unwrap();
        running.task.await.unwrap().unwrap();
    });
}

#[test]
fn overlapping_flushes_serialize_a_queued_change_and_do_not_republish_it() {
    run(async {
        let (_fixture, config) = fixture();
        let running = start(&config).await;
        tokio::time::pause();
        running
            .handle
            .apply(mutation(running.endpoint.epoch(), 1, 0, create("a")))
            .await
            .unwrap();
        let mut subscription = running.handle.subscribe().await.unwrap();
        let change = mutation(running.endpoint.epoch(), 2, 1, title("latest"));

        // Poll these requests in order before the actor can handle their queue.
        let (first, applied, second, repeat) = tokio::join!(
            biased;
            running.handle.flush(),
            running.handle.apply(change.clone()),
            running.handle.flush(),
            running.handle.flush()
        );
        assert_eq!(first.unwrap(), 1);
        let applied = applied.unwrap();
        assert_eq!((applied.sequence, applied.durable_through), (2, 1));
        assert_eq!(second.unwrap(), 2);
        assert_eq!(repeat.unwrap(), 2);
        assert!(matches!(
            subscription.events.recv().await.unwrap(),
            DocumentEvent::Durable { through: 1, .. }
        ));
        assert!(matches!(
            subscription.events.recv().await.unwrap(),
            DocumentEvent::Applied { sequence: 2, key, .. } if key == change.key
        ));
        assert!(matches!(
            subscription.events.recv().await.unwrap(),
            DocumentEvent::Durable { through: 2, .. }
        ));
        assert!(matches!(
            subscription.events.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
        ));
        let snapshot = running.handle.snapshot().await.unwrap();
        assert_eq!(
            snapshot.document.panels[&PanelId::new("a").unwrap()].title,
            "latest"
        );
        let path = running.endpoint.paths().directory().join("document.json");
        let saved: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_eq!(saved["sequence"], 2);
        assert_eq!(saved["document"]["panels"]["a"]["title"], "latest");
        running.handle.shutdown().await.unwrap();
        running.task.await.unwrap().unwrap();
    });
}

#[test]
fn shutdown_queued_with_a_flush_still_persists_the_last_accepted_change() {
    run(async {
        let (_fixture, config) = fixture();
        let running = start(&config).await;
        tokio::time::pause();
        running
            .handle
            .apply(mutation(running.endpoint.epoch(), 1, 0, create("a")))
            .await
            .unwrap();
        let (first, applied, shutdown) = tokio::join!(
            biased;
            running.handle.flush(),
            running.handle.apply(mutation(running.endpoint.epoch(), 2, 1, title("close"))),
            running.handle.shutdown()
        );
        assert_eq!(first.unwrap(), 1);
        assert_eq!(applied.unwrap().sequence, 2);
        shutdown.unwrap();
        running.task.await.unwrap().unwrap();
        drop(running.handle);
        drop(running.endpoint);
        let restored = start(&config).await;
        let snapshot = restored.handle.snapshot().await.unwrap();
        assert_eq!((snapshot.sequence, snapshot.durable_through), (2, 2));
        assert_eq!(
            snapshot.document.panels[&PanelId::new("a").unwrap()].title,
            "close"
        );
        restored.handle.shutdown().await.unwrap();
        restored.task.await.unwrap().unwrap();
    });
}

#[test]
#[ignore = "gap: the document owner cannot retry a transient persistence failure"]
fn failed_flush_does_not_acknowledge_durability_and_retries_the_unchanged_revision() {
    use std::os::unix::fs::PermissionsExt;

    run(async {
        let (_fixture, config) = fixture();
        let running = start(&config).await;
        tokio::time::pause();
        running
            .handle
            .apply(mutation(running.endpoint.epoch(), 1, 0, create("a")))
            .await
            .unwrap();
        assert_eq!(running.handle.flush().await.unwrap(), 1);
        let path = running.endpoint.paths().directory().join("document.json");
        let durable = fs::read(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        let change = mutation(running.endpoint.epoch(), 2, 1, title("retained"));
        running.handle.apply(change).await.unwrap();
        assert_eq!(
            running.handle.flush().await.unwrap_err(),
            Error::PersistenceFailure
        );
        let snapshot = running.handle.snapshot().await.unwrap();
        assert_eq!((snapshot.sequence, snapshot.durable_through), (2, 1));
        assert_eq!(snapshot.persistence_problem, Some(PersistenceProblem::Io));
        assert_eq!(fs::read(&path).unwrap(), durable);

        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(running.handle.flush().await.unwrap(), 2);
        let saved: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_eq!(saved["sequence"], 2);
        assert_eq!(saved["document"]["panels"]["a"]["title"], "retained");
        running.handle.shutdown().await.unwrap();
        running.task.await.unwrap().unwrap();
    });
}
