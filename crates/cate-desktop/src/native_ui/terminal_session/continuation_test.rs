use super::*;
use cate_client::{ReconnectState, SessionActionOutcome};
use cate_foundation::paths::{DataPaths, WorkspacePaths};
use cate_model::{Batch, ClientId, DockId, Operation, Panel, PanelKind, PlacementTarget, WindowId};
use cate_protocol::{
    ClientDeclaration,
    file_rpc::FilePath,
    terminal_rpc::{LaunchOutcome, LaunchRequest},
};
use cate_test_support::TestRun;
use rustix::process::{Pid, Signal, kill_process};
use std::{fs, path::Path, process::Stdio};
use tokio::{process::Command, time::timeout};

#[tokio::test]
async fn desktop_terminal_view_continues_the_observed_exit_into_a_real_shell() {
    timeout(Duration::from_secs(20), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        fs::create_dir(&workspace).unwrap();
        let home = fixture.root().join("h");
        fs::create_dir(&home).unwrap();
        let data = DataPaths::new(&fixture.root().join("d")).unwrap();
        let paths = WorkspacePaths::new(&workspace, &data).unwrap();
        let engine =
            std::env::var_os("CATE_TEST_ENGINE").expect("inject the current fixture engine");
        let mut child = Command::new(engine)
            .arg("serve")
            .arg(paths.workspace())
            .arg("--data-root")
            .arg(&data.root)
            .args(["--shell", "/bin/sh", "--shell-home"])
            .arg(&home)
            .args([
                "--shell-arg",
                "-c",
                "--shell-arg",
                "printf 'continued-shell-ready\\n'; exec /bin/cat",
            ])
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .kill_on_drop(true)
            .spawn()
            .unwrap();

        let mut client = LocalReconnectSession::new(
            cate_desktop::LocalDocumentSession::new(ClientId::new("shell-continue-view").unwrap()),
            paths.socket(),
            ClientDeclaration {
                public_key: vec![21],
                name: "desktop shell continuation fixture".into(),
                features: vec![],
            },
        );
        client.enable_trust().unwrap();
        while !matches!(client.state(), ReconnectState::Live { .. }) {
            if client.session().core().state() == DocumentConnectionState::Live
                && client
                    .session()
                    .trust()
                    .is_some_and(|trust| trust.state() == TrustState::AwaitingDecision)
            {
                client.decide_trust(true).unwrap();
            }
            client.step().await.unwrap();
        }

        let panel = PanelId::new("command-panel").unwrap();
        client
            .submit(Batch {
                operations: vec![Operation::CreatePanel {
                    id: panel.clone(),
                    panel: Panel {
                        kind: PanelKind::Terminal,
                        title: "Terminal".into(),
                        canvas: None,
                        worktree: None,
                        fields: Default::default(),
                    },
                    target: PlacementTarget::Window {
                        window: WindowId::main(),
                        stack: DockId::new("main").unwrap(),
                    },
                }],
                discard: Default::default(),
            })
            .unwrap();
        let wanted = [panel.clone()];
        let mut views = TerminalViews::default();
        let session = loop {
            views.reconcile(&mut client, &wanted);
            if let Some(pane) = views.panes().get(&panel).filter(|pane| pane.can_start()) {
                assert!(pane.session.terminal.is_none());
                assert!(pane.frame.is_none());
                assert!(!views.views.contains_key(&panel));
                break pane.session.id.clone();
            }
            TerminalViews::refresh(&mut client);
            client.step().await.unwrap();
        };
        let marker = fixture.root().join("runs");
        let launched = client
            .launch_terminal(LaunchRequest {
                session,
                operation: 1,
                program: FilePath::Utf8("/bin/sh".into()),
                args: vec![
                    "-c".into(),
                    "printf x >> \"$1\"; printf 'earlier-command-output\\n'; exit 7".into(),
                    "fixture".into(),
                    marker.to_str().unwrap().into(),
                ],
                environment: Default::default(),
                size: Size {
                    rows: 6,
                    cols: 60,
                    pixel_width: 0,
                    pixel_height: 0,
                },
                history_lines: 64,
                palette: default_palette(),
            })
            .unwrap();
        let old_terminal = loop {
            if let Some(result) = client.take_terminal_action_result() {
                assert_eq!(result.action, launched);
                let Ok(SessionActionOutcome::Launch(LaunchOutcome::Started { terminal })) =
                    result.result
                else {
                    panic!("fixture command did not start");
                };
                break terminal;
            }
            client.step().await.unwrap();
        };
        let displayed = loop {
            views.reconcile(&mut client, &wanted);
            if let Some(observed) = views
                .panes()
                .get(&panel)
                .and_then(TerminalPane::continue_shell_request)
            {
                break observed;
            }
            if !client
                .session()
                .terminal_sessions()
                .catalog()
                .is_some_and(|catalog| {
                    catalog
                        .sessions
                        .iter()
                        .any(|session| session.id.panel == panel && session.can_continue)
                })
            {
                TerminalViews::refresh(&mut client);
            }
            client.step().await.unwrap();
        };
        assert_eq!(displayed.request.source.terminal, old_terminal);
        let old_view = views.views[&panel].id;
        let mut stale = displayed.clone();
        stale.request.source.revision += 1;
        assert!(views.continue_shell(&mut client, &wanted, stale).is_err());
        let action = views
            .continue_shell(&mut client, &wanted, displayed.clone())
            .unwrap();
        let new_terminal = loop {
            if let Some(result) = client.take_terminal_action_result() {
                assert_eq!(result.action, action);
                let Ok(SessionActionOutcome::ContinueShell(reply)) = result.result else {
                    panic!("fixture shell did not continue");
                };
                assert_eq!(reply.request, displayed.request);
                let LaunchOutcome::Started { terminal } = reply.outcome else {
                    panic!("fixture shell rejected: {:?}", reply.outcome);
                };
                break terminal;
            }
            client.step().await.unwrap();
        };
        assert_ne!(new_terminal, old_terminal);

        let new_view = loop {
            views.reconcile(&mut client, &wanted);
            if let Some(pane) = views.panes().get(&panel)
                && let Some(frame) = &pane.frame
                && frame.cursor.terminal == new_terminal
            {
                let text: String = frame.cells.iter().map(|cell| cell.text.as_str()).collect();
                if text.contains("continued-shell-ready") {
                    assert!(text.contains("earlier-command-output"));
                    assert!(pane.continue_shell_request().is_none());
                    break views.views[&panel].id;
                }
            }
            TerminalViews::refresh(&mut client);
            client.step().await.unwrap();
        };
        assert_ne!(new_view, old_view);
        while client.session().screens().state(old_view).is_some() {
            client.step().await.unwrap();
        }
        views.reconcile(&mut client, &[]);
        assert!(views.views.is_empty());
        while client.session().screens().state(new_view).is_some() {
            client.step().await.unwrap();
        }
        assert_eq!(fs::read(marker).unwrap(), b"x");
        drop(client);
        kill_process(
            Pid::from_raw(child.id().unwrap() as i32).unwrap(),
            Signal::TERM,
        )
        .unwrap();
        assert!(child.wait().await.unwrap().success());
        assert!(!paths.socket().exists());
    })
    .await
    .unwrap();
}
