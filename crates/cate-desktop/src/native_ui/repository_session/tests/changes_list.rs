//! The Changes list and the line above it.
use super::super::*;
use cate_protocol::repository_rpc::{
    BranchPosition, ChangeArea, ChangeKind, CombinedStatusRow, FileStatus, LinkedCheckout,
    LinkedWorktree, WorktreeInventory, WorktreeRecord,
};

fn path(name: &str) -> FilePath {
    FilePath::Utf8(name.into())
}

fn list(names: &[&str]) -> CombinedRepositoryStatus {
    CombinedRepositoryStatus {
        repository_present: true,
        head: Some("a".repeat(40)),
        position: Some(BranchPosition {
            branch: Some(path("refs/heads/main")),
            ahead: 2,
            behind: 1,
        }),
        rows: names
            .iter()
            .map(|name| CombinedStatusRow {
                index_path: path(name),
                staged: None,
                working: Some(FileStatus {
                    path: path(name),
                    previous_path: None,
                    area: ChangeArea::Working,
                    kind: ChangeKind::Modified,
                }),
                net: None,
            })
            .collect(),
        ..Default::default()
    }
}

pub(super) fn changes(names: &[&str]) -> RepositorySession {
    let mut session = RepositorySession {
        epoch: Some(EpochId::new("changes-list").unwrap()),
        screen: RepositoryScreen::Closed,
        ..RepositorySession::default()
    };
    session.open();
    session.accept_combined_status(list(names));
    session
}

pub(super) fn shown(session: &RepositorySession) -> &RepositorySnapshot {
    match session.screen() {
        RepositoryScreen::Open(snapshot) => snapshot,
        _ => panic!("repository view"),
    }
}

#[test]
fn pull_and_push_bind_the_shown_branch_and_leave_the_list_open() {
    for operation in [
        RemoteOperation::Fetch,
        RemoteOperation::Pull,
        RemoteOperation::Push,
    ] {
        let mut session = changes(&["file"]);
        session.act(RepositoryAction::ChangesRemote {
            checkout: None,
            operation,
        });
        let mutation = session.branch_mutation.take().unwrap();
        let expected = PullFastForwardRequest {
            checkout: None,
            expected_head: "a".repeat(40),
            expected_branch: path("refs/heads/main"),
        };
        assert_eq!(
            mutation,
            match operation {
                RemoteOperation::Fetch =>
                    BranchMutation::Fetch(FetchRemoteRequest { remote: None }),
                RemoteOperation::Pull => BranchMutation::Pull(expected),
                RemoteOperation::Push => BranchMutation::Push(expected),
            }
        );
        assert!(!shown(&session).remote_available(operation));

        // A failure is told beside the list, which stays.
        let refused = DocumentTransportError::Io(std::io::Error::other("no route"));
        session.finish_branch_mutation(&mutation, Err(refused));
        let snapshot = shown(&session);
        assert!(snapshot.combined.is_some() && snapshot.sources.is_none());
        assert!(snapshot.branch_error.as_ref().unwrap().contains("no route"));
        assert!(session.source_request.is_none());
        assert!(shown(&session).remote_available(operation));
    }
}

#[test]
fn a_detached_head_can_only_fetch() {
    let mut session = changes(&[]);
    let mut detached = list(&[]);
    detached.position = Some(BranchPosition::default());
    session.accept_combined_status(detached);
    assert!(shown(&session).remote_available(RemoteOperation::Fetch));
    for operation in [RemoteOperation::Pull, RemoteOperation::Push] {
        assert!(!shown(&session).remote_available(operation));
        session.act(RepositoryAction::ChangesRemote {
            checkout: None,
            operation,
        });
        assert!(session.branch_mutation.is_none());
    }
}

/// Opens a row's diff and answers its request.
pub(super) fn open_row(session: &mut RepositorySession, name: &str, text: &str) {
    session.act(RepositoryAction::SelectCombined {
        checkout: None,
        key: path(name),
    });
    answer_diff(session, name, text);
}

