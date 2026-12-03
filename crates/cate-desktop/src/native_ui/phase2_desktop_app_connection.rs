use super::{ConnectionFailure, ConnectionProblem, describe};
use cate_desktop::DocumentTransportError;
use cate_test_support::TestRun;
use std::{fs, io};

#[test]
fn the_connection_card_explains_a_refused_connection_without_version_advice() {
    let details = "Runtime refused the connection";
    let view = describe(&ConnectionProblem::Failed {
        reason: ConnectionFailure::Denied,
        detail: details.into(),
    });
    assert_eq!(view.title, "Connection Refused");
    assert_eq!(
        view.message,
        "The workspace runtime refused this connection."
    );
    assert_eq!(
        view.detail.as_deref(),
        Some("Details: Runtime refused the connection")
    );
    assert!(view.versions.is_none());
}

#[test]
#[ignore = "gap: legacy-workspace-missing-folder-notice"]
fn a_removed_workspace_folder_gets_a_folder_specific_connection_notice() {
    let fixture = TestRun::new().unwrap();
    let folder = fixture.root().join("closed-workspace");
    fs::create_dir(&folder).unwrap();
    fs::remove_dir(&folder).unwrap();
    let missing_folder = folder.canonicalize().unwrap_err();
    assert_eq!(missing_folder.kind(), io::ErrorKind::NotFound);

    let problem = ConnectionProblem::from_open_error(&DocumentTransportError::Io(missing_folder))
        .expect("the desktop must tell the user why this workspace cannot open");
    let view = describe(&problem);
    assert!(
        format!("{} {}", view.title, view.message)
            .to_ascii_lowercase()
            .contains("folder not found"),
        "missing folder must be identified separately from an unavailable runtime: {view:?}"
    );
}
