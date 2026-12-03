use cate_model::{EpochId, PanelId};
use cate_protocol::{MethodScope, RpcMethod, terminal_rpc::*, terminal_screen::Cursor};
#[test]
fn continuation_contracts_bind_a_distinct_resource_and_separate_operation_head() {
    let epoch = EpochId::new("e").unwrap();
    let mut request = ContinueShellRequest {
        session: SessionId {
            epoch: epoch.clone(),
            panel: PanelId::new("p").unwrap(),
            generation: 1,
        },
        operation: 1,
        source: Cursor {
            epoch,
            terminal: 7,
            revision: 3,
            viewport: 2,
        },
    };
    assert!(request.valid());
    assert_eq!(ContinueShell::SPEC.scope, MethodScope::Workspace);
    let mut reply = ContinueShellReply {
        request: request.clone(),
        resolution: ShellResolution {
            program: cate_protocol::file_rpc::FilePath::Utf8("/bin/sh".into()),
            source: ShellSource::Preferred,
            preferred_rejection: None,
        },
        outcome: LaunchOutcome::Started { terminal: 8 },
    };
    assert!(reply.matches(&request));
    reply.outcome = LaunchOutcome::Started { terminal: 7 };
    assert!(!reply.matches(&request));
    request.source.epoch = EpochId::new("other").unwrap();
    assert!(!request.valid());
    let mut catalog = SessionCatalog {
        epoch: reply.request.session.epoch.clone(),
        sessions: vec![SessionInfo {
            id: reply.request.session.clone(),
            state: SessionState::Exited,
            terminal: Some(7),
            launch_operation: 1,
            stop_operation: 0,
            continue_operation: 0,
            can_continue: true,
            can_resume_agent: false,
        }],
    };
    assert!(catalog.valid());
    catalog.sessions[0].state = SessionState::Continuing;
    assert!(!catalog.valid());
    catalog.sessions[0].can_continue = false;
    assert!(catalog.valid());
}

#[test]
fn caller_continuation_metadata_and_preparation_bind_source_without_read_permission() {
    use cate_protocol::{cli_rpc::*, external_api as api};
    assert_eq!(api::ContinueShell::SPEC.scope, MethodScope::ExternalApi);
    let command = api::TERMINAL_CONTINUE;
    assert_eq!(command.access, ApiAccess::Control);
    assert_eq!(command.arguments, api::ApiArguments::Continue);
    assert!(api::COMMANDS.iter().any(|c| c.method == command.method));
    let mut policy = CliPolicy {
        enabled: true,
        ..CliPolicy::default()
    };
    policy.terminal.control = true;
    assert!(policy.allows(command.area, command.access, command.extra));
    assert!(!policy.allows(ApiArea::Terminal, ApiAccess::Read, ApiExtra::None));
    let epoch = EpochId::new("source").unwrap();
    let id = SessionId {
        epoch: epoch.clone(),
        panel: PanelId::new("target").unwrap(),
        generation: 1,
    };
    let request = api::TerminalResolve {
        selector: Some("target".into()),
    };
    let mut reply = api::SessionPreparation {
        caller: SessionId {
            panel: PanelId::new("caller").unwrap(),
            ..id.clone()
        },
        source: Some(Cursor {
            epoch,
            terminal: 7,
            revision: 3,
            viewport: 0,
        }),
        outcome: api::SessionPreparationOutcome::Bound {
            session: SessionInfo {
                id,
                state: SessionState::Exited,
                terminal: Some(7),
                launch_operation: 1,
                stop_operation: 0,
                continue_operation: 0,
                can_continue: true,
                can_resume_agent: false,
            },
        },
    };
    assert!(reply.matches(&request));
    reply.source.as_mut().unwrap().terminal = 8;
    assert!(!reply.matches(&request));
    reply.source.as_mut().unwrap().terminal = 7;
    reply.source.as_mut().unwrap().viewport = 1;
    assert!(!reply.matches(&request));
}
