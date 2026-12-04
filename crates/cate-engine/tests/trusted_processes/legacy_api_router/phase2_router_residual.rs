use super::*;
use cate_model::{PanelId, PanelKind};
use cate_protocol::{VersionInfo, presence_rpc as presence, terminal_rpc as terminal};
use tokio::sync::oneshot;

struct WorkspaceRouter {
    _fixture: TestRun,
    desktop: ScreenPeer,
    caller: ScreenPeer,
    terminal: u64,
    target: terminal::SessionId,
    stop: oneshot::Sender<()>,
    task: tokio::task::JoinHandle<std::io::Result<cate_engine::LocalServeReport>>,
}

impl WorkspaceRouter {
    async fn start() -> Self {
        let (fixture, config) = config();
        let runtime = config.start_local_terminals().await.unwrap();
        grant(&runtime.trust()).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (stop, ending) = oneshot::channel();
        let task = tokio::spawn(runtime.serve(async { ending.await.unwrap() }));
        let mut desktop = ScreenPeer::open(&config, Some(93), false).await;
        create_caller_panels(&mut desktop, &epoch, &["initiator", "target-terminal"]).await;
        let catalog = session_catalog(&mut desktop).await;
        let get = |name| {
            catalog
                .sessions
                .iter()
                .find(|row| row.id.panel.as_str() == name)
                .unwrap()
                .id
                .clone()
        };
        let initiator = get("initiator");
        let target = get("target-terminal");
        let marker = fixture.root().join("router-initiator");
        caller_wire_launch(&mut desktop, initiator, &marker).await;
        let terminal = caller_wire_launch(
            &mut desktop,
            target.clone(),
            &fixture.root().join("router-target"),
        )
        .await;
        let token = captured_caller(&marker, &config).await;
        let caller = caller_peer(&config, token, false).await;
        Self {
            _fixture: fixture,
            desktop,
            caller,
            terminal,
            target,
            stop,
            task,
        }
    }

    async fn finish(self) {
        drop((self.desktop, self.caller));
        self.stop.send(()).unwrap();
        self.task.await.unwrap().unwrap();
    }
}

#[test]
fn native_kernel_version_and_typed_terminal_inspection_dispatch_to_the_exact_caller() {
    run(async {
        let mut workspace = WorkspaceRouter::start().await;
        let Reply::Ok(metadata) = workspace
            .caller
            .call::<cate_protocol::api::Version>(&())
            .await
        else {
            panic!("the admitted native caller did not reach the version service");
        };
        assert_eq!(
            cate_protocol::api::Version::decode_output(metadata).unwrap(),
            VersionInfo::default()
        );
        assert_error(
            call_raw(
                &mut workspace.caller,
                api::InspectTerminal::SPEC.name,
                json!({
                    "selector": "target-",
                    "lines": 5,
                }),
            )
            .await,
            RpcErrorCode::InvalidRequest,
        );
        let request = api::TerminalResolve {
            selector: Some("target-".into()),
        };
        let Reply::Ok(inspection) =
            caller_terminal::<api::InspectTerminal>(&mut workspace.caller, &request).await
        else {
            panic!("the valid current PTY was not inspected through native dispatch");
        };
        let inspection = api::InspectTerminal::decode_output(inspection).unwrap();
        assert!(inspection.matches(&request));
        assert!(
            matches!(inspection.selection.resolution, api::PanelResolution::Resolved {
            panel, source: api::TargetSource::Prefix
        } if panel.id == workspace.target.panel && panel.kind == PanelKind::Terminal)
        );
        assert_eq!(inspection.session.unwrap().id, workspace.target);
        assert_eq!(
            inspection.native.unwrap().cursor.terminal,
            workspace.terminal
        );
        workspace.finish().await;
    });
}

#[test]
#[ignore = "gap: caller-router-sticky-only-control"]
fn terminal_control_without_a_sticky_target_does_not_fall_back_to_active_presence() {
    run(async {
        let mut workspace = WorkspaceRouter::start().await;
        let mut allow = cli_policy(&mut workspace.desktop).await;
        allow.enabled = true;
        allow.terminal.control = true;
        assert!(matches!(
            change_cli(&mut workspace.desktop, &allow).await,
            Reply::Ok(_)
        ));
        let target = PanelId::new("target-terminal").unwrap();
        let presence = presence::PresenceReport {
            report: 1,
            viewed: [target.clone()].into(),
            focused: Some(target),
            attention: presence::Attention::Active,
            active: true,
        };
        assert!(matches!(
            workspace.desktop.call::<presence::Update>(&presence).await,
            Reply::Ok(_)
        ));
        assert!(target_state(&mut workspace.caller).await.target.is_none());
        let Reply::Ok(cursor) =
            caller_terminal::<api::TerminalCursor>(&mut workspace.caller, &()).await
        else {
            panic!("real caller has no terminal operation cursor");
        };
        let request = api::ControlRequest {
            expected: api::TerminalCursor::decode_output(cursor).unwrap(),
            target: api::TerminalTarget::Resolve { selector: None },
            action: terminal::TerminalAction::Input {
                bytes: b"x".to_vec(),
            },
        };
        let Reply::Ok(receipt) =
            caller_terminal::<api::ControlTerminal>(&mut workspace.caller, &request).await
        else {
            panic!("native routing must return a typed result for control");
        };
        let receipt = api::ControlTerminal::decode_output(receipt).unwrap();
        assert!(receipt.matches(&request));
        workspace.finish().await;
        assert!(
            matches!(
                receipt.outcome,
                api::ControlOutcome::Rejected {
                    reason: api::ControlRejection::Target { .. }
                }
            ),
            "sticky-only control fell back to another live target: {receipt:?}"
        );
    });
}

#[test]
#[ignore = "gap: caller-router-terminal-wipe-opt-in"]
fn the_terminal_wipe_route_requires_notification_opt_in_and_terminal_control() {
    run(async {
        let mut workspace = WorkspaceRouter::start().await;
        let mut policy = cli_policy(&mut workspace.desktop).await;
        policy.enabled = true;
        let mut replies = Vec::new();
        for (notifications, terminal_control) in [(false, true), (true, false), (true, true)] {
            policy.notification.control = notifications;
            policy.terminal.control = terminal_control;
            assert!(matches!(
                change_cli(&mut workspace.desktop, &policy).await,
                Reply::Ok(_)
            ));
            let observed = cli_policy(&mut workspace.desktop).await;
            assert_eq!(observed.notification.control, notifications);
            assert_eq!(observed.terminal.control, terminal_control);
            replies.push(
                call_raw(
                    &mut workspace.caller,
                    "cate.terminal.wipe",
                    json!({"panelId": workspace.target.panel}),
                )
                .await,
            );
        }
        workspace.finish().await;
        let [unopted, area_disabled, both_enabled]: [Reply; 3] = replies.try_into().unwrap();
        assert_error(unopted, RpcErrorCode::Unauthorized);
        assert_error(area_disabled, RpcErrorCode::Unauthorized);
        assert!(matches!(both_enabled, Reply::Ok(_)), "{both_enabled:?}");
    });
}
