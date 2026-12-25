use cate_client::{RepositoryReview, RepositoryReviewRequest, ReviewRequestId};
use cate_model::EpochId;
use cate_protocol::{
    file_rpc::FilePath,
    repository_rpc::{
        ChangeKind, ChangedFile, ChangedFileList, Comparison, DiffLineCounts, DiffRequest,
        DiffSide, FileDiff, MAX_DIFF_SIDE_BYTES, RepositoryRevision,
    },
};

fn path(path: &str) -> FilePath {
    FilePath::Utf8(path.into())
}

fn changed(path: &str) -> ChangedFile {
    ChangedFile {
        path: self::path(path),
        previous_path: None,
        kind: ChangeKind::Modified,
    }
}

fn revision(epoch: &str, status: u64, content: u64) -> RepositoryRevision {
    RepositoryRevision {
        epoch: EpochId::new(epoch).unwrap(),
        status,
        content,
    }
}

fn diff() -> FileDiff {
    FileDiff {
        old: DiffSide::Text {
            text: "old\n".into(),
        },
        new: DiffSide::Binary,
        hunks: None,
    }
}

fn inventory_request(review: &mut RepositoryReview, expected: &Comparison) -> ReviewRequestId {
    let Some(RepositoryReviewRequest::ChangedFiles { id, comparison }) = review.take_request()
    else {
        panic!("expected changed files request");
    };
    assert_eq!(&comparison, expected);
    id
}

fn open_comparison(review: &mut RepositoryReview, comparison: Comparison, files: Vec<ChangedFile>) {
    assert!(review.set_comparison(comparison.clone()));
    let id = inventory_request(review, &comparison);
    assert!(review.complete_changed_files(id, files));
}

fn diff_request(review: &mut RepositoryReview) -> (ReviewRequestId, DiffRequest) {
    let Some(RepositoryReviewRequest::Diff { id, request }) = review.take_request() else {
        panic!("expected diff request");
    };
    (id, request)
}

#[test]
fn shows_summaries_and_fetches_only_the_requested_rename_in_its_native_encoding() {
    let mut review = RepositoryReview::default();
    let renamed = ChangedFile {
        path: FilePath::UnixBytes(b"new-\xff".to_vec()),
        previous_path: Some(FilePath::UnixBytes(b"old-\xff".to_vec())),
        kind: ChangeKind::Renamed,
    };
    let files = vec![changed("other"), renamed.clone()];
    open_comparison(&mut review, Comparison::Working, files.clone());
    assert!(review.inventory_ready());
    assert_eq!(review.files(), files);
    assert!(review.take_request().is_none());
    assert!(!review.expand(&path("unknown")));

    assert!(review.expand(&renamed.path));
    assert!(!review.expand(&renamed.path));
    let (id, request) = diff_request(&mut review);
    assert_eq!(
        request,
        DiffRequest {
            comparison: Comparison::Working,
            path: renamed.path.clone(),
            previous_path: renamed.previous_path,
        }
    );
    assert!(review.take_request().is_none());
    assert!(review.complete_diff(id, diff()));
    assert_eq!(review.diff(&renamed.path), Some(&diff()));
    assert_eq!(review.diff(&path("other")), None);
}

#[test]
fn discards_a_collapsed_request_and_reuses_only_a_completed_current_diff() {
    let mut review = RepositoryReview::default();
    let file = path("file");
    open_comparison(&mut review, Comparison::Staged, vec![changed("file")]);
    assert!(review.expand(&file));
    let (abandoned, _) = diff_request(&mut review);
    assert!(review.collapse(&file));
    assert!(review.expand(&file));
    let (current, _) = diff_request(&mut review);
    assert_ne!(abandoned, current);
    assert!(!review.complete_diff(abandoned, diff()));
    assert!(!review.request_failed(abandoned));
    assert!(review.diff(&file).is_none());
    assert!(review.complete_diff(current, diff()));
    assert!(review.collapse(&file));
    assert!(review.diff(&file).is_none());
    assert!(review.expand(&file));
    assert_eq!(review.diff(&file), Some(&diff()));
    assert!(review.take_request().is_none());
}

