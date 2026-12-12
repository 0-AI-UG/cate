#![cfg(unix)]
use cate_engine::{DocumentGuard, PanelDocumentGuard};
use cate_model::*;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
struct Owner(AtomicUsize);
impl DocumentGuard for Owner {
    fn check(&self, change: Change<'_>) -> Result<(), DocumentError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        let retired: BTreeSet<_> = change.removed.union(change.replaced).cloned().collect();
        if retired.iter().all(|id| change.discard.contains_key(id)) {
            Ok(())
        } else {
            Err(DocumentError::GuardRejected)
        }
    }
}
fn record(kind: PanelKind) -> Panel {
    Panel {
        kind,
        title: "fixture".into(),
        canvas: None,
        worktree: None,
        fields: BTreeMap::new(),
    }
}
fn batch(operations: Vec<Operation>) -> Batch {
    Batch {
        operations,
        discard: Default::default(),
    }
}
#[test]
fn shared_global_and_panel_owner_checks_one_whole_batch_including_replacements() {
    let owner = Arc::new(Owner(AtomicUsize::new(0)));
    let guard = PanelDocumentGuard::new(
        [(&SURFACE_DEFINITION, owner.clone() as Arc<dyn DocumentGuard>)],
        owner.clone(),
    )
    .unwrap();
    let id = PanelId::new("panel").unwrap();
    let mut document = Document::default();
    document
        .apply_batch(
            &batch(vec![Operation::CreatePanel {
                id: id.clone(),
                panel: record(PanelKind::Surface),
                target: PlacementTarget::Window {
                    window: WindowId::main(),
                    stack: DockId::new("main").unwrap(),
                },
            }]),
            |change| guard.check(change),
        )
        .unwrap();
    assert_eq!(owner.0.swap(0, Ordering::SeqCst), 1);
    let before = document.clone();
    let mut replace = batch(vec![Operation::ReplacePanel {
        id: id.clone(),
        panel: record(PanelKind::Surface),
    }]);
    assert_eq!(
        document.apply_batch(&replace, |change| guard.check(change)),
        Err(DocumentError::GuardRejected)
    );
    assert_eq!(document, before);
    assert_eq!(owner.0.swap(0, Ordering::SeqCst), 1);
    replace.discard.insert(id, cate_model::Discard::Anything);
    document
        .apply_batch(&replace, |change| guard.check(change))
        .unwrap();
    assert_eq!(owner.0.load(Ordering::SeqCst), 1);
}
#[test]
fn stateless_guard_rejects_unregistered_resources_unknown_fields_and_worktree_commands() {
    let guard = PanelDocumentGuard::stateless().unwrap();
    let mut document = Document::default();
    let id = PanelId::new("panel").unwrap();
    let target = PlacementTarget::Window {
        window: WindowId::main(),
        stack: DockId::new("main").unwrap(),
    };
    for mut panel in [record(PanelKind::Editor), record(PanelKind::Surface)] {
        if panel.kind == PanelKind::Surface {
            panel.fields.insert("unknown".into(), serde_json::json!(1));
        }
        assert!(
            document
                .apply_batch(
                    &batch(vec![Operation::CreatePanel {
                        id: id.clone(),
                        panel,
                        target: target.clone()
                    }]),
                    |change| guard.check(change)
                )
                .is_err()
        );
        assert!(document.panels.is_empty());
    }
    document
        .apply_batch(
            &batch(vec![Operation::CreatePanel {
                id: id.clone(),
                panel: record(PanelKind::Surface),
                target,
            }]),
            |change| guard.check(change),
        )
        .unwrap();
    let before = document.clone();
    let mut canvas = record(PanelKind::Canvas);
    canvas.canvas = Some(CanvasId::new("canvas").unwrap());
    document
        .apply_batch(
            &batch(vec![Operation::ReplacePanel { id, panel: canvas }]),
            |change| guard.check(change),
        )
        .unwrap();
    assert_eq!(document.panels.len(), 1);
    // Worktree ownership cannot be invented by a document-only panel guard.
    let worktree = Worktree {
        path: "/fixture/checkout".into(),
        color: "#abcdef".into(),
        label: None,
        pr_number: None,
        status: WorktreeStatus::Ready,
    };
    assert!(
        document
            .apply_batch(
                &batch(vec![Operation::SetWorktree {
                    id: WorktreeId::new("checkout").unwrap(),
                    worktree
                }]),
                |change| guard.check(change)
            )
            .is_err()
    );
    assert_eq!(document.worktrees, before.worktrees);
}

#[test]
fn later_owner_rejection_aborts_earlier_preparations_without_committing_any_owner() {
    use cate_engine::DocumentCommit;
    struct Reservation {
        reserved: Arc<AtomicUsize>,
        commits: Arc<AtomicUsize>,
    }
    impl Drop for Reservation {
        fn drop(&mut self) {
            self.reserved.fetch_sub(1, Ordering::SeqCst);
        }
    }
    impl DocumentCommit for Reservation {
        fn commit(self: Box<Self>) {
            self.commits.fetch_add(1, Ordering::SeqCst);
        }
    }
    struct PreparedOwner {
        reserved: Arc<AtomicUsize>,
        commits: Arc<AtomicUsize>,
    }
    impl DocumentGuard for PreparedOwner {
        fn check(&self, _: Change<'_>) -> Result<(), DocumentError> {
            Ok(())
        }
        fn prepare(&self, _: Change<'_>) -> Result<Box<dyn DocumentCommit>, DocumentError> {
            self.reserved.fetch_add(1, Ordering::SeqCst);
            Ok(Box::new(Reservation {
                reserved: self.reserved.clone(),
                commits: self.commits.clone(),
            }))
        }
    }
    struct Reject;
    impl DocumentGuard for Reject {
        fn check(&self, _: Change<'_>) -> Result<(), DocumentError> {
            Err(DocumentError::GuardRejected)
        }
    }
    let reserved = Arc::new(AtomicUsize::new(0));
    let commits = Arc::new(AtomicUsize::new(0));
    let owner = Arc::new(PreparedOwner {
        reserved: reserved.clone(),
        commits: commits.clone(),
    });
    let guard = PanelDocumentGuard::new(
        [(
            &SURFACE_DEFINITION,
            Arc::new(Reject) as Arc<dyn DocumentGuard>,
        )],
        owner,
    )
    .unwrap();
    let mut document = Document::default();
    let original = document.clone();
    let result = document.apply_batch(
        &batch(vec![Operation::CreatePanel {
            id: PanelId::new("rejected").unwrap(),
            panel: record(PanelKind::Surface),
            target: PlacementTarget::Window {
                window: WindowId::main(),
                stack: DockId::new("main").unwrap(),
            },
        }]),
        |change| {
            guard.prepare(change)?.commit();
            Ok(())
        },
    );
    assert_eq!(result, Err(DocumentError::GuardRejected));
    assert_eq!(document, original);
    assert_eq!(reserved.load(Ordering::SeqCst), 0);
    assert_eq!(commits.load(Ordering::SeqCst), 0);
}
