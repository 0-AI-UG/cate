use cate_model::EpochId;
use cate_protocol::{MethodScope, RpcMethod, cli_rpc::*, external_api as api, terminal_rpc::*};
fn command() -> LoginCaptureCommand {
    LoginCaptureCommand {
        epoch: EpochId::new("e").unwrap(),
        operation: 1,
        environment_program: "/usr/bin/env".into(),
        timeout_ms: 8000,
    }
}
#[test]
fn login_commands_bound_execution_and_never_accept_environment_payloads() {
    let request = command();
    assert!(request.valid());
    for key in ["environment", "values", "args", "token"] {
        let mut wire = serde_json::to_value(&request).unwrap();
        wire[key] = serde_json::json!({"private":"value"});
        assert!(serde_json::from_value::<LoginCaptureCommand>(wire).is_err());
    }
    let mut bad = request.clone();
    bad.timeout_ms = 8001;
    assert!(!bad.valid());
    bad.timeout_ms = 0;
    assert!(!bad.valid());
    bad = request.clone();
    bad.operation = 0;
    assert!(!bad.valid());
    bad = request.clone();
    bad.environment_program = "relative/env".into();
    assert!(!bad.valid());
    bad.environment_program = "/bin/../usr/bin/env".into();
    assert!(!bad.valid());
    let mut summary = LoginCaptureSummary {
        epoch: request.epoch.clone(),
        operation: 1,
        outcome: LoginCaptureOutcome::Captured { entries: 12 },
    };
    assert!(summary.matches(&request));
    summary.operation = 2;
    assert!(!summary.matches(&request));
    summary.operation = 1;
    summary.outcome = LoginCaptureOutcome::Captured { entries: 0 };
    assert!(!summary.valid());
    summary.outcome = LoginCaptureOutcome::Captured { entries: 127 };
    assert!(!summary.valid());
}
#[test]
fn login_status_excludes_impossible_states_and_exposes_no_private_values() {
    let mut state = LoginCaptureState {
        epoch: EpochId::new("e").unwrap(),
        configured: false,
        sealed: false,
        summary: None,
    };
    assert!(state.valid());
    state.sealed = true;
    assert!(!state.valid());
    state.configured = true;
    assert!(state.valid());
    state.summary = Some(LoginCaptureSummary {
        epoch: state.epoch.clone(),
        operation: 1,
        outcome: LoginCaptureOutcome::Pending,
    });
    assert!(!state.valid());
    state.sealed = false;
    assert!(state.valid());
    state.summary.as_mut().unwrap().epoch = EpochId::new("other").unwrap();
    assert!(!state.valid());
    let wire = serde_json::to_string(&command()).unwrap();
    assert!(!wire.contains("HOME"));
    assert!(!wire.contains("values"));
}
#[test]
fn login_status_allows_read_or_control_and_capture_uses_actual_execution_permission_class() {
    assert_eq!(CaptureLogin::SPEC.scope, MethodScope::Workspace);
    assert_eq!(api::CaptureLogin::SPEC.scope, MethodScope::ExternalApi);
    let mut policy = CliPolicy {
        enabled: true,
        ..CliPolicy::default()
    };
    policy.terminal.read = true;
    assert!(policy.allows(
        api::TERMINAL_LOGIN_STATUS.area,
        api::TERMINAL_LOGIN_STATUS.access,
        api::TERMINAL_LOGIN_STATUS.extra
    ));
    assert!(!policy.allows(
        api::TERMINAL_LOGIN_CAPTURE.area,
        api::TERMINAL_LOGIN_CAPTURE.access,
        api::TERMINAL_LOGIN_CAPTURE.extra
    ));
    policy.terminal.read = false;
    policy.terminal.control = true;
    assert!(policy.allows(
        api::TERMINAL_LOGIN_STATUS.area,
        api::TERMINAL_LOGIN_STATUS.access,
        api::TERMINAL_LOGIN_STATUS.extra
    ));
    assert_eq!(
        (
            api::TERMINAL_LOGIN_CAPTURE.area,
            api::TERMINAL_LOGIN_CAPTURE.access,
            api::TERMINAL_LOGIN_CAPTURE.extra
        ),
        (
            api::TERMINAL_LAUNCH.area,
            api::TERMINAL_LAUNCH.access,
            api::TERMINAL_LAUNCH.extra
        )
    );
}