#[test]
fn collapse_all_keeps_completed_diff_and_retires_interrupted_reads() {
    let mut review = RepositoryReview::default();
    let completed = path("completed");
    let loading = path("loading");
    let failed = path("failed");
    open_comparison(
        &mut review,
        Comparison::Working,
        vec![changed("completed"), changed("loading"), changed("failed")],
    );
    assert!(review.expand(&completed));
    let (id, _) = diff_request(&mut review);
    assert!(review.complete_diff(id, diff()));
    assert!(review.expand(&failed));
    let (id, _) = diff_request(&mut review);
    assert!(review.request_failed(id));
    assert!(review.diff_failed(&failed));

    assert!(review.expand(&loading));
    let (old, _) = diff_request(&mut review);
    review.interrupt_request(old);
    assert!(review.has_queued_requests());
    assert!(review.diff_failed(&failed));
    let (retry, request) = diff_request(&mut review);
    assert_eq!(request.path, loading);
    assert_ne!(retry, old);
    assert!(!review.complete_diff(old, diff()));
    assert_eq!(review.expanded_paths().count(), 3);

    assert!(review.collapse_all());
    assert_eq!(review.expanded_paths().count(), 0);
    assert!(!review.has_queued_requests());
    assert!(!review.complete_diff(retry, diff()));
    assert!(review.expand(&completed));
    assert_eq!(review.diff(&completed), Some(&diff()));
    assert!(review.take_request().is_none());
}

#[test]
fn drops_superseded_inventory_and_diff_responses_even_when_comparison_returns() {
    let mut review = RepositoryReview::default();
    let file = path("file");
    let working = Comparison::Working;
    assert!(review.set_comparison(working.clone()));
    let obsolete = inventory_request(&mut review, &working);
    assert!(review.set_comparison(Comparison::Staged));
    open_comparison(&mut review, working.clone(), vec![changed("file")]);
    assert!(!review.complete_changed_files(obsolete, vec![changed("wrong")]));
    assert_eq!(review.files(), &[changed("file")]);
    assert!(review.expand(&file));
    let (obsolete, _) = diff_request(&mut review);
    review.clear();
    assert!(!review.inventory_ready());
    assert!(review.files().is_empty());
    open_comparison(&mut review, working, vec![changed("file")]);
    assert!(review.expand(&file));
    let (current, _) = diff_request(&mut review);
    assert!(!review.complete_diff(obsolete, diff()));
    assert!(review.complete_diff(current, diff()));
}

#[test]
fn replaces_mutable_diffs_when_content_changes_and_rescans_after_a_new_epoch() {
    let mut review = RepositoryReview::default();
    let file = path("file");
    let comparison = Comparison::Working;
    assert!(!review.observe_revision(revision("one", 1, 1)));
    open_comparison(&mut review, comparison.clone(), vec![changed("file")]);
    assert!(review.expand(&file));
    let (obsolete, _) = diff_request(&mut review);
    assert!(review.observe_revision(revision("one", 1, 2)));
    assert!(!review.observe_revision(revision("one", 1, 1)));
    assert!(review.inventory_ready());
    assert!(review.is_expanded(&file));
    let (new_content, _) = diff_request(&mut review);
    assert!(!review.complete_diff(obsolete, diff()));
    assert!(review.complete_diff(new_content, diff()));

    assert!(review.observe_revision(revision("one", 2, 3)));
    assert!(!review.inventory_ready());
    assert!(review.diff(&file).is_none());
    let disappearing = inventory_request(&mut review, &comparison);
    assert!(review.observe_revision(revision("two", 0, 0)));
    assert!(review.files().is_empty());
    assert!(!review.complete_changed_files(disappearing, vec![changed("file")]));
    let current = inventory_request(&mut review, &comparison);
    assert!(review.complete_changed_files(current, vec![changed("other")]));
    assert!(!review.is_expanded(&file));
    assert!(review.take_request().is_none());
}

