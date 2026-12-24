use super::*;
use cate_model::AgentProvider;
use cate_protocol::{
    agent_rpc::{EditCoverage, EditFile, EditHistoryCursor},
    file_rpc::FilePath,
    repository_rpc::{ChangeKind, ChangedFile},
};

#[test]
fn review_panels_keep_independent_diff_pages_and_collapse_state_without_republishing_duplicates() {
    let first = PanelId::new("first-review").unwrap();
    let second = PanelId::new("second-review").unwrap();
    let epoch = EpochId::new("review-state").unwrap();
    let file = EditFile {
        changed: ChangedFile {
            path: FilePath::Utf8("fixture.txt".into()),
            previous_path: None,
            kind: ChangeKind::Added,
        },
        coverage: EditCoverage::Unavailable,
        additions: None,
        deletions: None,
        commit: Some(cate_protocol::agent_rpc::EditCommit {
            id: "0123456789abcdef0123456789abcdef01234567".into(),
            message: None,
            date: None,
        }),
        uncommitted: false,
    };
    let record = RecordedEdit {
        id: 1,
        source: SessionId {
            epoch: epoch.clone(),
            panel: PanelId::new("agent").unwrap(),
            generation: 1,
        },
        provider: AgentProvider::Codex.into(),
        conversation: "fixture".into(),
        turn: None,
        pull_request: Some(19),
        source_title: None,
        created_at: None,
        files: vec![file.clone()],
    };
    let request = EditDiffRequest {
        record: 1,
        path: file.changed.path.clone(),
        page: 0,
    };
    let page = EditHistoryPage {
        cursor: EditHistoryCursor {
            epoch: epoch.clone(),
            revision: 1,
        },
        records: vec![record.clone()],
        next: None,
        incomplete: false,
        lines: vec![],
    };
    let mut reviews = ReviewSessions::default();
    reviews.reconcile(None, &[first.clone(), second.clone()], true);
    let diff = Arc::new(EditDiff {
        file,
        page: 0,
        pages: 1,
        sections: Vec::new(),
        fragment: None,
    });
    for id in [&first, &second] {
        let session = reviews.sessions.get_mut(id).unwrap();
        session.epoch = Some(epoch.clone());
        session.install_page(page.clone());
        session.screen.open = Arc::new(vec![OpenReviewFile {
            request: request.clone(),
            record: Arc::new(record.clone()),
            diff: Some(diff.clone()),
            page: 0,
        }]);
    }
    reviews.sync();
    let original_first = reviews.screen().panels[&first].clone();
    let original_second = reviews.screen().panels[&second].clone();

    reviews
        .sessions
        .get_mut(&first)
        .unwrap()
        .turn_diff_page(&diff, 0, 2);
    reviews.sync();
    let paged = reviews.screen().panels[&first].clone();
    assert_eq!(paged.open_file(&request).unwrap().page, 2);
    assert!(!Arc::ptr_eq(&paged, &original_first));
    assert!(Arc::ptr_eq(
        &reviews.screen().panels[&second],
        &original_second
    ));

    let session = reviews.sessions.get_mut(&first).unwrap();
    // A click that was already answered changes nothing.
    session.turn_diff_page(&diff, 0, 2);
    session.install_page(page.clone());
    reviews.sync();
    assert!(Arc::ptr_eq(&reviews.screen().panels[&first], &paged));
    assert!(Arc::ptr_eq(
        &reviews.screen().panels[&second],
        &original_second
    ));

    let collapsed = ReviewCommitGroup::for_record(&record).unwrap();
    reviews
        .sessions
        .get_mut(&first)
        .unwrap()
        .toggle_commit(collapsed);
    reviews.sync();
    let shown = &reviews.screen().panels;
    assert!(shown[&first].record_collapsed(&record));
    assert_eq!(shown[&first].open_file(&request).unwrap().page, 2);
    assert!(!shown[&second].record_collapsed(&record));
    assert_eq!(shown[&second].open_file(&request).unwrap().page, 0);
    let unchanged_first = shown[&first].clone();
    reviews
        .sessions
        .get_mut(&second)
        .unwrap()
        .turn_diff_page(&diff, 0, 9);
    reviews.sync();
    assert_eq!(
        reviews.screen().panels[&second]
            .open_file(&request)
            .unwrap()
            .page,
        9
    );
    assert!(Arc::ptr_eq(
        &reviews.screen().panels[&first],
        &unchanged_first
    ));
}
