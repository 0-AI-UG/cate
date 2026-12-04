use super::{Repository, assert_conflict, fs, git, path, selection};
use cate_protocol::{
    file_rpc::FilePath,
    repository_rpc::{
        BranchComparisonRequest, ChangeArea, ChangeKind, HistoryPage, HistoryRequest,
        LinkedCheckout, WorktreeBranchComparisonRequest, WorktreeHistoryRequest,
        WorktreeWatchRequest, WorktreeWatchResult,
    },
};
use std::path::Path;
use std::time::Duration;

fn append_commit(checkout: &Path, file: &str, body: &[u8], title: &str) -> String {
    fs::write(checkout.join(file), body).unwrap();
    git(checkout, &["add", "--", file]);
    git(
        checkout,
        &["commit", "--no-gpg-sign", "-m", title, "--", file],
    );
    git(checkout, &["rev-parse", "HEAD"])
}

fn history_ids(page: &HistoryPage) -> impl Iterator<Item = &str> {
    assert!(page.repository_present);
    assert!(!page.truncated && page.next.is_none());
    page.commits.iter().map(|commit| commit.hash.as_str())
}

#[tokio::test]
async fn worktree_status_keeps_clean_dirty_and_diverged_checkout_observations_distinct() {
    let mut repo = Repository::start().await;
    let moving = repo.create("diverging").await;
    let lagging = repo.create("behind-only").await;
    let selected = selection(&moving);
    let unchanged = selection(&lagging);
    let original = git(&repo.root, &["rev-parse", "HEAD"]);
    let at = path(&moving);
    let history = HistoryRequest {
        limit: 16,
        cursor: None,
    };
    let worktree_history = WorktreeHistoryRequest {
        checkout: selected.clone(),
        history: history.clone(),
    };

    let WorktreeWatchResult::Changed { cursor, status } = repo
        .client
        .watch_worktree_repository(&WorktreeWatchRequest {
            checkout: selected.clone(),
            after: None,
        })
        .await
        .unwrap()
    else {
        panic!("first status should include the observed checkout");
    };
    assert!(status.changes.is_empty());
    assert_eq!(status.head.as_deref(), Some(original.as_str()));
    let initial_comparison = repo
        .client
        .repository_worktree_branch_comparison(&WorktreeBranchComparisonRequest {
            checkout: selected.clone(),
            comparison: BranchComparisonRequest {
                base: original.clone(),
                target: original.clone(),
            },
        })
        .await
        .unwrap();
    assert_eq!(initial_comparison.old, initial_comparison.new);
    assert_eq!(initial_comparison.new, original);

    fs::write(at.join("note.txt"), b"one unstaged change\n").unwrap();
    let result = tokio::time::timeout(
        Duration::from_secs(8),
        repo.client
            .watch_worktree_repository(&WorktreeWatchRequest {
                checkout: selected.clone(),
                after: Some(cursor.clone()),
            }),
    )
    .await
    .unwrap()
    .unwrap();
    let WorktreeWatchResult::Changed {
        cursor: newer,
        status,
    } = result
    else {
        panic!("one real file change should produce a fresh worktree status");
    };
    assert_ne!(cursor, newer);
    let [single] = status.changes.as_slice() else {
        panic!("{status:?}")
    };
    assert_eq!(single.path, FilePath::Utf8("note.txt".into()));
    assert_eq!(single.kind, ChangeKind::Modified);
    assert_eq!(single.area, ChangeArea::Working);
    assert_eq!(status.head.as_deref(), Some(original.as_str()));
    fs::write(at.join("note.txt"), b"baseline\n").unwrap();
    assert!(
        repo.client
            .repository_worktree_status(&selected)
            .await
            .unwrap()
            .changes
            .is_empty()
    );

    let ahead_one = append_commit(at, "local-one.txt", b"worktree one\n", "Worktree one");
    let ahead_two = append_commit(at, "local-two.txt", b"worktree two\n", "Worktree two");
    let main_one = append_commit(&repo.root, "base-one.txt", b"base one\n", "Base one");
    let divergent = repo
        .client
        .repository_worktree_branch_comparison(&WorktreeBranchComparisonRequest {
            checkout: selected.clone(),
            comparison: BranchComparisonRequest {
                base: main_one.clone(),
                target: ahead_two.clone(),
            },
        })
        .await
        .unwrap();
    assert_eq!(divergent.old, original);
    assert_eq!(divergent.new, ahead_two);
    let local_page = repo
        .client
        .repository_worktree_history(&worktree_history)
        .await
        .unwrap();
    let main_page = repo.client.repository_history(&history).await.unwrap();
    assert!(history_ids(&local_page).eq([
        ahead_two.as_str(),
        ahead_one.as_str(),
        original.as_str()
    ]));
    assert!(history_ids(&main_page).eq([main_one.as_str(), original.as_str()]));
    let status = repo
        .client
        .repository_worktree_status(&selected)
        .await
        .unwrap();
    assert_eq!(status.head.as_deref(), Some(ahead_two.as_str()));
    assert!(
        status.changes.is_empty(),
        "commit divergence is distinct from unsaved file changes"
    );

    let main_two = append_commit(&repo.root, "base-two.txt", b"base two\n", "Base two");
    let main_three = append_commit(&repo.root, "base-three.txt", b"base three\n", "Base three");
    let lag = repo
        .client
        .repository_worktree_branch_comparison(&WorktreeBranchComparisonRequest {
            checkout: unchanged.clone(),
            comparison: BranchComparisonRequest {
                base: main_three.clone(),
                target: original.clone(),
            },
        })
        .await
        .unwrap();
    assert_eq!(lag.old, original);
    assert_eq!(lag.new, original);
    let main_page = repo.client.repository_history(&history).await.unwrap();
    let lagging_page = repo
        .client
        .repository_worktree_history(&WorktreeHistoryRequest {
            checkout: unchanged.clone(),
            history,
        })
        .await
        .unwrap();
    assert!(history_ids(&lagging_page).eq([original.as_str()]));
    assert!(history_ids(&main_page).eq([
        main_three.as_str(),
        main_two.as_str(),
        main_one.as_str(),
        original.as_str()
    ]));

    fs::rename(path(&lagging), repo.fixture.root().join("parked-lagging")).unwrap();
    let inventory = repo.client.repository_worktrees().await.unwrap();
    let missing = inventory
        .linked
        .iter()
        .find(|row| row.registration == lagging.registration)
        .unwrap();
    assert!(matches!(missing.checkout, LinkedCheckout::Missing { .. }));
    assert_conflict(
        repo.client
            .repository_worktree_status(&unchanged)
            .await
            .unwrap_err(),
        "Git repository data could not be verified",
    );
    println!(
        "controlled native worktree owner returned equal clean tips, one working change, two versus one divergent commits, three base-only commits, and a distinct missing checkout error"
    );
    repo.finish().await;
}