#[test]
fn keeps_immutable_diffs_during_checkout_updates_but_rechecks_after_epoch_change() {
    let mut review = RepositoryReview::default();
    let file = path("file");
    let comparison = Comparison::Commit { id: "2".repeat(40) };
    assert!(!review.observe_revision(revision("one", 1, 1)));
    open_comparison(&mut review, comparison.clone(), vec![changed("file")]);
    assert!(review.expand(&file));
    let (id, request) = diff_request(&mut review);
    assert_eq!(request.comparison, comparison);
    assert!(review.complete_diff(id, diff()));
    assert!(!review.observe_revision(revision("one", 2, 2)));
    assert_eq!(review.diff(&file), Some(&diff()));
    assert!(review.take_request().is_none());
    assert!(review.observe_revision(revision("two", 0, 0)));
    assert!(review.diff(&file).is_none());
    inventory_request(&mut review, &comparison);
}

#[test]
fn bounds_cached_and_pending_diffs_and_recovers_from_failed_requests() {
    let mut review = RepositoryReview::default();
    let names: Vec<_> = (0..=16).map(|index| format!("file-{index}")).collect();
    open_comparison(
        &mut review,
        Comparison::Staged,
        names.iter().map(|name| changed(name)).collect(),
    );
    let first = path(&names[0]);
    let last = path(&names[16]);
    for name in &names[..16] {
        assert!(review.expand(&path(name)));
        let (id, _) = diff_request(&mut review);
        assert!(review.complete_diff(id, diff()));
    }
    assert!(review.collapse(&path(&names[1])));
    assert!(review.expand(&last));
    assert!(review.is_expanded(&first));
    assert!(review.diff(&first).is_some());
    let (id, _) = diff_request(&mut review);
    assert!(!review.complete_diff(
        id,
        FileDiff {
            old: DiffSide::TooLarge,
            new: DiffSide::Text {
                text: "x".repeat(MAX_DIFF_SIDE_BYTES + 1),
            },
            hunks: None,
        },
    ));
    assert!(review.take_request().is_none());
    assert!(review.expand(&last));
    let (retry, _) = diff_request(&mut review);
    assert!(review.request_failed(retry));
    assert!(review.expand(&last));
    let (retry, _) = diff_request(&mut review);
    assert!(review.complete_diff(retry, diff()));
    assert!(review.diff(&last).is_some());
    assert!(review.expand(&path(&names[1])));
    assert!(!review.is_expanded(&first));
    assert_eq!(diff_request(&mut review).1.path, path(&names[1]));
}

#[test]
fn a_row_opens_while_the_first_revision_lists_the_files_again() {
    let mut review = RepositoryReview::default();
    open_comparison(&mut review, Comparison::Working, vec![changed("a.txt")]);
    assert!(review.observe_revision(revision("a", 1, 1)));
    assert!(review.expand(&path("a.txt")));
    let id = inventory_request(&mut review, &Comparison::Working);
    assert!(review.complete_changed_files(id, vec![changed("a.txt")]));
    assert!(review.is_expanded(&path("a.txt")));
}

#[test]
fn counts_belong_to_the_files_they_came_with() {
    let counts = |additions| {
        Some(DiffLineCounts {
            additions,
            deletions: 0,
        })
    };
    let list = |counts| ChangedFileList {
        files: vec![changed("a"), changed("b")],
        truncated: false,
        counts,
    };
    let comparison = Comparison::Commit { id: "2".repeat(40) };
    let mut review = RepositoryReview::default();
    assert!(review.set_comparison(comparison.clone()));
    let id = inventory_request(&mut review, &comparison);
    assert!(review.complete_changed_files(id, list(vec![None, counts(3)])));
    assert_eq!(review.counts().len(), 1);
    assert_eq!(review.counts()[&path("b")], counts(3).unwrap());

    // Counts of other files count for none.
    assert!(review.set_comparison(Comparison::Staged));
    assert!(review.counts().is_empty());
    let id = inventory_request(&mut review, &Comparison::Staged);
    assert!(!review.complete_changed_files(id, list(vec![counts(3)])));
}
