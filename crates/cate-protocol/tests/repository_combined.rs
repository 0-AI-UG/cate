use cate_protocol::{
    RpcMethod,
    file_rpc::FilePath,
    repository_rpc::{
        ChangeArea, ChangeKind, CombinedDiff, CombinedDiffRequest, CombinedFileDiff,
        CombinedRepositoryStatus, CombinedStatus, CombinedStatusRequest, CombinedStatusRow,
        DiffLineCounts, DiffSide, FileDiff, FileStatus, StatusCursor, WorktreeRepositorySelection,
    },
};

#[test]
fn staged_commit_request_requires_a_bounded_message_and_an_exact_nonempty_preview() {
    use cate_protocol::repository_rpc::{
        CommitPreparation, CreateCommit, CreateCommitRequest, MAX_COMMIT_MESSAGE_BYTES,
    };

    let mut request = CreateCommitRequest {
        preparation: CommitPreparation {
            checkout: None,
            head: None,
            staged_files: 1,
            merging: false,
            observation: [7; 32],
        },
        message: "summary\n\nbody".into(),
    };
    let encoded = serde_json::to_value(&request).unwrap();
    assert_eq!(CreateCommit::decode_params(encoded).unwrap(), request);
    assert!(request.valid());
    for message in [
        "".into(),
        " \n".into(),
        "bad\0message".into(),
        "a".repeat(MAX_COMMIT_MESSAGE_BYTES + 1),
    ] {
        request.message = message;
        assert!(!request.valid());
    }
    request.message = "summary".into();
    request.preparation.staged_files = 0;
    assert!(!request.valid());
    request.preparation.merging = true;
    assert!(request.valid());
}

#[test]
fn commit_receipt_preserves_success_when_post_publication_work_has_warnings() {
    use cate_protocol::repository_rpc::{CommitReceipt, CreateCommit};

    let commit = "c".repeat(40);
    let old_shape = serde_json::json!({ "commit": commit });
    let mut receipt = CreateCommit::decode_output(old_shape.clone()).unwrap();
    assert!(receipt.valid());
    assert!(!receipt.head_reflog_warning);
    assert!(!receipt.post_commit_hook_warning);
    assert_eq!(serde_json::to_value(&receipt).unwrap(), old_shape);
    receipt.head_reflog_warning = true;
    receipt.post_commit_hook_warning = true;
    let wire = serde_json::json!({
        "commit": commit, "headReflogWarning": true, "postCommitHookWarning": true
    });
    assert_eq!(serde_json::to_value(&receipt).unwrap(), wire);
    assert_eq!(
        CreateCommit::decode_output(wire).unwrap(),
        CommitReceipt {
            commit,
            head_reflog_warning: true,
            post_commit_hook_warning: true,
        }
    );
}

#[test]
fn combined_inventory_retains_area_paths_and_distinguishes_zero_from_unavailable_counts() {
    let path = |name: &str| FilePath::Utf8(name.into());
    let row = CombinedStatusRow {
        index_path: path("index.txt"),
        staged: Some(FileStatus {
            path: path("index.txt"),
            previous_path: Some(path("head.txt")),
            area: ChangeArea::Staged,
            kind: ChangeKind::Renamed,
        }),
        working: Some(FileStatus {
            path: path("working.txt"),
            previous_path: Some(path("index.txt")),
            area: ChangeArea::Working,
            kind: ChangeKind::Renamed,
        }),
        net: Some(DiffLineCounts {
            additions: 0,
            deletions: 0,
        }),
    };
    let mut summary = CombinedRepositoryStatus {
        repository_present: true,
        head: Some("a".repeat(40)),
        rows: vec![row.clone()],
        ..Default::default()
    };
    assert!(summary.valid());
    summary.next = Some(StatusCursor {
        path: path("working.txt"),
        list: "b".repeat(64),
    });
    assert!(summary.valid());
    summary.next.as_mut().unwrap().list.pop();
    assert!(!summary.valid());
    summary.next = None;
    summary.rows[0].net = None;
    assert!(summary.valid());
    assert_ne!(summary.rows[0], row);
    summary.rows.push(row);
    assert!(!summary.valid());
    summary.rows.pop();
    summary.rows[0].index_path = path("working.txt");
    assert!(!summary.valid());

    let raw = CombinedStatusRequest {
        checkout: None,
        ignore_whitespace: false,
        after: None,
    };
    assert!(raw.valid());
    assert_eq!(serde_json::to_value(&raw).unwrap(), serde_json::json!({}));
    assert_eq!(
        CombinedStatus::decode_params(serde_json::json!({})).unwrap(),
        raw
    );
    let filtered = CombinedStatusRequest {
        ignore_whitespace: true,
        ..raw
    };
    let wire = serde_json::json!({"ignoreWhitespace": true});
    assert_eq!(serde_json::to_value(&filtered).unwrap(), wire);
    assert_eq!(CombinedStatus::decode_params(wire).unwrap(), filtered);
    assert!(
        !CombinedStatusRequest {
            checkout: Some(WorktreeRepositorySelection {
                registration: path("../other"),
                observation: "a".repeat(64),
            }),
            ignore_whitespace: false,
            after: None,
        }
        .valid()
    );
}

#[test]
fn combined_request_carries_exact_area_rows_and_verifies_the_shared_side() {
    let path = FilePath::Utf8("notes.txt".into());
    let staged = FileStatus {
        path: path.clone(),
        previous_path: None,
        area: ChangeArea::Staged,
        kind: ChangeKind::Modified,
    };
    let mut request = CombinedDiffRequest {
        checkout: Some(WorktreeRepositorySelection {
            registration: FilePath::Utf8("linked".into()),
            observation: "a".repeat(64),
        }),
        staged: Some(staged.clone()),
        working: Some(FileStatus {
            area: ChangeArea::Working,
            ..staged
        }),
    };
    assert!(request.valid());
    assert!(CombinedDiff::request(1, &request).is_ok());

    let base = DiffSide::Text {
        text: "base\n".into(),
    };
    let index = DiffSide::Text {
        text: "staged\n".into(),
    };
    let mut result = CombinedFileDiff {
        staged: Some(FileDiff {
            old: base.clone(),
            new: index.clone(),
            hunks: None,
        }),
        working: Some(FileDiff {
            old: index,
            new: base,
            hunks: None,
        }),
        net: Some(DiffLineCounts {
            additions: 0,
            deletions: 0,
        }),
    };
    assert!(result.valid_for(&request));
    result.working.as_mut().unwrap().old = DiffSide::Missing;
    assert!(!result.valid_for(&request));
    result.working = None;
    assert!(!result.valid_for(&request));

    let working = request.working.as_mut().unwrap();
    working.area = ChangeArea::Staged;
    assert!(!request.valid());
    let working = request.working.as_mut().unwrap();
    working.area = ChangeArea::Working;
    working.previous_path = Some(FilePath::Utf8("../outside.txt".into()));
    working.kind = ChangeKind::Renamed;
    assert!(!request.valid());
}
