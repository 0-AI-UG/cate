use super::{ConnectionFailure, ConnectionProblem, describe};
use cate_desktop::{DesktopDevice, DesktopDeviceConfig, DocumentTransportError};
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

#[tokio::test]
async fn a_removed_workspace_folder_gets_a_folder_specific_connection_notice() {
    let fixture = TestRun::new().unwrap();
    let folder = fixture.root().join("closed-workspace");
    let engines = fixture.root().join("engines");
    cate_foundation::prepare_private_directory(&engines).unwrap();
    let (signer, _) = cate_foundation::SigningKey::generate().unwrap();
    let mut desktop = DesktopDevice::open(DesktopDeviceConfig {
        data_root: fixture.root().join("data"),
        engine_root: engines,
        release_key: *signer.public_key(),
        client_name: "missing folder fixture".into(),
        client_features: vec![],
        idle_grace: std::time::Duration::from_secs(1),
        feed: None,
        bundled_engine: None,
    })
    .await
    .unwrap();
    fs::create_dir(&folder).unwrap();
    // This device has no engine yet. That failure is about the runtime, even
    // though it is a missing file too.
    let no_engine = Box::pin(desktop.local().open(&folder))
        .await
        .err()
        .expect("a device without an engine cannot open a workspace");
    assert!(!matches!(
        ConnectionProblem::from_open_error(&no_engine),
        Some(ConnectionProblem::FolderMissing { .. })
    ));

    fs::remove_dir(&folder).unwrap();
    let missing_folder = Box::pin(desktop.local().open(&folder))
        .await
        .err()
        .expect("a removed folder cannot open");
    assert!(desktop.finish_exit().await.unwrap().is_empty());
    let problem = ConnectionProblem::from_open_error(&missing_folder)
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

#[tokio::test]
async fn an_actual_older_native_handshake_blocks_workspace_editing_without_retrying() {
    use cate_client::ReconnectState;
    use cate_desktop::{LocalDocumentSession, LocalReconnectSession};
    use cate_model::ClientId;
    use cate_protocol::{ClientDeclaration, VersionInfo};
    use cate_transport::{LocalListener, NegotiatedConnection};
    use std::{path::Path, time::Duration};
    use tokio::time::Instant;

    tokio::time::timeout(Duration::from_secs(8), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let socket = fixture.root().join("old.sock");
        let listener = LocalListener::bind(&socket).unwrap();
        let desktop = VersionInfo::default();
        let old = VersionInfo {
            product: "1.9.0".into(),
            compatibility: desktop.compatibility - 1,
            ..desktop.clone()
        };
        let offered = old.clone();
        let peer = tokio::spawn(async move {
            // A real socket and the production transport exchange advertise an
            // older peer. No workspace document is sent on the refused route.
            let stream = listener.accept().await.unwrap();
            let _ = NegotiatedConnection::accept(
                stream,
                offered,
                Instant::now() + Duration::from_secs(5),
            )
            .await;
        });
        let mut session = LocalReconnectSession::new(
            LocalDocumentSession::new(ClientId::new("old-runtime-connection").unwrap()),
            socket,
            ClientDeclaration {
                public_key: vec![181],
                name: "private runtime version fixture".into(),
                features: vec![],
            },
        );
        session.enable_trust().unwrap();
        while session.connection_problem().is_none() {
            session.step().await.unwrap();
        }
        let problem = session.connection_problem().unwrap();
        let ConnectionProblem::Incompatible {
            desktop: shown_app,
            runtime: shown_runtime,
        } = &problem
        else {
            panic!("older transport was not classified as incompatible: {problem:?}");
        };
        assert_eq!(shown_app, &desktop);
        assert_eq!(shown_runtime, &old);
        assert_eq!(
            session.state(),
            ReconnectState::Blocked {
                reason: ConnectionFailure::Incompatible
            }
        );
        assert!(!session.wake().unwrap());
        assert!(super::super::layout_session::editable_epoch(&session).is_none());
        let shown = describe(&problem);
        assert_eq!(shown.title, "Workspace Runtime Update Needed");
        assert!(shown.message.contains("older Cate runtime"));
        assert_eq!(
            shown.versions,
            Some([
                format!(
                    "Workspace runtime: Cate {}, compatibility {}",
                    old.product, old.compatibility
                ),
                format!(
                    "This app: Cate {}, compatibility {}",
                    desktop.product, desktop.compatibility
                ),
            ])
        );
        assert!(session.session().core().projection().is_none());
        peer.await.unwrap();
    })
    .await
    .expect("older workspace compatibility handshake deadline");
}

