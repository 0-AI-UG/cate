#![cfg(unix)]

use cate_engine::{DocumentGuard, DocumentInitial, DocumentTask, EngineConfig};
use cate_model::{
    Batch, Change, ClientId, DockId, Document, DocumentError, Operation, Panel, PanelId, PanelKind,
    PlacementTarget, WindowId,
};
use cate_protocol::{DocumentMutation, DocumentWarning, OperationKey};
use cate_test_support::TestRun;
use std::{
    fs::{self, OpenOptions},
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::Path,
    sync::Arc,
    time::Duration,
};

struct Guard;

impl DocumentGuard for Guard {
    fn check(&self, _: Change<'_>) -> Result<(), DocumentError> {
        Ok(())
    }
}

fn fixture() -> (TestRun, EngineConfig) {
    let run = TestRun::new_in(Path::new("/tmp")).unwrap();
    let workspace = run.root().join("workspace");
    fs::create_dir(&workspace).unwrap();
    let config = EngineConfig::new(&workspace, &run.root().join("d")).unwrap();
    (run, config)
}

async fn finish(owner: DocumentTask) {
    owner.handle.shutdown().await.unwrap();
    owner.task.await.unwrap().unwrap();
}

#[tokio::test]
async fn document_owner_quarantines_missing_malformed_and_unsupported_file_envelopes() {
    for bytes in [
        b"{".to_vec(),
        serde_json::to_vec(&Document::default()).unwrap(),
        serde_json::to_vec(&serde_json::json!({
            "format": 2,
            "sequence": 0,
            "document": Document::default(),
            "clients": {},
            "receipts": []
        }))
        .unwrap(),
    ] {
        let (_run, config) = fixture();
        let endpoint = config.acquire_local_endpoint().unwrap();
        let file = endpoint.paths().directory().join("document.json");
        OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&file)
            .unwrap()
            .write_all(&bytes)
            .unwrap();
        let owner = endpoint.start_document(Arc::new(Guard)).await.unwrap();
        assert_eq!(fs::read(owner.quarantine.as_ref().unwrap()).unwrap(), bytes);
        let fresh = owner.handle.snapshot().await.unwrap();
        assert_eq!(fresh.document, Document::default());
        assert_eq!(fresh.sequence, 0);
        let subscription = owner.handle.subscribe().await.unwrap();
        assert_eq!(
            subscription.snapshot.warnings,
            vec![DocumentWarning::QuarantinedState]
        );
        assert!(!file.exists());
        finish(owner).await;
    }
}

#[tokio::test]
#[ignore = "gap: workspace-document-missing-target-disposition"]
async fn runtime_missing_panel_edit_returns_a_distinct_structured_error() {
    let (_run, config) = fixture();
    let owner = config
        .acquire_local_endpoint()
        .unwrap()
        .start_document(Arc::new(Guard))
        .await
        .unwrap();
    let before = owner.handle.snapshot().await.unwrap();
    let error = owner
        .handle
        .apply(DocumentMutation {
            epoch: before.epoch.clone(),
            base_sequence: before.sequence,
            key: OperationKey {
                client: ClientId::new("missing-panel-client").unwrap(),
                counter: 1,
            },
            batch: Batch {
                operations: vec![Operation::SetTitle {
                    id: PanelId::new("missing").unwrap(),
                    title: "missing panel".into(),
                }],
                discard: Default::default(),
            },
        })
        .await
        .expect_err("a runtime title edit requires an existing panel");
    let after = owner.handle.snapshot().await.unwrap();
    finish(owner).await;

    assert_eq!(after.sequence, before.sequence);
    assert_eq!(after.document, before.document);
    assert_eq!(after.client_counters, before.client_counters);
    assert_eq!(
        serde_json::to_value(error).unwrap()["code"],
        "gone",
        "a vanished panel needs its own error code"
    );
}

