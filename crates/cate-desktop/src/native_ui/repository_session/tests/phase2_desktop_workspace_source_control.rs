use super::*;

#[test]
#[ignore = "gap: repository-history-primary-checkout"]
fn selecting_worktree_changes_preserves_the_primary_history_target() {
    let mut repo = RepositorySession {
        screen: RepositoryScreen::Closed,
        ..RepositorySession::default()
    };
    repo.open();
    repo.act(RepositoryAction::CompareCombined);
    repo.reconcile_commit_view();
    repo.update_commit_draft(&None, "main draft".into());
    let RepositoryScreen::Open(primary) = repo.screen() else {
        panic!("primary Changes must be open");
    };
    assert_eq!(primary.commit.as_ref().unwrap().draft, "main draft");

    let linked = LinkedWorktree {
        registration: FilePath::Utf8("feature".into()),
        locked: false,
        observation: Some("a".repeat(64)),
        checkout: LinkedCheckout::Ready {
            path: FilePath::Utf8("/workspace/feature".into()),
        },
    };
    let RepositoryScreen::Open(snapshot) = &mut repo.screen else {
        panic!("Repository must still be open");
    };
    Arc::make_mut(snapshot).sources = Some(RepositorySources::Worktrees(WorktreeView {
        inventory: Some(Arc::new(WorktreeInventory {
            repository_present: true,
            linked: vec![linked.clone()],
            records: vec![WorktreeRecord::Adopted {
                registration: linked.registration.clone(),
            }],
            archives: vec![],
        })),
        ..WorktreeView::default()
    }));
    repo.act(RepositoryAction::ReviewWorktree(Box::new(linked)));
    repo.act(RepositoryAction::CompareCombined);
    repo.reconcile_commit_view();
    let selected = repo
        .checkout()
        .expect("the linked checkout must be selected")
        .clone();
    assert_eq!(selected.registration, FilePath::Utf8("feature".into()));
    repo.update_commit_draft(&Some(selected.clone()), "feature draft".into());
    let RepositoryScreen::Open(changes) = repo.screen() else {
        panic!("linked Changes must be open");
    };
    assert_eq!(changes.commit.as_ref().unwrap().draft, "feature draft");
    assert_eq!(changes.checkout.as_ref(), Some(&selected));

    repo.act(RepositoryAction::History);
    assert!(matches!(
        repo.source_request,
        Some(SourceRequest::History(None))
    ));
    assert!(
        repo.history_checkout().is_none(),
        "History must queue the primary repository query even when Changes selects a worktree",
    );
}

#[test]
fn repository_files_notice_waits_for_the_first_observed_inventory() {
    let epoch = EpochId::new("source-control-pending").unwrap();
    let mut repo = RepositorySession {
        screen: RepositoryScreen::Closed,
        epoch: Some(epoch.clone()),
        ..RepositorySession::default()
    };
    repo.open();
    repo.observe_primary(RepositoryRevision {
        epoch,
        status: 1,
        content: 1,
    });
    let RepositoryScreen::Open(pending) = repo.screen() else {
        panic!("Repository must open while the first inventory is outstanding");
    };
    assert_eq!(pending.inventory_notice(), Some("Loading changed files…"));
    assert!(!pending.inventory_ready);
    let Some(RepositoryReviewRequest::ChangedFiles { id, .. }) = repo.review.take_request() else {
        panic!("Repository must request its initial changed files");
    };
    let changed = ChangedFile {
        path: FilePath::Utf8("changed.ts".into()),
        previous_path: None,
        kind: ChangeKind::Modified,
    };
    assert!(
        repo.review
            .complete_changed_files(id, vec![changed.clone()])
    );
    repo.publish();
    let RepositoryScreen::Open(ready) = repo.screen() else {
        panic!("Repository must remain visible after the first response");
    };
    assert!(ready.inventory_ready);
    assert_eq!(ready.files, [changed]);
    assert_eq!(ready.inventory_notice(), None);
}

#[test]
fn collapse_all_retires_each_expanded_file_and_keeps_comparison_summaries() {
    let epoch = EpochId::new("collapse-all-comparison").unwrap();
    let mut repo = RepositorySession {
        screen: RepositoryScreen::Closed,
        epoch: Some(epoch.clone()),
        ..RepositorySession::default()
    };
    repo.open();
    repo.observe_primary(RepositoryRevision {
        epoch,
        status: 1,
        content: 1,
    });
    let Some(RepositoryReviewRequest::ChangedFiles { id, .. }) = repo.review.take_request() else {
        panic!("Repository must request its visible changes");
    };
    let files = ["a.ts", "b.ts"].map(|name| ChangedFile {
        path: FilePath::Utf8(name.into()),
        previous_path: None,
        kind: ChangeKind::Modified,
    });
    assert!(repo.review.complete_changed_files(id, files.to_vec()));
    repo.publish();
    assert!(matches!(repo.screen(), RepositoryScreen::Open(before)
        if before.expanded.is_empty() && before.files == files));
    for file in &files {
        repo.act(RepositoryAction::Select(file.path.clone()));
    }
    assert!(matches!(repo.screen(), RepositoryScreen::Open(after)
        if files.iter().all(|file| after.expanded.contains_key(&file.path))));

    repo.act(RepositoryAction::CollapseAll);
    assert!(matches!(repo.screen(), RepositoryScreen::Open(collapsed)
        if collapsed.expanded.is_empty() && collapsed.files == files));
    assert!(
        repo.review.take_request().is_none(),
        "Collapse All must retire outstanding diff reads"
    );
}
