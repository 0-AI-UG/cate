use cate_client::{RepositoryReview, RepositoryReviewRequest, ReviewRequestId};
use cate_model::EpochId;
use cate_protocol::{
    file_rpc::FilePath,
    repository_rpc::{
        ChangeKind, ChangedFile, Comparison, DiffSide, FileDiff, MAX_DIFF_SIDE_BYTES,
        RepositoryRevision,
    },
};

fn changed(name: &str) -> ChangedFile {
    ChangedFile {
        path: FilePath::Utf8(name.into()),
        previous_path: None,
        kind: ChangeKind::Modified,
    }
}

fn revision(status: u64, content: u64) -> RepositoryRevision {
    RepositoryRevision {
        epoch: EpochId::new("repository-cache").unwrap(),
        status,
        content,
    }
}

fn patch(text: &str) -> FileDiff {
    FileDiff {
        old: DiffSide::Text {
            text: "base".into(),
        },
        new: DiffSide::Text { text: text.into() },
        hunks: None,
    }
}

fn inventory(review: &mut RepositoryReview) -> ReviewRequestId {
    let Some(RepositoryReviewRequest::ChangedFiles { id, comparison }) = review.take_request()
    else {
        panic!("one Changed Files request must be ready");
    };
    assert_eq!(comparison, Comparison::Working);
    id
}

fn next_diff(review: &mut RepositoryReview, path: &FilePath) -> ReviewRequestId {
    let Some(RepositoryReviewRequest::Diff { id, request }) = review.take_request() else {
        panic!("one diff request must be ready");
    };
    assert_eq!(&request.path, path);
    assert_eq!(request.comparison, Comparison::Working);
    id
}

#[test]
fn repository_cache_shares_pending_reads_and_reuses_the_diff_until_content_changes() {
    let mut review = RepositoryReview::default();
    review.observe_revision(revision(1, 1));
    assert!(review.set_comparison(Comparison::Working));
    let comparison = inventory(&mut review);
    assert!(!review.set_comparison(Comparison::Working));
    assert!(review.take_request().is_none());

    let file = changed("first.txt");
    assert!(review.complete_changed_files(comparison, vec![file.clone()]));
    assert!(!review.set_comparison(Comparison::Working));
    assert_eq!(review.files(), std::slice::from_ref(&file));

    assert!(review.expand(&file.path));
    let pending = next_diff(&mut review, &file.path);
    assert!(!review.expand(&file.path));
    assert!(review.take_request().is_none());
    let first = patch("first");
    assert!(review.complete_diff(pending, first.clone()));
    assert!(review.collapse(&file.path));
    assert!(review.expand(&file.path));
    assert_eq!(review.diff(&file.path), Some(&first));
    assert!(review.take_request().is_none());

    assert!(review.observe_revision(revision(1, 2)));
    assert_eq!(review.files(), std::slice::from_ref(&file));
    let next = next_diff(&mut review, &file.path);
    assert_ne!(next, pending);
    let next_diff = patch("next");
    assert!(review.complete_diff(next, next_diff.clone()));
    assert_eq!(review.diff(&file.path), Some(&next_diff));
}

#[test]
fn a_repository_inventory_refresh_keeps_the_last_success_until_the_replacement_arrives() {
    let mut review = RepositoryReview::default();
    let comparison = Comparison::Working;
    review.observe_revision(revision(1, 1));
    assert!(review.set_comparison(comparison.clone()));
    let first = inventory(&mut review);
    assert!(!review.set_comparison(comparison.clone()));
    assert!(review.take_request().is_none());

    let original = changed("first.txt");
    assert!(review.complete_changed_files(first, vec![original.clone()]));
    assert!(!review.set_comparison(comparison.clone()));
    assert!(review.take_request().is_none());

    assert!(review.observe_revision(revision(2, 2)));
    let refreshed = inventory(&mut review);
    assert_ne!(refreshed, first);
    assert_eq!(review.files(), std::slice::from_ref(&original));
    assert!(!review.set_comparison(comparison));
    assert!(review.take_request().is_none());

    let replacement = changed("next.txt");
    assert!(review.complete_changed_files(refreshed, vec![replacement.clone()]));
    assert_eq!(review.files(), [replacement]);
}