fn answer_diff(session: &mut RepositorySession, name: &str, text: &str) {
    let request = shown(session).combined.as_ref().unwrap().rows[&path(name)].request(None);
    session.accept_combined_diff(
        &request,
        CombinedFileDiff {
            staged: None,
            working: Some(FileDiff {
                old: DiffSide::Missing,
                new: DiffSide::Text { text: text.into() },
                hunks: None,
            }),
            net: None,
        },
    );
}

pub(super) fn shown_text(session: &RepositorySession, name: &str) -> Option<String> {
    match shown(session).expanded.get(&path(name))? {
        ExpandedRepositoryFile::Combined(diff) => match &diff.working.as_ref()?.new {
            DiffSide::Text { text } => Some(text.clone()),
            _ => None,
        },
        _ => None,
    }
}

#[test]
fn an_open_diff_stays_until_the_refreshed_one_replaces_it() {
    let mut session = changes(&["one", "two"]);
    open_row(&mut session, "one", "first");
    session.act(RepositoryAction::Refresh);
    assert!(!shown(&session).inventory_ready);
    assert_eq!(shown_text(&session, "one").as_deref(), Some("first"));

    // A press during the refresh is not lost.
    session.act(RepositoryAction::SelectCombined {
        checkout: None,
        key: path("two"),
    });
    assert!(shown(&session).expanded.contains_key(&path("two")));
    session.accept_combined_status(list(&["one", "two"]));
    assert!(session.pending);
    answer_diff(&mut session, "one", "second");
    assert_eq!(shown_text(&session, "one").as_deref(), Some("second"));
}

#[test]
fn another_section_leaves_the_changes_as_they_were() {
    let mut session = changes(&["one"]);
    open_row(&mut session, "one", "first");
    let RepositoryScreen::Open(snapshot) = &mut session.screen else {
        panic!("repository view");
    };
    Arc::make_mut(snapshot).sources =
        Some(RepositorySources::Branches(Arc::new(BranchInventory {
            repository_present: true,
            current: None,
            head: None,
            branches: Vec::new(),
        })));
    session.act(RepositoryAction::Refresh);
    assert!(matches!(
        session.source_request,
        Some(SourceRequest::Branches)
    ));
    session.act(RepositoryAction::CompareCombined);
    assert!(session.source_request.is_none() && shown(&session).sources.is_none());
    assert_eq!(shown_text(&session, "one").as_deref(), Some("first"));
}

#[test]
fn a_row_is_staged_without_being_expanded_also_when_whitespace_is_ignored() {
    let mut session = changes(&["one", "two"]);
    session.act(RepositoryAction::SetIgnoreWhitespace(true));
    session.accept_combined_status(list(&["one", "two"]));
    session.act(RepositoryAction::IndexFile {
        key: path("two"),
        edit: IndexEdit::Stage,
    });
    let requests = session.index_all.take().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path, path("two"));
    // One change at a time, and a row only offers what it has.
    let edit = |session: &RepositorySession, edit| shown(session).file_edit(&path("one"), edit);
    assert!(edit(&session, IndexEdit::Stage).is_none());
    session.finish_index_all(None);
    assert!(edit(&session, IndexEdit::Stage).is_some());
    assert!(edit(&session, IndexEdit::Unstage).is_none());
}

#[test]
fn a_refused_change_is_told_until_it_is_dismissed() {
    let mut session = changes(&["one"]);
    session.finish_index_all(Some("refused".into()));
    session.accept_combined_status(list(&["one"]));
    assert_eq!(shown(&session).change_error.as_deref(), Some("refused"));
    session.act(RepositoryAction::DismissChangeError);
    assert_eq!(shown(&session).change_error, None);
}

fn discard_plan(session: &mut RepositorySession, name: &str) -> Arc<DiscardPlan> {
    session.act(RepositoryAction::DiscardFile(path(name)));
    let Some(RepositoryDiscard::Preparing(request)) = session.discard_state().cloned() else {
        panic!("a plan is prepared first");
    };
    assert_eq!(request.path, path(name));
    let plan = DiscardPlan {
        request: request.clone(),
        observation: [0; 32],
        diff: FileDiff {
            old: DiffSide::TooLarge,
            new: DiffSide::TooLarge,
            hunks: None,
        },
    };
    session.accept_discard_plan(&request, Ok(plan));
    let Some(RepositoryDiscard::Confirming(plan)) = session.discard_state().cloned() else {
        panic!("a person confirms the plan");
    };
    assert!(!session.mutating_repository_file());
    plan
}

