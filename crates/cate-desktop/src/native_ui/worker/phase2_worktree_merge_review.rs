use super::*;

struct WorktreeFixture {
    row: LinkedWorktree,
    root: PathBuf,
    primary: String,
    tip: String,
}

fn oid(root: &Path) -> String {
    String::from_utf8(git(root, &["rev-parse", "HEAD"]))
        .unwrap()
        .trim_end()
        .to_owned()
}

fn commit_shared(root: &Path, contents: &[u8], title: &str) {
    fs::write(root.join("shared.txt"), contents).unwrap();
    git(root, &["add", "--", "shared.txt"]);
    git(
        root,
        &[
            "-c",
            "user.name=Cate Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "--no-gpg-sign",
            "-m",
            title,
        ],
    );
}

async fn feature(worker: &mut RepositoryWorker) -> WorktreeFixture {
    commit_shared(&worker.project, b"base contents\n", "base");
    let primary = oid(&worker.project);
    let row = worker.create("worktree-review").await;
    let root = path(&row);
    assert_eq!(oid(&root), primary);
    git(&root, &["switch", "-c", "feature"]);
    commit_shared(&root, b"feature contents\n", "feature change");
    let tip = oid(&root);
    assert_ne!(tip, primary);
    WorktreeFixture {
        row,
        root,
        primary,
        tip,
    }
}

async fn observed_review(
    worker: &mut RepositoryWorker,
    stage: &str,
    ready: impl Fn(&RepositorySnapshot) -> bool,
) -> RepositorySnapshot {
    let snapshot = tokio::time::timeout(
        Duration::from_secs(8),
        worker
            .snapshots
            .wait_for(|state| review(state).is_some_and(&ready)),
    )
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {stage}"))
    .unwrap();
    review(&snapshot).unwrap().clone()
}

async fn selected_row(
    worker: &mut RepositoryWorker,
    fixture: &WorktreeFixture,
) -> (
    Arc<cate_protocol::repository_rpc::WorktreeInventory>,
    LinkedWorktree,
) {
    let previous = review(&worker.snapshots.borrow()).and_then(|view| match &view.sources {
        Some(RepositorySources::Worktrees(worktrees)) => worktrees.inventory.clone(),
        _ => None,
    });
    worker.act(RepositoryAction::Worktrees).await;
    let view = worker
        .worktrees("fresh observed worktree inventory", |view| {
            view.inventory.as_ref().is_some_and(|inventory| {
                previous
                    .as_ref()
                    .is_none_or(|old| !Arc::ptr_eq(old, inventory))
                    && inventory.linked.iter().any(|row| {
                        row.registration == fixture.row.registration && row.observation.is_some()
                    })
            })
        })
        .await;
    let inventory = view.inventory.unwrap();
    let row = inventory
        .linked
        .iter()
        .find(|row| row.registration == fixture.row.registration)
        .unwrap()
        .clone();
    (inventory, row)
}

async fn select_review(worker: &mut RepositoryWorker, fixture: &WorktreeFixture) {
    let (_, row) = selected_row(worker, fixture).await;
    worker
        .act(RepositoryAction::ReviewWorktree(Box::new(row)))
        .await;
    observed_review(worker, "linked Working comparison", |view| {
        view.inventory_ready
            && view.comparison == Comparison::Working
            && view
                .checkout
                .as_ref()
                .is_some_and(|checkout| checkout.registration == fixture.row.registration)
    })
    .await;
}