#[tokio::test]
async fn a_real_nested_workspace_refusal_exposes_its_exact_parent_to_the_connection_card() {
    use cate_foundation::paths::{DataPaths, WorkspacePaths};
    use cate_protocol::ClientDeclaration;
    use cate_test_support::FixtureProcess;
    use std::{path::Path, process::Command, time::Duration};

    tokio::time::timeout(Duration::from_secs(15), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let parent = fixture.root().join("p");
        let child = parent.join("app");
        fs::create_dir_all(&child).unwrap();
        let data = DataPaths::new(&fixture.root().join("d")).unwrap();
        let parent = WorkspacePaths::new(&parent, &data).unwrap();
        let nested = WorkspacePaths::new(&child, &data).unwrap();
        let executable = std::path::PathBuf::from(
            std::env::var_os("CATE_TEST_ENGINE").expect("inject fixture engine"),
        );
        let home = fixture.root().join("h");
        fs::create_dir(&home).unwrap();
        let mut runtime = FixtureProcess::spawn(
            Command::new(&executable)
                .env_clear()
                .env("HOME", home)
                .arg("serve")
                .arg(parent.workspace())
                .arg("--data-root")
                .arg(parent.data_root()),
        )
        .unwrap();
        assert_eq!(
            runtime.read_json("").await.unwrap()["runtime_id"],
            parent.runtime_id()
        );
        let mut spawned = None;
        let error = match cate_desktop::open_local_workspace(
            &nested,
            &executable,
            fixture.root().join("recovery"),
            ClientDeclaration {
                public_key: vec![181],
                name: "private nested workspace fixture".into(),
                features: vec![],
            },
            &mut spawned,
            Duration::from_secs(5),
        )
        .await
        {
            Ok(_) => panic!("a second runtime was admitted inside the already open workspace"),
            Err(error) => error,
        };
        let DocumentTransportError::WorkspaceOverlap(overlap) = &error else {
            panic!("native client did not retain the canonical workspace overlap: {error:?}");
        };
        assert_eq!(overlap.active, parent.workspace());
        assert_eq!(overlap.requested, nested.workspace());
        assert!(spawned.is_none());
        let view = ConnectionProblem::from_open_error(&error).expect(
            "the real nested-workspace refusal does not route to a workspace connection card",
        );
        assert!(describe(&view).message.contains("inside the workspace"));
    })
    .await
    .expect("native nested workspace refusal deadline");
}

#[test]
#[ignore = "gap: workspace-offline-last-connected-age"]
fn an_exhausted_formerly_live_connection_displays_its_last_connected_age() {
    use cate_client::{ReconnectAction, ReconnectController, ReconnectState};
    use std::time::Duration;

    let mut policy = ReconnectController::new();
    policy.start(Duration::ZERO).unwrap();
    let ReconnectAction::Dial(first) = policy.tick(Duration::ZERO).unwrap() else {
        panic!("start must schedule the initial dial");
    };
    assert!(policy.synchronizing(first));
    assert!(policy.ready(first, Duration::ZERO).unwrap());
    assert!(ConnectionProblem::from_state(policy.state(), None).is_none());
    policy
        .failed(
            first,
            Duration::from_secs(2 * 3600),
            ConnectionFailure::Unavailable,
            0,
        )
        .unwrap();
    while let Some(retry) = policy.next_wake() {
        let ReconnectAction::Dial(attempt) = policy.tick(retry).unwrap() else {
            panic!("each unavailable connection should retry until the budget is spent");
        };
        policy
            .failed(attempt, retry, ConnectionFailure::Unavailable, 0)
            .unwrap();
    }
    assert_eq!(policy.state(), ReconnectState::Exhausted);
    let problem = ConnectionProblem::from_state(policy.state(), None).unwrap();
    let view = describe(&problem);
    assert!(
        view.message.contains("Last connected 2 hours ago."),
        "the offline card should explain when the last connection was established: {view:?}"
    );
}

#[test]
fn a_dial_explanation_is_the_main_network_unreachable_message() {
    let explanation = "Cate Connect is unreachable. Check your internet connection.";
    let error = DocumentTransportError::Io(io::Error::new(
        io::ErrorKind::NetworkUnreachable,
        explanation,
    ));
    let problem = ConnectionProblem::from_open_error(&error).unwrap();
    assert!(matches!(problem, ConnectionProblem::Unreachable { .. }));
    let view = describe(&problem);
    assert_eq!(
        view.message, explanation,
        "an actionable network explanation should appear as the main status message: {view:?}"
    );
}
