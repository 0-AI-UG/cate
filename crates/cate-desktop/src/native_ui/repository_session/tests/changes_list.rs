//! The Changes list and the line above it.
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
