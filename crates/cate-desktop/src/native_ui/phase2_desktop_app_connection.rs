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

#[test]
#[ignore = "gap: workspace-start-timeout-exposes-socket-diagnostics"]
fn a_runtime_start_timeout_keeps_socket_diagnostics_out_of_the_connection_notice() {
    let error = DocumentTransportError::Io(io::Error::new(
        io::ErrorKind::TimedOut,
        "connect ENOENT at /fixture/.cate/runtime.sock after 10000 ms",
    ));
    let problem = ConnectionProblem::from_open_error(&error)
        .expect("a start timeout produces a connection notice");
    let view = describe(&problem);
    assert_eq!(view.title, "Workspace Runtime Not Responding");
    assert_eq!(
        view.message,
        "The workspace runtime did not respond in time."
    );
    assert!(view.versions.is_none());
    assert!(
        view.detail.is_none(),
        "the visible connection notice must omit socket paths, errno and elapsed time: {view:?}"
    );
}