#[tokio::test]
async fn archived_worktree_retains_its_unmerged_branch_and_explicit_deletion_reports_why() {
    with_repository(|mut worker| async move {
        let feature = feature(&mut worker).await;
        // The archive certifies the checkout at its original detached commit.
        // Leave the unmerged branch created there for the explicit delete action.
        git(&feature.root, &["switch", "--detach", &feature.primary]);
        let (_, row) = selected_row(&mut worker, &feature).await;
        worker
            .act(RepositoryAction::PrepareWorktreeRemoval(Box::new(
                row.clone(),
            )))
            .await;
        worker
            .worktrees("worktree archive confirmation", |view| {
                view.removal_target.as_deref() == Some(&row)
            })
            .await;
        worker
            .act(RepositoryAction::ConfirmWorktreeRemoval(Box::new(row)))
            .await;
        let archived = worker
            .worktrees("recoverable archive", |view| {
                view.status.as_deref() == Some("Worktree archived.")
            })
            .await;
        let inventory = archived.inventory.unwrap();
        assert!(inventory.linked.is_empty());
        assert!(inventory.archives.iter().any(|entry| {
            entry.registration == feature.row.registration
                && entry.state == WorktreeArchiveState::Recoverable
        }));
        assert!(!feature.root.exists());

        worker.act(RepositoryAction::Branches).await;
        let branches = observed_review(&mut worker, "branches after archive", |view| {
            matches!(&view.sources, Some(RepositorySources::Branches(_)))
        })
        .await;
        let Some(RepositorySources::Branches(inventory)) = branches.sources else {
            unreachable!();
        };
        let name = FilePath::Utf8("refs/heads/feature".into());
        let target = inventory
            .branches
            .iter()
            .find(|branch| branch.name == name)
            .expect("the archive must preserve the branch")
            .clone();
        assert_eq!(target.commit, feature.tip);
        worker
            .act(RepositoryAction::PrepareBranchDeletion {
                checkout: None,
                inventory,
                target,
            })
            .await;
        let confirmation = observed_review(&mut worker, "branch deletion confirmation", |view| {
            view.branch_deletion.is_some()
        })
        .await
        .branch_deletion
        .unwrap();
        worker
            .act(RepositoryAction::ConfirmBranchDeletion(confirmation))
            .await;
        let refused = observed_review(&mut worker, "unmerged branch refusal", |view| {
            !view.branch_mutating && view.branch_error.is_some()
        })
        .await;
        let error = refused.branch_error.unwrap();
        assert!(
            error.contains("Git refused to delete the branch"),
            "{error}"
        );
        assert!(error.contains("fully merged"), "{error}");
        assert_eq!(oid(&worker.project), feature.primary);
        let tip = git(&worker.project, &["rev-parse", "refs/heads/feature"]);
        assert_eq!(std::str::from_utf8(&tip).unwrap().trim_end(), feature.tip);
    })
    .await;
}

async fn integration(worker: &mut RepositoryWorker, fixture: &WorktreeFixture) -> WorktreeView {
    let (inventory, row) = selected_row(worker, fixture).await;
    worker
        .act(RepositoryAction::PrepareWorktreeIntegration {
            inventory,
            target: Box::new(row),
            direction: WorktreeIntegrationDirection::IntoPrimary,
        })
        .await;
    worker
        .worktrees("integration eligibility", |view| {
            view.integration_target.is_some() || view.status.is_some()
        })
        .await
}

