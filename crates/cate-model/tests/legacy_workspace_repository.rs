use cate_model::{
    Batch, DockId, Document, DocumentError, Operation, Panel, PanelId, PanelKind, PlacementTarget,
    WindowId, Worktree, WorktreeId, WorktreeStatus,
};

fn batch(operations: Vec<Operation>) -> Batch {
    Batch {
        operations,
        discard: Default::default(),
    }
}

fn apply(document: &mut Document, operations: Vec<Operation>) {
    document
        .apply_batch(&batch(operations), |_| Ok(()))
        .unwrap();
}

fn checkout(path: &str) -> Worktree {
    Worktree {
        path: path.into(),
        color: "cyan".into(),
        label: None,
        pr_number: None,
        status: WorktreeStatus::Ready,
    }
}

fn terminal(id: &PanelId, worktree: WorktreeId, index: usize) -> Operation {
    let stack = DockId::new("terminals").unwrap();
    let target = if index == 0 {
        PlacementTarget::Window {
            window: WindowId::main(),
            stack,
        }
    } else {
        PlacementTarget::Tab { stack, index }
    };
    Operation::CreatePanel {
        id: id.clone(),
        panel: Panel {
            kind: PanelKind::Terminal,
            title: id.as_str().into(),
            canvas: None,
            worktree: Some(worktree),
            fields: Default::default(),
        },
        target,
    }
}

struct Fixture {
    document: Document,
    feature: WorktreeId,
    main: WorktreeId,
    first: PanelId,
    second: PanelId,
    unrelated: PanelId,
}

fn fixture() -> Fixture {
    let mut document = Document::default();
    let feature = WorktreeId::new("wt-feature").unwrap();
    let main = WorktreeId::new("wt-main").unwrap();
    let first = PanelId::new("first").unwrap();
    let second = PanelId::new("second").unwrap();
    let unrelated = PanelId::new("unrelated").unwrap();
    apply(
        &mut document,
        vec![
            Operation::SetWorktree {
                id: main.clone(),
                worktree: checkout("/repo"),
            },
            Operation::SetWorktree {
                id: feature.clone(),
                worktree: checkout("/checkouts/feature"),
            },
            terminal(&first, feature.clone(), 0),
            terminal(&second, feature.clone(), 1),
            terminal(&unrelated, main.clone(), 2),
        ],
    );
    Fixture {
        document,
        feature,
        main,
        first,
        second,
        unrelated,
    }
}

#[test]
fn terminal_binding_names_a_stable_id_and_refuses_a_path_or_missing_record() {
    let mut fixture = fixture();
    let original = fixture.document.clone();
    assert_eq!(
        fixture.document.worktrees[&fixture.feature].path,
        "/checkouts/feature"
    );
    assert_eq!(
        fixture.document.panels[&fixture.first].worktree.as_ref(),
        Some(&fixture.feature)
    );
    assert_eq!(
        WorktreeId::new("/checkouts/feature"),
        Err(DocumentError::InvalidId)
    );
    for missing in ["feature", "wt-gone"] {
        let attempted = Operation::SetPanelWorktree {
            id: fixture.first.clone(),
            worktree: Some(WorktreeId::new(missing).unwrap()),
        };
        assert!(matches!(
            fixture
                .document
                .apply_batch(&batch(vec![attempted]), |_| Ok(())),
            Err(DocumentError::InvalidDocument(
                "panel references missing worktree"
            ))
        ));
        assert_eq!(fixture.document, original);
    }

    apply(
        &mut fixture.document,
        vec![Operation::SetWorktree {
            id: fixture.feature.clone(),
            worktree: checkout("/other/feature"),
        }],
    );
    let retained = fixture.document.panels[&fixture.first]
        .worktree
        .as_ref()
        .unwrap();
    assert_eq!(retained, &fixture.feature);
    assert_eq!(fixture.document.worktrees[retained].path, "/other/feature");
}

#[test]
fn retiring_bound_panels_and_their_checkout_is_one_guarded_document_edit() {
    let mut fixture = fixture();
    let original = fixture.document.clone();
    let removal = batch(vec![
        Operation::RemovePanel {
            id: fixture.first.clone(),
        },
        Operation::RemovePanel {
            id: fixture.second.clone(),
        },
        Operation::RemoveWorktree {
            id: fixture.feature.clone(),
        },
    ]);
    assert_eq!(
        fixture
            .document
            .apply_batch(&removal, |_| Err(DocumentError::GuardRejected)),
        Err(DocumentError::GuardRejected)
    );
    assert_eq!(fixture.document, original);
    let removed = fixture
        .document
        .apply_batch(&removal, |change| {
            assert_eq!(change.before, &original);
            assert!(!change.after.worktrees.contains_key(&fixture.feature));
            assert_eq!(
                change.after.panels[&fixture.unrelated],
                original.panels[&fixture.unrelated]
            );
            Ok(())
        })
        .unwrap();
    assert_eq!(removed, [fixture.first, fixture.second].into());
    assert_eq!(fixture.document.panels.len(), 1);
}

#[test]
fn surviving_panels_can_rebind_to_a_record_or_unbind_to_the_implicit_primary() {
    let fixture = fixture();
    for destination in [Some(fixture.main.clone()), None] {
        let mut document = fixture.document.clone();
        if destination.is_none() {
            apply(
                &mut document,
                vec![
                    Operation::SetPanelWorktree {
                        id: fixture.unrelated.clone(),
                        worktree: None,
                    },
                    Operation::RemoveWorktree {
                        id: fixture.main.clone(),
                    },
                ],
            );
        }
        let before = document.clone();
        let missing = batch(vec![Operation::RemoveWorktree {
            id: fixture.feature.clone(),
        }]);
        assert!(document.apply_batch(&missing, |_| Ok(())).is_err());
        assert_eq!(document, before);
        apply(
            &mut document,
            vec![
                Operation::SetPanelWorktree {
                    id: fixture.first.clone(),
                    worktree: destination.clone(),
                },
                Operation::SetPanelWorktree {
                    id: fixture.second.clone(),
                    worktree: destination.clone(),
                },
                Operation::RemoveWorktree {
                    id: fixture.feature.clone(),
                },
            ],
        );
        assert!(!document.worktrees.contains_key(&fixture.feature));
        assert_eq!(document.panels[&fixture.first].worktree, destination);
        assert_eq!(document.panels[&fixture.second].worktree, destination);
        assert_eq!(document.windows, before.windows);
        assert_eq!(
            document.panels[&fixture.unrelated],
            before.panels[&fixture.unrelated]
        );
        assert_eq!(document.worktrees.len(), usize::from(destination.is_some()));
    }
}
