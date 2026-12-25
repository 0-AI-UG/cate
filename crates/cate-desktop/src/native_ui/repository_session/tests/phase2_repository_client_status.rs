use super::*;
use cate_protocol::repository_rpc::{ChangeArea, CombinedStatusRow, FileStatus, RepositoryStatus};
use std::io;

fn open_session() -> (RepositorySession, RepositoryRevision) {
    let epoch = EpochId::new("repository-status-probe").unwrap();
    let revision = RepositoryRevision {
        epoch: epoch.clone(),
        status: 1,
        content: 1,
    };
    let mut session = RepositorySession {
        screen: RepositoryScreen::Closed,
        epoch: Some(epoch),
        ..RepositorySession::default()
    };
    session.open();
    session.act(RepositoryAction::CompareCombined);
    (session, revision)
}

fn snapshot(session: &RepositorySession) -> &RepositorySnapshot {
    let RepositoryScreen::Open(snapshot) = session.screen() else {
        panic!("expected the open Repository view");
    };
    snapshot
}

fn offline() -> DocumentTransportError {
    DocumentTransportError::Io(io::Error::other("fixture connection offline"))
}

#[test]
fn a_failed_primary_watch_reports_the_error_and_keeps_confirmed_changed_rows() {
    let (mut session, revision) = open_session();
    let path = FilePath::Utf8("tracked.txt".into());
    let change = FileStatus {
        path: path.clone(),
        area: ChangeArea::Working,
        kind: ChangeKind::Modified,
        previous_path: None,
    };
    let head = Some("a".repeat(40));
    session.finish_primary_watch(Ok(RepositoryWatchResult::Changed {
        revision: revision.clone(),
        status: RepositoryStatus {
            repository_present: true,
            head: head.clone(),
            changes: vec![change.clone()],
            truncated: false,
        },
    }));
    session.finish_combined_inventory(Ok(CombinedRepositoryStatus {
        repository_present: true,
        head,
        rows: vec![CombinedStatusRow {
            index_path: path.clone(),
            staged: None,
            working: Some(change),
            net: None,
        }],
        ..Default::default()
    }));
    assert!(snapshot(&session).inventory_ready);
    assert_eq!(snapshot(&session).files[0].path, path);
    assert!(snapshot(&session).refresh_error.is_none());

    session.finish_primary_watch(Err(DocumentTransportError::Io(io::Error::other(
        "untrusted",
    ))));

    let snapshot = snapshot(&session);
    assert!(snapshot.inventory_ready);
    assert_eq!(snapshot.files.len(), 1);
    assert_eq!(snapshot.files[0].path, path);
    assert_eq!(session.revision, Some(revision));
    assert_eq!(
        snapshot.refresh_error.as_deref(),
        Some("Checking repository changes failed. document transport: untrusted")
    );
    assert_eq!(snapshot.inventory_notice().as_deref(), None);
}

#[test]
fn an_answered_non_repository_inventory_ends_the_initial_pending_state() {
    let (mut session, revision) = open_session();
    assert!(!snapshot(&session).inventory_ready);
    assert_eq!(
        snapshot(&session).inventory_notice().as_deref(),
        Some("Loading changed files…")
    );

    session.finish_primary_watch(Ok(RepositoryWatchResult::Changed {
        revision,
        status: RepositoryStatus {
            repository_present: false,
            head: None,
            changes: vec![],
            truncated: false,
        },
    }));
    session.finish_combined_inventory(Ok(CombinedRepositoryStatus {
        repository_present: false,
        head: None,
        rows: vec![],
        ..Default::default()
    }));

    let snapshot = snapshot(&session);
    assert!(snapshot.inventory_ready);
    assert!(snapshot.files.is_empty());
    assert!(snapshot.refresh_error.is_none());
    assert_eq!(
        snapshot.inventory_notice().as_deref(),
        Some("No changed files")
    );
}

#[test]
fn a_rejected_initial_inventory_read_ends_loading_and_exposes_the_error() {
    let (mut session, _) = open_session();
    assert_eq!(
        snapshot(&session).inventory_notice().as_deref(),
        Some("Loading changed files…")
    );

    session.finish_combined_inventory(Err(offline()));

    let snapshot = snapshot(&session);
    assert_eq!(
        snapshot.error.as_deref(),
        Some(
            "Loading combined repository changes failed. document transport: fixture connection offline"
        )
    );
    assert!(!session.pending);
    assert!(!snapshot.inventory_ready);
    assert_eq!(
        snapshot.inventory_notice().as_deref(),
        Some("Changed files unavailable")
    );
}