#[tokio::test]
#[ignore = "gap: worktree-review-dirty-integration-eligibility"]
async fn linked_review_lists_the_commit_and_dirty_paths_before_disabling_integration() {
    let review = with_repository(|mut worker| async move {
        let fixture = feature(&mut worker).await;
        select_review(&mut worker, &fixture).await;
        assert!(
            git(
                &fixture.root,
                &["--no-optional-locks", "status", "--porcelain"]
            )
            .is_empty()
        );

        worker.act(RepositoryAction::History).await;
        let history_view = observed_review(&mut worker, "linked feature history", |view| {
            matches!(&view.sources, Some(RepositorySources::History(history))
                if history.head.as_ref() == Some(&fixture.tip))
        })
        .await;
        let Some(RepositorySources::History(history)) = history_view.sources else {
            unreachable!();
        };
        assert_eq!(history.commits[0].title, "feature change");
        assert_eq!(history.commits[0].parents, [fixture.primary.clone()]);
        worker
            .act(RepositoryAction::CompareCommit {
                checkout: history_view.checkout,
                history,
                hash: fixture.tip.clone(),
            })
            .await;
        let committed = observed_review(&mut worker, "exact committed file", |view| {
            view.inventory_ready
                && view.comparison
                    == (Comparison::Commit {
                        id: fixture.tip.clone(),
                    })
        })
        .await;
        assert_eq!(
            committed.files,
            [cate_protocol::repository_rpc::ChangedFile {
                path: FilePath::Utf8("shared.txt".into()),
                kind: ChangeKind::Modified,
                previous_path: None,
            }]
        );

        let clean = integration(&mut worker, &fixture).await;
        let confirmation = clean
            .integration_target
            .expect("clean feature branch can be applied");
        let WorktreeIntegration::Merge(merge) = confirmation.as_ref() else {
            panic!("expected a merge into primary");
        };
        assert_eq!(
            merge.source.name,
            FilePath::Utf8("refs/heads/feature".into())
        );
        assert_eq!(merge.source.commit, fixture.tip);
        assert_eq!(
            merge.destination.name,
            FilePath::Utf8("refs/heads/main".into())
        );
        assert_eq!(merge.destination.commit, fixture.primary);
        worker
            .act(RepositoryAction::CancelWorktreeIntegration(confirmation))
            .await;
        worker
            .worktrees("cancelled clean confirmation", |view| {
                view.integration_target.is_none()
            })
            .await;

        fs::write(fixture.root.join("uncommitted.txt"), b"not ready\n").unwrap();
        select_review(&mut worker, &fixture).await;
        let dirty = observed_review(&mut worker, "uncommitted worktree file", |view| {
            view.inventory_ready
                && view.comparison == Comparison::Working
                && view
                    .files
                    .iter()
                    .any(|file| file.path == FilePath::Utf8("uncommitted.txt".into()))
        })
        .await;
        assert_eq!(
            dirty.files,
            [cate_protocol::repository_rpc::ChangedFile {
                path: FilePath::Utf8("uncommitted.txt".into()),
                kind: ChangeKind::Untracked,
                previous_path: None,
            }]
        );
        let dirty_eligibility = integration(&mut worker, &fixture).await;
        assert_eq!(oid(&worker.project), fixture.primary);
        assert_eq!(
            fs::read(fixture.root.join("uncommitted.txt")).unwrap(),
            b"not ready\n"
        );
        (
            dirty_eligibility.integration_target.is_some(),
            dirty_eligibility.status,
        )
    })
    .await;
    assert!(
        !review.0,
        "linked Review showed the exact untracked file, but native integration still offered a merge confirmation"
    );
    assert!(
        review
            .1
            .is_some_and(|status| status.contains("Commit or discard"))
    );
}

#[tokio::test]
async fn detached_linked_review_has_no_current_branch_and_refuses_integration() {
    with_repository(|mut worker| async move {
        let fixture = feature(&mut worker).await;
        git(&fixture.root, &["switch", "--detach", "feature"]);
        assert_eq!(oid(&fixture.root), fixture.tip);
        select_review(&mut worker, &fixture).await;

        worker.act(RepositoryAction::Branches).await;
        let branches = observed_review(&mut worker, "detached linked branch inventory", |view| {
            matches!(&view.sources, Some(RepositorySources::Branches(branches))
                if branches.head.as_ref() == Some(&fixture.tip))
        })
        .await;
        let Some(RepositorySources::Branches(branches)) = branches.sources else {
            unreachable!();
        };
        assert!(branches.current.is_none());
        assert!(branches.branches.iter().any(|branch| branch.name
            == FilePath::Utf8("refs/heads/feature".into())
            && branch.commit == fixture.tip));

        let view = integration(&mut worker, &fixture).await;
        assert!(view.integration_target.is_none());
        assert_eq!(
            view.status.as_deref(),
            Some("Check out a local branch in the linked worktree first.")
        );
        assert_eq!(oid(&worker.project), fixture.primary);
        assert_eq!(oid(&fixture.root), fixture.tip);
        assert!(!worker.project.join(".git/MERGE_HEAD").exists());
    })
    .await;
}
