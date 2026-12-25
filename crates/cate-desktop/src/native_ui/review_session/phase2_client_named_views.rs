use super::*;
use cate_model::AgentProvider;
use cate_protocol::{
    agent_rpc::{EditCoverage, EditFile, EditHistoryCursor},
    file_rpc::FilePath,
    repository_rpc::{ChangeKind, ChangedFile},
    terminal_rpc::SessionId,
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
        ambiguous: false,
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
        tool: None,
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
    let history = EditChanges {
        cursor: EditHistoryCursor {
            epoch: epoch.clone(),
            revision: 1,
        },
        records: vec![record.clone()],
        removed: Vec::new(),
        more: false,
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
    let row = RowKey::File(record.source.panel.clone(), request.path.clone());
    let edit = RowKey::Edit(record.id, request.path.clone());
    for id in [&first, &second] {
        let session = reviews.sessions.get_mut(id).unwrap();
        session.epoch = Some(epoch.clone());
        session.install(history.clone());
        Arc::make_mut(&mut session.screen.folds).toggle(row.clone());
        session.set_diff(edit.clone(), 0, DiffState::Shown(diff.clone()));
    }
    reviews.sync();
    let shown = |reviews: &ReviewSessions, id: &PanelId| reviews.screen().panels[id].clone();
    let original_first = shown(&reviews, &first);
    let original_second = shown(&reviews, &second);

    let session = reviews.sessions.get_mut(&first).unwrap();
    session.set_diff(edit.clone(), 2, DiffState::Loading);
    reviews.sync();
    let paged = shown(&reviews, &first);
    assert_eq!(paged.diffs[&edit].page, 2);
    assert!(!Arc::ptr_eq(&paged, &original_first));
    assert!(Arc::ptr_eq(&shown(&reviews, &second), &original_second));

    // The same records read again changes nothing.
    let session = reviews.sessions.get_mut(&first).unwrap();
    session.install(history.clone());
    reviews.sync();
    assert!(Arc::ptr_eq(&shown(&reviews, &first), &paged));
    assert!(Arc::ptr_eq(&shown(&reviews, &second), &original_second));

    let terminal = RowKey::Terminal(record.source.panel.clone());
    let session = reviews.sessions.get_mut(&first).unwrap();
    Arc::make_mut(&mut session.screen.folds).toggle(terminal.clone());
    reviews.sync();
    let folded = shown(&reviews, &first);
    assert!(!folded.folds.is_open(&terminal));
    assert_eq!(folded.diffs[&edit].page, 2);
    let other = shown(&reviews, &second);
    assert!(other.folds.is_open(&terminal));
    assert_eq!(other.diffs[&edit].page, 0);
    let session = reviews.sessions.get_mut(&second).unwrap();
    session.set_diff(edit.clone(), 9, DiffState::Loading);
    reviews.sync();
    assert_eq!(shown(&reviews, &second).diffs[&edit].page, 9);
    assert!(Arc::ptr_eq(&shown(&reviews, &first), &folded));
}
