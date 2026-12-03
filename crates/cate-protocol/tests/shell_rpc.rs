use cate_model::{EpochId, PanelId};
use cate_protocol::{MethodScope, RpcMethod, file_rpc::FilePath, terminal_rpc::*};
fn request() -> ShellLaunchRequest {
    ShellLaunchRequest {
        session: SessionId {
            epoch: EpochId::new("e").unwrap(),
            panel: PanelId::new("terminal").unwrap(),
            generation: 2,
        },
        operation: 1,
        size: cate_protocol::terminal_screen::Size {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        },
        history_lines: 256,
        palette: LaunchPalette {
            ansi: [[0; 3]; 16],
            foreground: [255; 3],
            background: [0; 3],
            cursor: [255; 3],
        },
    }
}
fn resolution() -> ShellResolution {
    ShellResolution {
        program: FilePath::Utf8("/bin/sh".into()),
        source: ShellSource::Fallback { index: 0 },
        preferred_rejection: Some(ShellRejection::Missing),
    }
}
#[test]
fn shell_requests_cannot_override_profile_command_and_receipts_bind_generation_and_layout() {
    let request = request();
    assert!(request.valid());
    let mut reply = ShellLaunchReply {
        login_capture: None,
        resolution: resolution(),
        launch: LaunchReply {
            session: request.session.clone(),
            operation: 1,
            outcome: LaunchOutcome::Started { terminal: 9 },
        },
    };
    assert!(reply.matches(&request));
    reply.launch.session.generation += 1;
    assert!(!reply.matches(&request));
    let mut invalid = request.clone();
    invalid.history_lines = 4096;
    assert!(!invalid.valid());
    invalid = request.clone();
    invalid.size.rows = 0;
    assert!(!invalid.valid());
    invalid = request.clone();
    invalid.operation = 0;
    assert!(!invalid.valid());
    for field in ["program", "args", "environment", "token"] {
        let mut wire = serde_json::to_value(&request).unwrap();
        wire[field] = "override".into();
        assert!(serde_json::from_value::<ShellLaunchRequest>(wire).is_err());
    }
}
#[test]
fn shell_metadata_is_bounded_strict_and_distinguishes_unconfigured_profiles() {
    let state = ShellProfileState {
        epoch: EpochId::new("e").unwrap(),
        resolution: None,
    };
    assert!(state.valid());
    let mut metadata = resolution();
    assert!(metadata.valid());
    metadata.source = ShellSource::Preferred;
    assert!(!metadata.valid());
    metadata.preferred_rejection = None;
    assert!(metadata.valid());
    metadata.source = ShellSource::Fallback { index: 16 };
    assert!(!metadata.valid());
    metadata = resolution();
    metadata.program = FilePath::Utf8("relative/sh".into());
    assert!(!metadata.valid());
    metadata.program = FilePath::Utf8("/bin/../bin/sh".into());
    assert!(!metadata.valid());
    metadata.program = FilePath::Utf8("/bin/not-a-shell".into());
    assert!(!metadata.valid());
    let mut wire = serde_json::to_value(resolution()).unwrap();
    wire["environment"] = serde_json::json!({"HOME":"private"});
    assert!(serde_json::from_value::<ShellResolution>(wire).is_err());
    let encoded = serde_json::to_string(&state).unwrap();
    assert!(!encoded.contains("HOME"));
    assert!(!encoded.contains("args"));
}
#[test]
fn shell_methods_share_native_control_class_without_granting_profile_read() {
    use cate_protocol::{cli_rpc::*, external_api as api};
    assert_eq!(Shell::SPEC.scope, MethodScope::Workspace);
    assert_eq!(api::LaunchShell::SPEC.scope, MethodScope::ExternalApi);
    let mut policy = CliPolicy {
        enabled: true,
        ..CliPolicy::default()
    };
    policy.terminal.control = true;
    assert!(policy.allows(
        api::TERMINAL_SHELL.area,
        api::TERMINAL_SHELL.access,
        api::TERMINAL_SHELL.extra
    ));
    assert!(!policy.allows(
        api::TERMINAL_SHELL_PROFILE.area,
        api::TERMINAL_SHELL_PROFILE.access,
        api::TERMINAL_SHELL_PROFILE.extra
    ));
    assert_eq!(
        (
            api::TERMINAL_SHELL.area,
            api::TERMINAL_SHELL.access,
            api::TERMINAL_SHELL.extra
        ),
        (
            api::TERMINAL_LAUNCH.area,
            api::TERMINAL_LAUNCH.access,
            api::TERMINAL_LAUNCH.extra
        )
    );
}
