use cate_model::{EpochId, PanelId};
use cate_protocol::{
    MethodScope, RpcMethod, file_rpc::FilePath, terminal_rpc::*, terminal_screen::Size,
};
fn request() -> LaunchRequest {
    LaunchRequest {
        session: SessionId {
            epoch: EpochId::new("epoch").unwrap(),
            panel: PanelId::new("terminal").unwrap(),
            generation: 1,
        },
        operation: 1,
        program: FilePath::Utf8("/bin/cat".into()),
        args: vec![],
        environment: Default::default(),
        size: Size {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        },
        history_lines: 100,
        palette: LaunchPalette {
            ansi: [[0; 3]; 16],
            foreground: [255; 3],
            background: [0; 3],
            cursor: [255; 3],
        },
    }
}
#[test]
fn session_lifecycle_contracts_bound_commands_catalogs_and_explicit_stop_progress() {
    let mut r = request();
    assert!(r.valid());
    let reply = LaunchReply {
        session: r.session.clone(),
        operation: 1,
        outcome: LaunchOutcome::Started { terminal: 1 },
    };
    assert!(reply.matches(&r));
    r.operation = 2;
    assert!(!reply.matches(&r));
    r.operation = 1;
    r.environment.insert("CATE_TOKEN".into(), "stale".into());
    assert!(!r.valid());
    r.environment.clear();
    r.environment.insert("CATE_SOCKET".into(), "stale".into());
    assert!(!r.valid());
    r.environment.clear();
    r.args = vec!["a".repeat(MAX_LAUNCH_BYTES)];
    assert!(r.valid());
    assert!(
        serde_json::to_vec(&Launch::request(1, &r).unwrap())
            .unwrap()
            .len()
            < cate_protocol::MAX_CONTROL_BYTES
    );
    r.args[0].push('a');
    assert!(!r.valid());
    r.args = vec!["\0".into()];
    assert!(!r.valid());
    r.args.clear();
    r.size.rows = 256;
    r.size.cols = 200;
    r.history_lines = cate_protocol::terminal_screen::MAX_HISTORY_OFFSET;
    assert!(r.valid(), "the longest history at a large size");
    r.history_lines += 1;
    assert!(!r.valid());
    r.history_lines = 0;
    r.size.rows = 0;
    assert!(!r.valid());
    r.size.rows = 24;
    r.session.generation = 0;
    assert!(!r.valid());
    r.session.generation = 1;
    assert!(Launch::decode_params(serde_json::json!({"session":r.session,"operation":1,"program":{"encoding":"utf8","path":"/bin/cat"},"args":[],"environment":{},"size":r.size,"historyLines":0,"palette":r.palette,"extra":true})).is_err());
    let info = SessionInfo {
        id: r.session.clone(),
        state: SessionState::Idle,
        terminal: None,
        launch_operation: 0,
        stop_operation: 0,
        continue_operation: 0,
        can_continue: false,
        can_resume_agent: false,
    };
    let mut catalog = SessionCatalog {
        epoch: r.session.epoch.clone(),
        sessions: vec![info.clone()],
    };
    assert!(catalog.valid());
    catalog.sessions[0].state = SessionState::Running;
    assert!(!catalog.valid());
    catalog.sessions[0].terminal = Some(1);
    assert!(catalog.valid());
    catalog.sessions.push(info);
    assert!(!catalog.valid());
    let stop = StopRequest {
        session: r.session,
        operation: 1,
        discard: true,
    };
    assert!(stop.valid());
    for outcome in [
        StopOutcome::Pending,
        StopOutcome::NoProcess,
        StopOutcome::DiscardRequired,
        StopOutcome::Stopped {
            terminal: 1,
            exit: cate_protocol::screen_rpc::ScreenExit {
                code: Some(0),
                signal: None,
            },
        },
    ] {
        assert!(
            StopReply {
                session: stop.session.clone(),
                operation: 1,
                outcome
            }
            .matches(&stop)
        );
    }
    for method in [Sessions::SPEC, Launch::SPEC, Stop::SPEC] {
        assert_eq!(method.scope, MethodScope::Workspace);
        assert!(cate_protocol::workspace_rpc::METHODS.contains(&method));
    }
}