#[tokio::test]
async fn dependent_relation_batch_is_validated_once_and_duplicate_does_not_repeat_the_guard() {
    use cate_model::{Relation, RelationId, RelationKind};
    use cate_protocol::DocumentCommandError;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Observed(Mutex<Vec<(Document, Document)>>);

    impl DocumentGuard for Observed {
        fn check(&self, change: Change<'_>) -> Result<(), DocumentError> {
            self.0
                .lock()
                .unwrap()
                .push((change.before.clone(), change.after.clone()));
            Ok(())
        }
    }

    let (_run, config) = fixture();
    let guard = Arc::new(Observed::default());
    let owner = config
        .acquire_local_endpoint()
        .unwrap()
        .start_document(guard.clone())
        .await
        .unwrap();
    let initial = owner.handle.snapshot().await.unwrap();
    let client = ClientId::new("relation-client").unwrap();
    let make = |counter, operations| DocumentMutation {
        epoch: initial.epoch.clone(),
        base_sequence: counter - 1,
        key: OperationKey {
            client: client.clone(),
            counter,
        },
        batch: Batch {
            operations,
            discard: Default::default(),
        },
    };
    let source = PanelId::new("source").unwrap();
    let destination = PanelId::new("destination").unwrap();
    let stack = DockId::new("stack").unwrap();
    let create = |id, target| Operation::CreatePanel {
        id,
        panel: Panel {
            kind: PanelKind::Surface,
            title: "Panel".into(),
            canvas: None,
            worktree: None,
            fields: Default::default(),
        },
        target,
    };
    owner
        .handle
        .apply(make(
            1,
            vec![create(
                source.clone(),
                PlacementTarget::Window {
                    window: WindowId::main(),
                    stack: stack.clone(),
                },
            )],
        ))
        .await
        .unwrap();
    let relation_id = RelationId::new("relation").unwrap();
    let relation = Relation {
        from: source,
        to: destination.clone(),
        kind: RelationKind::Use,
        label: None,
        from_side: None,
        to_side: None,
        waypoint: None,
    };
    let add_relation = Operation::AddRelation {
        id: relation_id.clone(),
        relation: relation.clone(),
    };
    assert!(matches!(
        owner
            .handle
            .apply(make(2, vec![add_relation.clone()]))
            .await,
        Err(DocumentCommandError::InvalidBatch(_))
    ));
    assert_eq!(owner.handle.snapshot().await.unwrap().sequence, 1);
    assert_eq!(guard.0.lock().unwrap().len(), 1);

    let request = make(
        2,
        vec![
            create(
                destination.clone(),
                PlacementTarget::Tab { stack, index: 1 },
            ),
            add_relation,
        ],
    );
    let first = owner.handle.apply(request.clone()).await.unwrap();
    assert_eq!(first.sequence, 2);
    assert!(!first.replayed);
    assert!(owner.handle.apply(request).await.unwrap().replayed);
    let confirmed = owner.handle.snapshot().await.unwrap();
    finish(owner).await;

    let changes = guard.0.lock().unwrap();
    assert_eq!(changes.len(), 2);
    let (before, proposed) = &changes[1];
    assert!(!before.panels.contains_key(&destination));
    assert!(proposed.panels.contains_key(&destination));
    assert_eq!(proposed.relations.get(&relation_id), Some(&relation));
    assert_eq!(proposed, &confirmed.document);
    assert_eq!(confirmed.client_counters[&client], 2);
}

