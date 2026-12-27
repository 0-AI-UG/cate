use super::*;
use cate_client::{DocumentConnectionState, TrustState};
use cate_desktop::LocalDocumentSession;
use cate_foundation::paths::{DataPaths, WorkspacePaths};
use cate_model::ClientId;
use cate_protocol::ClientDeclaration;
use cate_test_support::{FixtureProcess, TestRun};
use std::{fs, path::Path, process::Command, time::Duration};

#[test]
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
    assert!(matches!(repo.source_request, Some(SourceRequest::History)));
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
    repo.act(RepositoryAction::Compare(Comparison::Working));
    repo.observe_primary(RepositoryRevision {
        epoch,
        status: 1,
        content: 1,
    });
    let RepositoryScreen::Open(pending) = repo.screen() else {
        panic!("Repository must open while the first inventory is outstanding");
    };
    assert_eq!(
        pending.inventory_notice().as_deref(),
        Some("Loading changed files…")
    );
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
    assert_eq!(ready.inventory_notice().as_deref(), None);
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
    repo.act(RepositoryAction::Compare(Comparison::Working));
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

#[test]
#[ignore = "gap: repository-branches-loading-keeps-history-empty-state"]
fn switching_from_empty_history_retires_its_empty_state_before_branches_reply() {
    let mut repo = RepositorySession {
        screen: RepositoryScreen::Closed,
        ..RepositorySession::default()
    };
    repo.open();
    repo.act(RepositoryAction::History);
    let RepositoryScreen::Open(snapshot) = &mut repo.screen else {
        panic!("Repository must stay open while History loads");
    };
    assert!(snapshot.sources.is_none());
    Arc::make_mut(snapshot).sources = Some(RepositorySources::History(Arc::new(HistoryPage {
        repository_present: true,
        head: None,
        commits: vec![],
        next: None,
        truncated: false,
    })));
    repo.source_request = None;

    repo.act(RepositoryAction::Branches);
    assert!(matches!(repo.source_request, Some(SourceRequest::Branches)));
    let RepositoryScreen::Open(snapshot) = repo.screen() else {
        panic!("Repository must stay open while Branches loads");
    };
    assert!(
        snapshot.sources.is_none(),
        "the Branches loading view must not display the previous History empty state",
    );
}

#[tokio::test]
async fn repository_sources_are_published_only_after_their_runtime_replies() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let (_run, _engine, mut client) = open_source_control_fixture(0).await;
        let mut repo = RepositorySession::default();
        repo.reconcile(Some(&client));
        repo.open();
        repo.act(RepositoryAction::History);
        assert!(repo.pending());
        assert!(matches!(repo.screen(), RepositoryScreen::Open(snapshot)
            if snapshot.sources.is_none()));

        repo.step(&mut client).await;
        let RepositoryScreen::Open(history) = repo.screen() else {
            panic!("History closes the repository");
        };
        let Some(RepositorySources::History(page)) = &history.sources else {
            panic!(
                "History failed to publish the runtime reply: {:?}",
                history.error
            );
        };
        assert!(page.repository_present);
        assert!(page.commits.is_empty());

        repo.act(RepositoryAction::Branches);
        assert!(repo.pending());
        assert!(matches!(repo.screen(), RepositoryScreen::Open(snapshot)
            if !matches!(&snapshot.sources, Some(RepositorySources::Branches(_)))));
        repo.step(&mut client).await;
        let RepositoryScreen::Open(branches) = repo.screen() else {
            panic!("Branches closes the repository");
        };
        let Some(RepositorySources::Branches(inventory)) = &branches.sources else {
            panic!(
                "Branches failed to publish the runtime reply: {:?}",
                branches.error
            );
        };
        assert!(inventory.repository_present);
        assert!(inventory.branches.is_empty());
        assert_eq!(
            inventory.current,
            Some(FilePath::Utf8("refs/heads/fixture".into()))
        );
    })
    .await
    .expect("repository response probe timed out");
}

#[tokio::test]
#[ignore = "gap: repository-history-first-page-is-shorter-than-legacy"]
async fn source_control_history_opens_with_thirty_commits() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let (_run, _engine, mut client) = open_source_control_fixture(31).await;
        let mut repo = RepositorySession::default();
        repo.reconcile(Some(&client));
        repo.open();
        repo.act(RepositoryAction::History);
        repo.step(&mut client).await;

        let RepositoryScreen::Open(snapshot) = repo.screen() else {
            panic!("History closes the repository");
        };
        let Some(RepositorySources::History(page)) = &snapshot.sources else {
            panic!(
                "History failed to publish the runtime reply: {:?}",
                snapshot.error
            );
        };
        assert!(page.repository_present);
        assert_eq!(page.commits.first().unwrap().title, "Commit 31");
        assert!(page.next.is_some());
        assert_eq!(
            page.commits.len(),
            30,
            "legacy History requests thirty rows"
        );
        assert_eq!(page.commits.last().unwrap().title, "Commit 2");
    })
    .await
    .expect("repository history page probe timed out");
}

async fn open_source_control_fixture(
    commits: u8,
) -> (TestRun, FixtureProcess, LocalReconnectSession) {
    let run = TestRun::new_in(Path::new("/tmp")).unwrap();
    let workspace = run.root().join("repo");
    fs::create_dir(&workspace).unwrap();
    let data = DataPaths::new(&run.root().join("d")).unwrap();
    let git = |args: &[&str]| {
        let output = Command::new("/usr/bin/git")
            .env_clear()
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .current_dir(&workspace)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init", "--quiet", "-b", "fixture"]);
    for index in 1..=commits {
        git(&[
            "-c",
            "user.name=Repository Response Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "core.hooksPath=/dev/null",
            "commit",
            "--quiet",
            "--allow-empty",
            "--no-gpg-sign",
            "-m",
            &format!("Commit {index}"),
        ]);
    }

    let paths = WorkspacePaths::new(&workspace, &data).unwrap();
    let engine = std::env::var_os("CATE_TEST_ENGINE").expect("inject a fixture engine");
    let mut engine = FixtureProcess::spawn(
        Command::new(engine)
            .env_clear()
            .current_dir(run.root())
            .arg("serve")
            .arg(paths.workspace())
            .arg("--data-root")
            .arg(paths.data_root())
            .args(["--shell", "/bin/sh", "--shell-home"])
            .arg(run.root()),
    )
    .unwrap();
    assert_eq!(
        engine.read_json("").await.unwrap()["runtime_id"],
        paths.runtime_id()
    );
    let mut client = LocalReconnectSession::new(
        LocalDocumentSession::new(ClientId::new("source-control-pending").unwrap()),
        paths.socket(),
        ClientDeclaration {
            kind: Default::default(),
            public_key: vec![18],
            name: "Repository Response Fixture".into(),
            features: vec![],
        },
    );
    client.enable_trust().unwrap();
    while client.session().core().state() != DocumentConnectionState::Live
        || client.session().trust().unwrap().state() != TrustState::AwaitingDecision
    {
        client.step().await.unwrap();
    }
    client.decide_trust(true).unwrap();
    while !client.session().workspace_ready()
        || client.session().trust().unwrap().state() != TrustState::Trusted
    {
        client.step().await.unwrap();
    }
    (run, engine, client)
}
