use super::*;

#[test]
fn collapsed_file_rejects_late_diff_while_other_file_remains_expanded() {
    let epoch = EpochId::new("legacy-review").unwrap();
    let mut session = RepositorySession {
        epoch: Some(epoch.clone()),
        screen: RepositoryScreen::Closed,
        ..RepositorySession::default()
    };
    let first = FilePath::Utf8("a.ts".into());
    let second = FilePath::Utf8("b.ts".into());
    session.open();
    session.observe_primary(RepositoryRevision {
        epoch,
        status: 1,
        content: 1,
    });
    let Some(RepositoryReviewRequest::ChangedFiles { id, .. }) = session.review.take_request()
    else {
        panic!("expected a change inventory request");
    };
    assert!(
        session.review.complete_changed_files(
            id,
            [&first, &second]
                .into_iter()
                .map(|path| ChangedFile {
                    path: path.clone(),
                    kind: ChangeKind::Modified,
                    previous_path: None,
                })
                .collect(),
        )
    );
    session.publish();
    session.act(RepositoryAction::Select(first.clone()));
    let Some(RepositoryReviewRequest::Diff { id: late, request }) = session.review.take_request()
    else {
        panic!("expected the first file's diff request");
    };
    assert_eq!(request.path, first);
    assert!(matches!(session.screen(), RepositoryScreen::Open(snapshot)
        if matches!(snapshot.expanded.get(&first), Some(ExpandedRepositoryFile::Loading))));

    session.act(RepositoryAction::Select(first.clone()));
    session.act(RepositoryAction::Select(second.clone()));
    let Some(RepositoryReviewRequest::Diff {
        id: current,
        request,
    }) = session.review.take_request()
    else {
        panic!("expected the other file's diff request");
    };
    assert_eq!(request.path, second);
    let diff = |text: &str| FileDiff {
        old: DiffSide::Text { text: "old".into() },
        new: DiffSide::Text { text: text.into() },
        hunks: None,
    };
    assert!(session.review.complete_diff(current, diff("second")));
    assert!(!session.review.complete_diff(late, diff("late first")));
    session.publish();
    assert!(matches!(session.screen(), RepositoryScreen::Open(snapshot)
        if !snapshot.expanded.contains_key(&first)
            && matches!(snapshot.expanded.get(&second), Some(ExpandedRepositoryFile::Diff(value))
                if value.as_ref() == &diff("second"))));
}

#[test]
#[ignore = "gap: repository-review-reopen-cached-diff"]
fn reopening_review_keeps_summaries_and_expanded_diff_visible_during_refresh() {
    let (mut session, path, diff) = index_selection(Comparison::Working, None);
    assert!(matches!(session.screen(), RepositoryScreen::Open(snapshot)
        if snapshot.inventory_ready && matches!(snapshot.expanded.get(&path),
            Some(ExpandedRepositoryFile::Diff(value)) if value.as_ref() == &diff)));

    session.close();
    session.open_focused(path.clone());
    let RepositoryScreen::Open(snapshot) = session.screen() else {
        panic!("expected the reopened repository review");
    };
    assert!(snapshot.files.iter().any(|file| file.path == path));
    assert!(
        matches!(snapshot.expanded.get(&path), Some(ExpandedRepositoryFile::Diff(value))
        if value.as_ref() == &diff)
    );
}

#[test]
fn inspecting_history_preserves_the_visible_commit_draft() {
    let mut session = RepositorySession {
        screen: RepositoryScreen::Closed,
        ..RepositorySession::default()
    };
    session.open();
    session.act(RepositoryAction::CompareCombined);
    session.reconcile_commit_view();
    let draft = "main draft";
    session.update_commit_draft(&None, draft.into());

    let id = "a".repeat(40);
    let history = Arc::new(HistoryPage {
        repository_present: true,
        head: Some(id.clone()),
        commits: vec![HistoryCommit {
            hash: id.clone(),
            parents: vec![],
            title: "Fix login".into(),
            author_name: "Fixture".into(),
            author_email: "fixture@example.invalid".into(),
            author_seconds: 0,
            author_offset_seconds: 0,
            shallow: false,
        }],
        next: None,
        truncated: false,
    });
    let RepositoryScreen::Open(snapshot) = &mut session.screen else {
        panic!("expected open Repository");
    };
    assert_eq!(snapshot.commit.as_ref().unwrap().draft, draft);
    Arc::make_mut(snapshot).sources = Some(RepositorySources::History(Arc::clone(&history)));
    session.act(RepositoryAction::CompareCommit {
        checkout: None,
        history: Arc::clone(&history),
        hash: id.clone(),
    });
    session.reconcile_commit_view();
    let RepositoryScreen::Open(snapshot) = session.screen() else {
        panic!("expected to inspect the commit in Repository");
    };
    assert_eq!(snapshot.comparison, Comparison::Commit { id });
    assert!(
        matches!(&snapshot.sources, Some(RepositorySources::History(current))
        if Arc::ptr_eq(current, &history))
    );
    assert_eq!(
        snapshot.commit.as_ref().map(|form| form.draft.as_str()),
        Some(draft)
    );

    session.act(RepositoryAction::CompareCombined);
    session.reconcile_commit_view();
    assert!(matches!(session.screen(), RepositoryScreen::Open(snapshot)
        if snapshot.combined.is_some() && snapshot.commit.as_ref().is_some_and(|form| form.draft == draft)));
}

#[test]
fn punctuation_only_worktree_name_never_reaches_the_runtime() {
    let mut session = RepositorySession {
        screen: RepositoryScreen::Open(Arc::new(RepositorySnapshot::default())),
        ..RepositorySession::default()
    };
    let commit = "a".repeat(40);
    let RepositoryScreen::Open(snapshot) = &mut session.screen else {
        panic!("expected open Repository");
    };
    Arc::make_mut(snapshot).sources = Some(RepositorySources::Worktrees(WorktreeView {
        captured_head: Some(commit.clone()),
        ..WorktreeView::default()
    }));
    assert!(!valid_worktree_name("  !! "));
    session.act(RepositoryAction::CreateWorktree(CreateWorktreeRequest {
        name: "  !! ".into(),
        commit: commit.clone(),
    }));
    assert!(session.worktree_request.is_none());
    assert!(session.create_intent.is_none());

    let valid = CreateWorktreeRequest {
        name: "fix-login".into(),
        commit,
    };
    session.act(RepositoryAction::CreateWorktree(valid.clone()));
    assert!(
        matches!(session.worktree_request, Some(WorktreeRequest::Create(request)) if request == valid)
    );
}