#[tokio::test]
async fn seeded_clients_converge_through_retained_changes_full_snapshots_and_duplicate_retries() {
    use cate_client::DocumentProjection;

    let mut duplicates = 0;
    let mut snapshot_fallbacks = 0;
    let mut reconnects = 0;
    let mut rejected = 0;
    for seed in 1_u64..=8 {
        let (_run, config) = fixture();
        let owner = config
            .acquire_local_endpoint()
            .unwrap()
            .start_document(Arc::new(Guard))
            .await
            .unwrap();
        let initial = owner.handle.snapshot().await.unwrap();
        let panel_id = PanelId::new("shared").unwrap();
        let ids = ["left", "right", "observer"].map(|id| ClientId::new(id).unwrap());
        let mut clients = ids
            .iter()
            .map(|id| DocumentProjection::new(id.clone(), (*initial).clone()).unwrap())
            .collect::<Vec<_>>();
        let mut counters = [0; 3];
        let mut random = seed;
        for sequence in 1..=500 {
            random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
            let author = ((random >> 32) % 3) as usize;
            counters[author] += 1;
            let make_request = |operations| DocumentMutation {
                epoch: initial.epoch.clone(),
                base_sequence: sequence - 1,
                key: OperationKey {
                    client: ids[author].clone(),
                    counter: counters[author],
                },
                batch: Batch {
                    operations,
                    discard: Default::default(),
                },
            };
            if sequence > 1 && random % 7 == 0 {
                let request = make_request(vec![Operation::SetTitle {
                    id: PanelId::new("missing").unwrap(),
                    title: "invalid".into(),
                }]);
                assert!(
                    owner.handle.apply(request).await.is_err(),
                    "seed {seed}, sequence {sequence}"
                );
                rejected += 1;
            }
            let operation = if sequence == 1 {
                Operation::CreatePanel {
                    id: panel_id.clone(),
                    panel: Panel {
                        kind: PanelKind::Surface,
                        title: "initial".into(),
                        canvas: None,
                        worktree: None,
                        fields: Default::default(),
                    },
                    target: PlacementTarget::Window {
                        stack: DockId::new("stack").unwrap(),
                        window: WindowId::main(),
                    },
                }
            } else {
                Operation::SetTitle {
                    id: panel_id.clone(),
                    title: format!("seed {seed}, sequence {sequence}"),
                }
            };
            let request = make_request(vec![operation]);
            let receipt = owner.handle.apply(request.clone()).await.unwrap();
            assert_eq!(receipt.sequence, sequence, "seed {seed}");
            assert!(!receipt.replayed, "seed {seed}, sequence {sequence}");
            if random % 5 == 0 {
                let retry = owner.handle.apply(request).await.unwrap();
                assert!(retry.replayed, "seed {seed}, sequence {sequence}");
                assert_eq!(retry.sequence, sequence, "seed {seed}");
                duplicates += 1;
            }

            // One frequent reconnecter, one that outlasts the 64-change tail,
            // and one passively disconnected until the end of the run.
            let switches = [(sequence % 13 == 0), (sequence % 90 == 0), false];
            for (client, reconnect) in clients.iter_mut().zip(switches) {
                if !reconnect && sequence != 500 {
                    continue;
                }
                reconnects += 1;
                let resumed = owner
                    .handle
                    .resume(initial.epoch.clone(), client.confirmed().sequence)
                    .await
                    .unwrap();
                match resumed.initial {
                    DocumentInitial::Snapshot(snapshot) => {
                        snapshot_fallbacks += 1;
                        client.install_snapshot((*snapshot).clone()).unwrap();
                    }
                    DocumentInitial::Changes(tail) => {
                        client
                            .install_changes((*tail).clone())
                            .unwrap_or_else(|error| {
                                panic!("seed {seed}, sequence {sequence}: {error}")
                            });
                    }
                }
                assert_eq!(client.confirmed().sequence, sequence, "seed {seed}");
            }
        }
        let latest = owner.handle.snapshot().await.unwrap();
        assert_eq!(latest.sequence, 500, "seed {seed}");
        assert_eq!(
            latest.client_counters.values().sum::<u64>(),
            500,
            "seed {seed}"
        );
        for client in clients {
            assert_eq!(client.visible(), &latest.document, "seed {seed}");
            assert_eq!(client.confirmed().document, latest.document, "seed {seed}");
        }
        tokio::time::timeout(Duration::from_secs(10), finish(owner))
            .await
            .unwrap();
    }
    assert!(duplicates > 10);
    assert!(snapshot_fallbacks > 10);
    assert!(reconnects > 100);
    assert!(rejected > 100);
}
