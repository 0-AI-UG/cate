//! The Changes list: its branch line, and Stage, Unstage and Discard on rows.
use super::super::*;
use cate_protocol::repository_rpc::{
    BranchPosition, ChangeArea, ChangeKind, CombinedStatusRow, FileStatus,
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

fn changes(names: &[&str]) -> RepositorySession {
    let mut session = RepositorySession {
        epoch: Some(EpochId::new("changes-list").unwrap()),
        screen: RepositoryScreen::Open(Arc::new(RepositorySnapshot::default())),
        ..RepositorySession::default()
    };
    session.act(RepositoryAction::CompareCombined);
    session.accept_combined_status(list(names));
    session
}

fn shown(session: &RepositorySession) -> &RepositorySnapshot {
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
        session.act(RepositoryAction::ChangesRemote {
            checkout: None,
            operation,
        });
        assert!(session.branch_mutation.is_none());
    }
}

#[test]
fn a_row_is_staged_without_being_expanded() {
    let mut session = changes(&["one", "two"]);
    session.act(RepositoryAction::IndexFile {
        key: path("two"),
        edit: IndexEdit::Stage,
    });
    let requests = session.index_all.clone().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path, path("two"));
    // One change at a time, and a row only offers what it has.
    assert!(
        shown(&session)
            .file_edit(&path("one"), IndexEdit::Stage)
            .is_none()
    );
    session.index_all = None;
    session.finish_index_all(None);
    assert!(
        shown(&session)
            .file_edit(&path("one"), IndexEdit::Stage)
            .is_some()
    );
    assert!(
        shown(&session)
            .file_edit(&path("one"), IndexEdit::Unstage)
            .is_none()
    );
}

#[test]
fn a_row_discard_asks_first_and_stays_open_while_other_files_change() {
    let mut session = changes(&["keep", "lose"]);
    session.act(RepositoryAction::DiscardFile(path("lose")));
    let Some(FileDiscardState::Preparing(request)) = session.file_discard_state().cloned() else {
        panic!("a plan is prepared first");
    };
    assert_eq!(request.path, path("lose"));
    assert!(!session.mutating_repository_file());
    let plan = DiscardPlan {
        request: request.clone(),
        observation: [0; 32],
        diff: FileDiff {
            old: DiffSide::TooLarge,
            new: DiffSide::TooLarge,
            hunks: None,
        },
    };
    session.accept_file_discard(&request, Ok(plan));
    let Some(FileDiscardState::Confirming(plan)) = session.file_discard_state().cloned() else {
        panic!("a person confirms the plan");
    };
    assert!(!session.mutating_repository_file());

    session.observe_primary(RepositoryRevision {
        epoch: EpochId::new("changes-list").unwrap(),
        status: 2,
        content: 2,
    });
    session.accept_combined_status(list(&["keep", "lose", "new"]));
    session.act(RepositoryAction::ConfirmFileDiscard(plan));
    assert!(matches!(
        session.file_discard_state(),
        Some(FileDiscardState::Applying(_))
    ));
    assert!(session.mutating_repository_file());
}

#[test]
fn a_row_discard_ends_with_its_change_or_its_cancel() {
    let mut session = changes(&["keep", "lose"]);
    session.act(RepositoryAction::DiscardFile(path("lose")));
    session.accept_combined_status(list(&["keep"]));
    assert!(session.file_discard_state().is_none());
    session.act(RepositoryAction::DiscardFile(path("lose")));
    assert!(session.file_discard_state().is_none());
    session.act(RepositoryAction::DiscardFile(path("keep")));
    session.act(RepositoryAction::DismissFileDiscard);
    assert!(session.file_discard_state().is_none());
    assert!(!session.mutating_repository_file());
}