#[test]
fn older_repository_reads_cannot_replace_the_newer_inventory_or_diff() {
    let mut review = RepositoryReview::default();
    review.observe_revision(revision(1, 1));
    assert!(review.set_comparison(Comparison::Working));
    let old_inventory = inventory(&mut review);
    assert!(review.observe_revision(revision(2, 2)));
    let current_inventory = inventory(&mut review);
    let selected = changed("current.txt");
    assert!(review.complete_changed_files(current_inventory, vec![selected.clone()]));
    assert!(!review.complete_changed_files(old_inventory, vec![changed("obsolete.txt")]));
    assert!(!review.request_failed(old_inventory));
    assert_eq!(review.files(), std::slice::from_ref(&selected));
    assert!(review.inventory_ready());

    assert!(review.expand(&selected.path));
    let old_diff = next_diff(&mut review, &selected.path);
    assert!(review.observe_revision(revision(2, 3)));
    let new_diff = next_diff(&mut review, &selected.path);
    let current = patch("current");
    assert!(review.complete_diff(new_diff, current.clone()));
    assert!(!review.complete_diff(old_diff, patch("obsolete")));
    assert!(!review.request_failed(old_diff));
    assert_eq!(review.diff(&selected.path), Some(&current));
}

#[test]
fn unversioned_inventory_retry_preserves_the_last_success_across_a_read_failure() {
    let mut review = RepositoryReview::default();
    assert!(review.set_comparison(Comparison::Working));
    let first = inventory(&mut review);
    let original = changed("original.txt");
    assert!(review.complete_changed_files(first, vec![original.clone()]));

    assert!(review.invalidate_working_comparison(true));
    let retry = inventory(&mut review);
    assert_eq!(review.files(), std::slice::from_ref(&original));
    assert!(!review.set_comparison(Comparison::Working));
    assert!(review.take_request().is_none());
    assert!(review.request_failed(retry));
    assert_eq!(review.files(), std::slice::from_ref(&original));
    assert!(!review.inventory_ready());
    assert!(review.take_request().is_none());

    assert!(review.set_comparison(Comparison::Working));
    let current = inventory(&mut review);
    let results = vec![original, changed("fresh.txt")];
    assert_ne!(current, retry);
    assert!(review.complete_changed_files(current, results.clone()));
    assert!(!review.request_failed(retry));
    assert!(review.inventory_ready());
    assert_eq!(review.files(), results);
}

#[test]
fn repository_diff_cache_evicts_old_results_under_capacity_without_dropping_the_visible_diff() {
    let mut review = RepositoryReview::default();
    assert!(review.set_comparison(Comparison::Working));
    let inventory = inventory(&mut review);
    let rows: Vec<_> = (0..20)
        .map(|index| changed(&format!("row-{index:02}.txt")))
        .collect();
    assert!(review.complete_changed_files(inventory, rows.clone()));

    let visible = &rows[0].path;
    let pinned = patch("visible");
    assert!(review.expand(visible));
    let request = next_diff(&mut review, visible);
    assert!(review.complete_diff(request, pinned.clone()));

    let revisited = &rows[1].path;
    let revisited_patch = patch("row 1");
    for (index, row) in rows.iter().enumerate().skip(1) {
        assert!(review.expand(&row.path));
        let request = next_diff(&mut review, &row.path);
        let text = if index % 2 == 0 {
            "x".repeat(MAX_DIFF_SIDE_BYTES)
        } else {
            format!("row {index}")
        };
        assert!(review.complete_diff(request, patch(&text)));
        assert!(review.collapse(&row.path));
        if index == 15 {
            assert!(review.expand(revisited));
            assert_eq!(review.diff(revisited), Some(&revisited_patch));
            assert!(review.take_request().is_none());
            assert!(review.collapse(revisited));
        }
    }
    assert_eq!(review.diff(visible), Some(&pinned));
    assert!(review.expand(revisited));
    assert_eq!(review.diff(revisited), Some(&revisited_patch));
    assert!(review.take_request().is_none());
    assert!(review.collapse(revisited));

    let newest = &rows.last().unwrap().path;
    assert!(review.expand(newest));
    assert!(review.diff(newest).is_some());
    assert!(review.take_request().is_none());
    assert!(review.collapse(newest));

    let oldest_collapsed = &rows[2].path;
    assert!(review.expand(oldest_collapsed));
    assert!(review.diff(oldest_collapsed).is_none());
    let request = next_diff(&mut review, oldest_collapsed);
    assert!(!review.complete_diff(request, patch(&"x".repeat(MAX_DIFF_SIDE_BYTES + 1))));
    assert!(review.diff_failed(oldest_collapsed));
    assert_eq!(review.diff(visible), Some(&pinned));
}
