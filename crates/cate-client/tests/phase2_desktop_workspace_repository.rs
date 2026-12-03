use cate_client::{RepositoryReview, RepositoryReviewRequest};
use cate_model::EpochId;
use cate_protocol::{
    file_rpc::FilePath,
    repository_rpc::{
        ChangeKind, ChangedFile, Comparison, DiffHunk, DiffSide, FileDiff, RepositoryRevision,
    },
};

fn changed(name: &str) -> ChangedFile {
    ChangedFile {
        path: FilePath::Utf8(name.into()),
        kind: ChangeKind::Modified,
        previous_path: None,
    }
}

#[test]
fn repository_inventory_is_pending_until_the_first_status_publishes_all_changed_rows() {
    let mut review = RepositoryReview::default();
    assert!(review.set_comparison(Comparison::Working));
    let Some(RepositoryReviewRequest::ChangedFiles { id, comparison }) = review.take_request()
    else {
        panic!("opening Changes must request its inventories");
    };
    assert_eq!(comparison, Comparison::Working);
    assert!(!review.inventory_ready());
    assert!(review.files().is_empty());
    assert!(review.take_request().is_none());

    let revision = RepositoryRevision {
        epoch: EpochId::new("source-control-first-status").unwrap(),
        status: 1,
        content: 1,
    };
    assert!(review.observe_revision(revision));
    assert!(!review.inventory_ready());
    let Some(RepositoryReviewRequest::ChangedFiles { id: current, .. }) = review.take_request()
    else {
        panic!("the current Git status must request its file rows");
    };
    assert!(!review.complete_changed_files(id, Vec::new()));
    assert!(
        !review.inventory_ready(),
        "a superseded empty response is no inventory"
    );
    let file = changed("changed.ts");
    assert!(review.complete_changed_files(current, vec![file.clone()]));
    assert!(review.inventory_ready());
    assert_eq!(review.files(), [file]);
}

#[test]
fn comparison_lists_all_files_before_loading_one_complete_diff_on_expansion() {
    let mut review = RepositoryReview::default();
    assert!(review.set_comparison(Comparison::Working));
    let Some(RepositoryReviewRequest::ChangedFiles { id, .. }) = review.take_request() else {
        panic!("opening a comparison must request its summary");
    };
    let selected = changed("middle.txt");
    let rows = [changed("first.txt"), selected.clone(), changed("third.txt")];
    assert!(review.complete_changed_files(id, rows.to_vec()));
    assert_eq!(review.files(), rows);
    assert!(
        review.take_request().is_none(),
        "file rows alone must not request diffs"
    );

    assert!(review.expand(&selected.path));
    let Some(RepositoryReviewRequest::Diff { id, request }) = review.take_request() else {
        panic!("expanding one summary must request its diff");
    };
    assert_eq!(request.path, selected.path);
    let long_diff = FileDiff {
        old: DiffSide::Text {
            text: "a\n".repeat(5000),
        },
        new: DiffSide::Text {
            text: "a\n".repeat(4999) + "b\n",
        },
        hunks: Some(vec![DiffHunk {
            old_start: 4999,
            old_end: 5000,
            new_start: 4999,
            new_end: 5000,
        }]),
    };
    assert!(review.complete_diff(id, long_diff.clone()));
    assert_eq!(review.files(), rows);
    assert_eq!(review.diff(&selected.path), Some(&long_diff));
    assert!(
        review.take_request().is_none(),
        "the expanded file needs no continuation request"
    );
    assert!(review.collapse(&selected.path));
    assert_eq!(review.files(), rows);
    assert!(review.take_request().is_none());
}
