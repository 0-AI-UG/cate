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
