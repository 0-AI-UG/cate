use cate_model::{EpochId, PanelId};
use cate_protocol::{external_api::*, terminal_rpc::*, terminal_screen::Size};

fn request() -> ControlRequest {
    ControlRequest {
        expected: ControlCursor {
            caller: SessionId {
                epoch: EpochId::new("e").unwrap(),
                panel: PanelId::new("caller").unwrap(),
                generation: 1,
            },
            sequence: 4,
        },
        target: TerminalTarget::Bound {
            resource: TerminalResource {
                session: SessionId {
                    epoch: EpochId::new("e").unwrap(),
                    panel: PanelId::new("target").unwrap(),
                    generation: 2,
                },
                terminal: 8,
            },
        },
        action: TerminalAction::Input {
            bytes: "π".as_bytes().to_vec(),
        },
    }
}

#[test]
fn caller_terminal_receipts_validate_actual_prefix_and_exact_resource_scope() {
    let request = request();
    assert!(request.valid());
    let TerminalTarget::Bound { resource } = &request.target else {
        unreachable!()
    };
    let mut reply = ControlReply {
        cursor: ControlCursor {
            sequence: 5,
            ..request.expected.clone()
        },
        resource: Some(resource.clone()),
        outcome: ControlOutcome::Completed {
            outcome: TerminalOutcome::Input { accepted: 1 },
        },
    };
    // Accepted prefixes are byte counts and can split UTF-8; the caller owns the suffix.
    assert!(reply.matches(&request));
    reply.outcome = ControlOutcome::Completed {
        outcome: TerminalOutcome::Input { accepted: 3 },
    };
    assert!(!reply.matches(&request));
    reply.outcome = ControlOutcome::Completed {
        outcome: TerminalOutcome::Resized,
    };
    assert!(!reply.matches(&request));
    reply.outcome = ControlOutcome::Completed {
        outcome: TerminalOutcome::Input { accepted: 0 },
    };
    assert!(reply.matches(&request));
    reply.resource.as_mut().unwrap().session.generation += 1;
    assert!(!reply.matches(&request));
    reply.resource = Some(resource.clone());
    reply.cursor.sequence = 6;
    assert!(!reply.matches(&request));
    reply.cursor.sequence = 5;
    reply.cursor.caller.panel = PanelId::new("other").unwrap();
    assert!(!reply.matches(&request));
}

#[test]
fn caller_terminal_requests_bound_input_size_generation_epoch_and_resize() {
    let mut request = request();
    request.action = TerminalAction::Input { bytes: vec![] };
    assert!(!request.valid());
    request.action = TerminalAction::Input {
        bytes: vec![0; MAX_INPUT_BYTES],
    };
    assert!(request.valid());
    request.action = TerminalAction::Input {
        bytes: vec![0; MAX_INPUT_BYTES + 1],
    };
    assert!(!request.valid());
    request.action = TerminalAction::Resize {
        size: Size {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        },
    };
    assert!(request.valid());
    let TerminalTarget::Bound { resource } = &mut request.target else {
        unreachable!()
    };
    resource.session.epoch = EpochId::new("foreign").unwrap();
    assert!(!request.valid());
    request.target = TerminalTarget::Resolve {
        selector: Some("bad/path".into()),
    };
    assert!(!request.valid());
    request.target = TerminalTarget::Resolve { selector: None };
    request.expected.sequence = u64::MAX;
    assert!(!request.valid());
    request.expected.sequence = 0;
    request.action = TerminalAction::Resize {
        size: Size {
            rows: 0,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        },
    };
    assert!(!request.valid());
    let mut wire = serde_json::to_value(&request).unwrap();
    wire["extra"] = true.into();
    assert!(serde_json::from_value::<ControlRequest>(wire).is_err());
}

#[test]
fn terminal_preparation_is_generation_scoped_and_exposes_no_content_metadata() {
    let expected = request();
    let query = TerminalResolve {
        selector: Some("tar".into()),
    };
    let reply = SessionPreparation {
        source: None,
        caller: expected.expected.caller,
        outcome: SessionPreparationOutcome::Bound {
            session: SessionInfo {
                id: SessionId {
                    epoch: EpochId::new("e").unwrap(),
                    panel: PanelId::new("target").unwrap(),
                    generation: 3,
                },
                state: SessionState::Idle,
                terminal: None,
                launch_operation: 0,
                stop_operation: 0,
                continue_operation: 0,
                can_continue: false,
                can_resume_agent: false,
            },
        },
    };
    assert!(reply.matches(&query));
    assert!(!reply.matches(&TerminalResolve {
        selector: Some("other".into())
    }));
    let mut foreign = reply.clone();
    let SessionPreparationOutcome::Bound { session } = &mut foreign.outcome else {
        unreachable!()
    };
    session.id.epoch = EpochId::new("foreign").unwrap();
    assert!(!foreign.matches(&query));
    let encoded = serde_json::to_string(&reply).unwrap();
    for field in ["title", "palette", "environment", "native", "screen"] {
        assert!(!encoded.contains(field));
    }
    let mut wire = serde_json::to_value(reply).unwrap();
    wire["extra"] = true.into();
    assert!(serde_json::from_value::<SessionPreparation>(wire).is_err());
}

#[test]
fn terminal_lifecycle_catalog_requires_control_and_uses_existing_session_receipts() {
    use cate_protocol::{RpcMethod, cli_rpc::*};
    let mut policy = CliPolicy {
        enabled: true,
        ..CliPolicy::default()
    };
    policy.terminal.read = true;
    for command in [TERMINAL_PREPARE, TERMINAL_LAUNCH, TERMINAL_STOP] {
        assert!(!policy.allows(command.area, command.access, command.extra));
        assert!(command.method.name.starts_with("api.terminal."));
    }
    policy.terminal.read = false;
    policy.terminal.control = true;
    for command in [TERMINAL_PREPARE, TERMINAL_LAUNCH, TERMINAL_STOP] {
        assert!(policy.allows(command.area, command.access, command.extra));
    }
    assert!(!policy.allows(
        TERMINAL_INSPECT.area,
        TERMINAL_INSPECT.access,
        TERMINAL_INSPECT.extra
    ));
    assert_eq!(TERMINAL_LAUNCH.method.timeout_ms, Launch::SPEC.timeout_ms);
}