#[test]
fn a_discard_applies_only_the_plan_the_person_confirmed() {
    let mut session = changes(&["keep", "lose"]);
    let cancelled = discard_plan(&mut session, "lose");
    session.act(RepositoryAction::CancelDiscard(Arc::clone(&cancelled)));
    session.act(RepositoryAction::ConfirmDiscard(Arc::clone(&cancelled)));
    assert!(session.discard_state().is_none());

    let current = discard_plan(&mut session, "lose");
    session.act(RepositoryAction::ConfirmDiscard(cancelled));
    assert!(!session.mutating_repository_file());
    // The question stays while other files change.
    session.observe_primary(RepositoryRevision {
        epoch: EpochId::new("changes-list").unwrap(),
        status: 2,
        content: 2,
    });
    session.accept_combined_status(list(&["keep", "lose", "new"]));
    session.act(RepositoryAction::ConfirmDiscard(Arc::clone(&current)));
    assert!(matches!(session.discard_state(),
        Some(RepositoryDiscard::Applying(plan)) if Arc::ptr_eq(plan, &current)));
    assert!(session.mutating_repository_file());
}

#[test]
fn discard_is_offered_for_every_kind_git_restores_and_for_untracked_files() {
    for (kind, offered) in [
        (ChangeKind::Modified, true),
        (ChangeKind::TypeChanged, true),
        (ChangeKind::Deleted, true),
        (ChangeKind::Untracked, true),
        (ChangeKind::Added, false),
        (ChangeKind::Renamed, false),
        (ChangeKind::Conflicted, false),
    ] {
        let mut session = changes(&[]);
        let mut status = list(&["file"]);
        status.rows[0].working.as_mut().unwrap().kind = kind;
        session.accept_combined_status(status);
        let discard = shown(&session).file_discard(&path("file"));
        assert_eq!(discard.is_some(), offered, "{kind:?}");
    }
}

#[test]
fn what_failed_is_told_in_one_place_and_dismissed_there() {
    let mut session = changes(&["one"]);
    let RepositoryScreen::Open(snapshot) = &mut session.screen else {
        panic!("repository view");
    };
    let snapshot = Arc::make_mut(snapshot);
    snapshot.branch_error = Some("no route".into());
    snapshot.stash_error = Some("nothing to stash".into());
    assert_eq!(snapshot.action_error().unwrap(), "no route");
    session.act(RepositoryAction::DismissChangeError);
    assert!(shown(&session).action_error().is_none());
}

#[test]
fn the_checkouts_stay_known_and_one_of_them_is_shown() {
    let mut session = changes(&["one"]);
    assert!(session.checkouts_due);
    let linked = |observation: &str| LinkedWorktree {
        registration: path("topic"),
        locked: false,
        observation: Some(observation.repeat(64)),
        checkout: LinkedCheckout::Ready {
            path: path("/private/topic"),
        },
    };
    let inventory = WorktreeInventory {
        repository_present: true,
        linked: vec![linked("b")],
        records: vec![WorktreeRecord::Adopted {
            registration: path("topic"),
        }],
        archives: vec![],
    };
    session.observe_worktrees(Ok(inventory), None);
    assert!(!session.checkouts_due && shown(&session).sources.is_none());
    session.act(RepositoryAction::ReviewWorktree(Box::new(linked("a"))));
    assert!(session.checkout().is_none());
    session.act(RepositoryAction::ReviewWorktree(Box::new(linked("b"))));
    assert_eq!(session.checkout().unwrap().registration, path("topic"));
    assert!(shown(&session).checkouts.is_some());
    session.act(RepositoryAction::ReviewPrimary);
    assert!(session.checkout().is_none() && shown(&session).checkouts.is_some());
}
