//! Without a host catalog the runtime offers the provider CLIs on the terminal
//! shell's PATH and launches them in the shell's environment.
use super::{
    ScreenPeer, caller_terminal, caption_snapshot, config, create_caller_panels, grant,
    login_capture_profile, panel_change, ready, run, session_catalog, terminal_options,
};
use cate_model::AgentProvider;
use cate_protocol::{Reply, RpcErrorCode, RpcMethod, terminal_rpc as terminal};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::time::timeout;

#[path = "agent_discovery/phase2_setup_async.rs"]
mod phase2_setup_async;

fn fake_cli(path: &Path, body: &str) {
    fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn isolated_setup_shell(root: &Path) -> (PathBuf, cate_engine::TerminalShellProfile) {
    let bin = root.join("setup-bin");
    let home = root.join("setup-home");
    fs::create_dir(&bin).unwrap();
    fs::create_dir(&home).unwrap();
    let profile = cate_engine::TerminalShellProfile {
        preferred: Some(cate_engine::ShellCandidate {
            program: "/bin/sh".into(),
            args: vec![],
        }),
        fallbacks: vec![],
        home,
        terminal_type: "xterm-256color".into(),
        environment: BTreeMap::from([
            ("PATH".into(), bin.display().to_string()),
            ("FIXTURE_SETUP_ROOT".into(), root.display().to_string()),
        ]),
    };
    (bin, profile)
}

async fn providers(peer: &mut ScreenPeer) -> Vec<AgentProvider> {
    let Reply::Ok(value) = peer.call::<terminal::AgentProviders>(&()).await else {
        panic!("agent provider catalog unavailable");
    };
    terminal::AgentProviders::decode_output(value).unwrap()
}

#[test]
fn discovered_provider_on_shell_path_launches_with_shell_environment() {
    run(async {
        let (fixture, config) = config();
        let workspace = config.runtime.workspace().to_owned();
        let bin = fixture.root().join("agent-bin");
        fs::create_dir(&bin).unwrap();
        fake_cli(
            &bin.join("codex"),
            "printf '%s' \"$1\" > agent-argv\nprintf '%s' \"$HOME\" > agent-home\necho true > agent-launched\nexec /bin/cat",
        );
        let home = fixture.root().join("discovery-home");
        fs::create_dir(&home).unwrap();
        let profile = cate_engine::TerminalShellProfile {
            preferred: Some(cate_engine::ShellCandidate {
                program: "/bin/sh".into(),
                args: vec![],
            }),
            fallbacks: vec![],
            home: home.clone(),
            terminal_type: "xterm-256color".into(),
            environment: BTreeMap::from([(
                "PATH".into(),
                format!("{}:/usr/bin:/bin", bin.display()),
            )]),
        };
        let mut runtime = config
            .start_local_terminals_with_shell(profile)
            .await
            .unwrap();
        runtime.enable_agent_discovery(None).unwrap();
        assert!(runtime.enable_agent_discovery(None).is_err());
        grant(&runtime.trust()).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(231), false).await;
        create_caller_panels(&mut peer, &epoch, &["agent"]).await;
        assert_eq!(providers(&mut peer).await, vec![AgentProvider::Codex]);

        // A CLI installed later is offered on the next query.
        fake_cli(&bin.join("pi"), "exit 0");
        assert_eq!(
            providers(&mut peer).await,
            vec![AgentProvider::Codex, AgentProvider::Pi]
        );

        let session = session_catalog(&mut peer).await.sessions.remove(0).id;
        let launch = terminal::AgentLaunchRequest {
            provider: AgentProvider::Codex,
            setup: None,
            prompt: Some("Fix the failing test".into()),
            terminal: terminal::ShellLaunchRequest {
                session,
                operation: 1,
                size: cate_protocol::terminal_screen::Size {
                    rows: 24,
                    cols: 80,
                    pixel_width: 0,
                    pixel_height: 0,
                },
                history_lines: 0,
                palette: terminal_options().palette,
            },
        };
        let Reply::Ok(value) = caller_terminal::<terminal::LaunchAgent>(&mut peer, &launch).await
        else {
            panic!("discovered agent launch refused");
        };
        assert!(matches!(
            terminal::LaunchAgent::decode_output(value).unwrap().outcome,
            terminal::LaunchOutcome::Started { .. }
        ));
        timeout(
            Duration::from_secs(5),
            ready(&workspace.join("agent-launched")),
        )
        .await
        .unwrap();
        assert_eq!(
            fs::read(workspace.join("agent-argv")).unwrap(),
            b"Complete this coding task:\n\nFix the failing test"
        );
        assert_eq!(
            fs::read_to_string(workspace.join("agent-home")).unwrap(),
            home.to_str().unwrap()
        );
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn discovery_uses_the_login_path_captured_after_trust() {
    run(async {
        let (fixture, config) = config();
        let workspace = config.runtime.workspace().to_owned();
        let bin = fixture.root().join("login-only-bin");
        fs::create_dir(&bin).unwrap();
        fake_cli(
            &bin.join("codex"),
            "printf '%s' \"$PATH\" > agent-path\necho true > agent-launched\nexec /bin/cat",
        );
        // Only the login profile puts the CLI on PATH; the shell's own is /base/bin.
        let (profile, _, _, _) = login_capture_profile(
            &fixture,
            &format!("export PATH={}:/usr/bin:/bin\n", bin.display()),
        );
        let mut runtime = config
            .start_local_terminals_with_shell(profile)
            .await
            .unwrap();
        runtime.enable_agent_discovery(None).unwrap();
        let sessions = runtime.terminal_sessions().unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        sessions
            .configure_startup_login("/usr/bin/env".into(), Duration::from_secs(2))
            .unwrap();
        // Startup capture before trust is refused, as in a desktop launch.
        let refused = sessions
            .capture_login_environment(cate_engine::LoginCaptureRequest {
                epoch: epoch.clone(),
                operation: 1,
                environment_program: "/usr/bin/env".into(),
                timeout: Duration::from_secs(2),
            })
            .await
            .unwrap();
        assert!(matches!(
            refused.outcome,
            cate_engine::LoginCaptureOutcome::Failed { .. }
        ));
        let trust = runtime.trust();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(232), false).await;
        create_caller_panels(&mut peer, &epoch, &["agent"]).await;
        // Untrusted: no capture yet, so no list from the pre-login PATH.
        assert!(matches!(
            peer.call::<terminal::AgentProviders>(&()).await,
            Reply::Error(_)
        ));
        grant(&trust).await;
        let providers = timeout(Duration::from_secs(10), async {
            loop {
                if let Reply::Ok(value) = peer.call::<terminal::AgentProviders>(&()).await {
                    break terminal::AgentProviders::decode_output(value).unwrap();
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(providers, vec![AgentProvider::Codex]);

        let session = session_catalog(&mut peer).await.sessions.remove(0).id;
        let launch = terminal::AgentLaunchRequest {
            provider: AgentProvider::Codex,
            setup: None,
            prompt: None,
            terminal: terminal::ShellLaunchRequest {
                session,
                operation: 1,
                size: cate_protocol::terminal_screen::Size {
                    rows: 24,
                    cols: 80,
                    pixel_width: 0,
                    pixel_height: 0,
                },
                history_lines: 0,
                palette: terminal_options().palette,
            },
        };
        let Reply::Ok(value) = caller_terminal::<terminal::LaunchAgent>(&mut peer, &launch).await
        else {
            panic!("discovered agent launch refused");
        };
        assert!(matches!(
            terminal::LaunchAgent::decode_output(value).unwrap().outcome,
            terminal::LaunchOutcome::Started { .. }
        ));
        timeout(
            Duration::from_secs(5),
            ready(&workspace.join("agent-launched")),
        )
        .await
        .unwrap();
        assert!(
            fs::read_to_string(workspace.join("agent-path"))
                .unwrap()
                .starts_with(bin.to_str().unwrap())
        );
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn untrusted_setup_refuses_probes_and_pty_commands_before_execution() {
    run(async {
        let (fixture, config) = config();
        let root = fixture.root();
        let (bin, profile) = isolated_setup_shell(root);
        fake_cli(
            &bin.join("codex"),
            r#"echo codex >> "$FIXTURE_SETUP_ROOT/setup-command-executed""#,
        );
        fake_cli(
            &bin.join("npm"),
            r#"echo npm >> "$FIXTURE_SETUP_ROOT/setup-command-executed""#,
        );
        let mut runtime = config
            .start_local_terminals_with_shell(profile)
            .await
            .unwrap();
        runtime.enable_agent_discovery(None).unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(231), false).await;
        assert!(matches!(
            peer.call::<terminal::AgentSetups>(&()).await,
            Reply::Error(error) if error.code == RpcErrorCode::Unauthorized
        ));
        create_caller_panels(&mut peer, &epoch, &["install", "sign-in"]).await;
        let sessions = session_catalog(&mut peer).await.sessions;
        assert_eq!(sessions.len(), 2);
        for (setup, session) in [
            terminal::AgentSetupAction::Install,
            terminal::AgentSetupAction::SignIn,
        ]
        .into_iter()
        .zip(sessions)
        {
            let request = terminal::AgentLaunchRequest {
                provider: AgentProvider::Codex,
                setup: Some(setup),
                prompt: None,
                terminal: terminal::ShellLaunchRequest {
                    session: session.id,
                    operation: 1,
                    size: cate_protocol::terminal_screen::Size {
                        rows: 24,
                        cols: 80,
                        pixel_width: 0,
                        pixel_height: 0,
                    },
                    history_lines: 0,
                    palette: terminal_options().palette,
                },
            };
            match caller_terminal::<terminal::LaunchAgent>(&mut peer, &request).await {
                Reply::Error(error) => assert_eq!(error.code, RpcErrorCode::Unauthorized),
                Reply::Ok(value) => assert_eq!(
                    terminal::LaunchAgent::decode_output(value).unwrap().outcome,
                    terminal::LaunchOutcome::Rejected {
                        reason: terminal::LaunchRejection::Untrusted
                    }
                ),
            }
        }
        let sessions = session_catalog(&mut peer).await.sessions;
        assert!(sessions.iter().all(|session| session.terminal.is_none()));
        assert!(!root.join("setup-command-executed").exists());
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
#[ignore = "gap: native-agent-setup-inspection-is-not-shared"]
fn concurrent_workspace_setup_inspections_share_the_running_probe() {
    run(async {
        let (fixture, config) = config();
        let root = fixture.root();
        let (bin, profile) = isolated_setup_shell(root);
        fake_cli(
            &bin.join("codex"),
            r#"if [ "$1" = "--version" ]; then
    printf 'true\n' >> "$FIXTURE_SETUP_ROOT/probe-started"
    while [ ! -f "$FIXTURE_SETUP_ROOT/release-probe" ]; do /bin/sleep 0.02; done
    printf 'codex 0.155.0\n'
else
    printf 'Not logged in\n'
fi"#,
        );
        let mut runtime = config
            .start_local_terminals_with_shell(profile)
            .await
            .unwrap();
        runtime.enable_agent_discovery(None).unwrap();
        grant(&runtime.trust()).await;
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut first = ScreenPeer::open(&config, Some(231), false).await;
        let mut second = ScreenPeer::open(&config, Some(232), false).await;
        let first_request = first.send::<terminal::AgentSetups>(&()).await;
        let started = root.join("probe-started");
        timeout(Duration::from_secs(3), ready(&started))
            .await
            .unwrap();
        let second_request = second.send::<terminal::AgentSetups>(&()).await;
        let second_reply =
            timeout(Duration::from_millis(100), second.receive(second_request)).await;
        fs::write(root.join("release-probe"), b"").unwrap();
        let first_reply = timeout(Duration::from_secs(3), first.receive(first_request))
            .await
            .unwrap();
        let second_reply = match second_reply {
            Ok(reply) => reply,
            Err(_) => timeout(Duration::from_secs(3), second.receive(second_request))
                .await
                .unwrap(),
        };
        drop(first);
        drop(second);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
        assert!(matches!(first_reply, Reply::Ok(_)), "{first_reply:?}");
        assert_eq!(second_reply, first_reply);
        assert_eq!(fs::read_to_string(started).unwrap(), "true\n");
    });
}

#[test]
fn setup_terminals_run_the_installer_and_sign_in_command_on_the_shell_path() {
    run(async {
        let (fixture, config) = config();
        let workspace = config.runtime.workspace().to_owned();
        let bin = fixture.root().join("setup-bin");
        fs::create_dir(&bin).unwrap();
        // The installer resolves npm on the terminal's PATH.
        fake_cli(
            &bin.join("npm"),
            "printf '%s' \"$*\" > npm-argv\necho true > npm-done",
        );
        fake_cli(
            &bin.join("codex"),
            "printf '%s' \"$*\" > codex-argv\necho true > codex-done",
        );
        let home = fixture.root().join("setup-home");
        fs::create_dir(&home).unwrap();
        let profile = cate_engine::TerminalShellProfile {
            preferred: Some(cate_engine::ShellCandidate {
                program: "/bin/sh".into(),
                args: vec![],
            }),
            fallbacks: vec![],
            home,
            terminal_type: "xterm-256color".into(),
            environment: BTreeMap::from([(
                "PATH".into(),
                format!("{}:/usr/bin:/bin", bin.display()),
            )]),
        };
        let mut runtime = config
            .start_local_terminals_with_shell(profile)
            .await
            .unwrap();
        runtime.enable_agent_discovery(None).unwrap();
        grant(&runtime.trust()).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(231), false).await;
        create_caller_panels(&mut peer, &epoch, &["install", "sign-in"]).await;
        let sessions = session_catalog(&mut peer).await.sessions;
        let request = |index: usize, provider, setup| terminal::AgentLaunchRequest {
            provider,
            setup: Some(setup),
            prompt: None,
            terminal: terminal::ShellLaunchRequest {
                session: sessions[index].id.clone(),
                operation: 1,
                size: cate_protocol::terminal_screen::Size {
                    rows: 24,
                    cols: 80,
                    pixel_width: 0,
                    pixel_height: 0,
                },
                history_lines: 0,
                palette: terminal_options().palette,
            },
        };
        // A setup terminal takes no prompt.
        let mut prompted = request(0, AgentProvider::Codex, terminal::AgentSetupAction::Install);
        prompted.prompt = Some("Fix it".into());
        assert!(!prompted.valid());
        for (index, setup) in [
            terminal::AgentSetupAction::Install,
            terminal::AgentSetupAction::SignIn,
        ]
        .into_iter()
        .enumerate()
        {
            let launch = request(index, AgentProvider::Codex, setup);
            let Reply::Ok(value) =
                caller_terminal::<terminal::LaunchAgent>(&mut peer, &launch).await
            else {
                panic!("setup launch refused");
            };
            assert!(matches!(
                terminal::LaunchAgent::decode_output(value).unwrap().outcome,
                terminal::LaunchOutcome::Started { .. }
            ));
        }
        for file in ["npm-done", "codex-done"] {
            timeout(Duration::from_secs(5), ready(&workspace.join(file)))
                .await
                .unwrap();
        }
        assert_eq!(
            fs::read_to_string(workspace.join("npm-argv")).unwrap(),
            "install -g @openai/codex"
        );
        assert_eq!(
            fs::read_to_string(workspace.join("codex-argv")).unwrap(),
            "login --device-auth"
        );
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn limits_rpc_reads_the_discovered_cli_over_its_own_protocol() {
    run(async {
        let (fixture, config) = config();
        let bin = fixture.root().join("limits-bin");
        fs::create_dir(&bin).unwrap();
        // A fake `codex app-server`: initialize, then the account and limits.
        fake_cli(
            &bin.join("codex"),
            concat!(
                "[ \"$1\" = app-server ] || exit 3\n",
                "read -r init; echo '{\"id\":1,\"result\":{}}'\n",
                "read -r initialized; read -r account; read -r rates\n",
                "echo '{\"id\":2,\"result\":{\"account\":{\"type\":\"chatgpt\",\"email\":\"dev@example.test\",\"planType\":\"plus\"}}}'\n",
                "echo '{\"id\":3,\"result\":{\"rateLimits\":{\"primary\":{\"usedPercent\":25,\"windowDurationMins\":300,\"resetsAt\":1792291531},\"secondary\":{\"usedPercent\":60}}}}'\n",
                "exec /bin/cat"
            ),
        );
        let home = fixture.root().join("limits-home");
        fs::create_dir(&home).unwrap();
        let profile = cate_engine::TerminalShellProfile {
            preferred: Some(cate_engine::ShellCandidate {
                program: "/bin/sh".into(),
                args: vec![],
            }),
            fallbacks: vec![],
            home,
            terminal_type: "xterm-256color".into(),
            environment: BTreeMap::from([(
                "PATH".into(),
                format!("{}:/usr/bin:/bin", bin.display()),
            )]),
        };
        let mut runtime = config
            .start_local_terminals_with_shell(profile)
            .await
            .unwrap();
        runtime.enable_agent_discovery(None).unwrap();
        grant(&runtime.trust()).await;
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(231), false).await;
        let Reply::Ok(value) = peer.call::<terminal::AgentLimitsProbe>(&()).await else {
            panic!("agent limits refused");
        };
        let limits = terminal::AgentLimitsProbe::decode_output(value).unwrap();
        assert!(terminal::valid_agent_limits(&limits));
        // Claude Code is not installed, so only Codex reports.
        assert_eq!(limits.len(), 1);
        let codex = &limits[0];
        assert_eq!(codex.provider, AgentProvider::Codex);
        assert_eq!(codex.plan.as_deref(), Some("ChatGPT Plus Subscription"));
        let windows: Vec<_> = codex
            .windows
            .iter()
            .map(|window| (window.kind, window.used_percent, window.resets_at_ms))
            .collect();
        assert_eq!(
            windows,
            [
                (
                    terminal::LimitWindowKind::Session,
                    25,
                    Some(1_792_291_531_000)
                ),
                (terminal::LimitWindowKind::Weekly, 60, None),
            ]
        );
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn selected_interactive_agent_starts_while_its_setup_inspection_is_held() {
    use cate_model::{
        Batch, CanvasId, DockId, NodeId, Operation, Panel, PanelId, PanelKind, Placement,
        PlacementTarget, Rect, WindowId,
    };
    use cate_protocol::DocumentRpcResult;

    run(async {
        let (fixture, config) = config();
        let root = fixture.root();
        let (bin, profile) = isolated_setup_shell(root);
        fake_cli(
            &bin.join("codex"),
            r#"
if [ "${1-}" = --version ]; then
    printf 'true\n' > "$FIXTURE_SETUP_ROOT/probe-started"
    while [ ! -f "$FIXTURE_SETUP_ROOT/release-probe" ]; do /bin/sleep 0.02; done
    printf 'codex 0.155.0\n'
elif [ "${1-}" = login ]; then
    printf 'Not logged in\n'
else
    printf '%s\n' "$#" >> "$FIXTURE_SETUP_ROOT/interactive-argument-count"
    printf 'true\n' > "$FIXTURE_SETUP_ROOT/interactive-agent-started"
    exec /bin/cat
fi
"#,
        );
        let mut runtime = config
            .start_local_terminals_with_shell(profile)
            .await
            .unwrap();
        runtime.enable_agent_discovery(None).unwrap();
        grant(&runtime.trust()).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut owner = ScreenPeer::open(&config, Some(196), false).await;
        let mut inspector = ScreenPeer::open(&config, Some(197), false).await;
        let canvas = CanvasId::new("interactive-agents").unwrap();
        let canvas_panel = PanelId::new("interactive-agents").unwrap();
        assert!(matches!(
            panel_change(
                &mut owner,
                &epoch,
                1,
                0,
                Batch {
                    operations: vec![Operation::CreatePanel {
                        id: canvas_panel,
                        panel: Panel {
                            kind: PanelKind::Canvas,
                            title: "Agents".into(),
                            canvas: Some(canvas.clone()),
                            worktree: None,
                            fields: Default::default(),
                        },
                        target: PlacementTarget::Window {
                            window: WindowId::main(),
                            stack: DockId::new("interactive-agents").unwrap(),
                        },
                    }],
                    discard: Default::default(),
                },
            )
            .await,
            DocumentRpcResult::Value(_)
        ));
        let before = caption_snapshot(&mut owner).await;
        let request = inspector.send::<terminal::AgentSetups>(&()).await;
        timeout(Duration::from_secs(3), ready(&root.join("probe-started")))
            .await
            .unwrap();
        let pending_inspection =
            timeout(Duration::from_millis(100), inspector.receive(request)).await;
        assert!(
            pending_inspection.is_err(),
            "setup probe was not held: {pending_inspection:?}"
        );

        let panel = PanelId::new("interactive-agent").unwrap();
        let node = NodeId::new("interactive-agent").unwrap();
        let started = timeout(Duration::from_secs(4), async {
            let result = panel_change(
                &mut owner,
                &epoch,
                2,
                before.sequence,
                Batch {
                    operations: vec![Operation::CreatePanel {
                        id: panel.clone(),
                        panel: Panel {
                            kind: PanelKind::Terminal,
                            title: "Interactive agent".into(),
                            canvas: None,
                            worktree: None,
                            fields: Default::default(),
                        },
                        target: PlacementTarget::CanvasNode {
                            canvas: canvas.clone(),
                            node: node.clone(),
                            stack: DockId::new("interactive-agent").unwrap(),
                            rect: Rect {
                                x: 100.0,
                                y: 120.0,
                                width: 640.0,
                                height: 480.0,
                            },
                        },
                    }],
                    discard: Default::default(),
                },
            )
            .await;
            assert!(matches!(result, DocumentRpcResult::Value(_)), "{result:?}");
            let placed = caption_snapshot(&mut owner).await.document;
            assert_eq!(placed.panels.len(), before.document.panels.len() + 1);
            assert!(matches!(
                &placed.placements().unwrap()[&panel],
                Placement::Canvas { canvas: actual_canvas, node: actual_node, .. }
                    if *actual_canvas == canvas && *actual_node == node
            ));
            let session = session_catalog(&mut owner)
                .await
                .sessions
                .into_iter()
                .find(|row| row.id.panel == panel)
                .expect("placed terminal did not register a native session");
            let launch = terminal::AgentLaunchRequest {
                provider: AgentProvider::Codex,
                setup: None,
                prompt: None,
                terminal: terminal::ShellLaunchRequest {
                    session: session.id,
                    operation: 1,
                    size: cate_protocol::terminal_screen::Size {
                        rows: 24,
                        cols: 80,
                        pixel_width: 0,
                        pixel_height: 0,
                    },
                    history_lines: 0,
                    palette: terminal_options().palette,
                },
            };
            let reply = caller_terminal::<terminal::LaunchAgent>(&mut owner, &launch).await;
            if let Reply::Ok(value) = &reply
                && matches!(
                    terminal::LaunchAgent::decode_output(value.clone())
                        .unwrap()
                        .outcome,
                    terminal::LaunchOutcome::Started { .. }
                )
            {
                ready(&root.join("interactive-agent-started")).await;
            }
            reply
        })
        .await;
        let launch_log_before_release = fs::read(root.join("interactive-argument-count"));
        fs::write(root.join("release-probe"), b"").unwrap();
        let completed = timeout(Duration::from_secs(3), inspector.receive(request))
            .await
            .unwrap();
        drop((owner, inspector));
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
        let Reply::Ok(_) = completed else {
            panic!("released setup inspection failed: {completed:?}")
        };
        let Reply::Ok(value) =
            started.expect("panel placement or agent start waited for setup inspection")
        else {
            panic!("the selected interactive agent launch was rejected")
        };
        assert!(matches!(
            terminal::LaunchAgent::decode_output(value).unwrap().outcome,
            terminal::LaunchOutcome::Started { .. }
        ));
        assert_eq!(launch_log_before_release.unwrap(), b"0\n");
    });
}

#[test]
fn all_seven_native_setup_logins_run_one_owned_pty_and_reinspect_after_exit() {
    run(async {
        let (fixture, config) = config();
        let root = fixture.root();
        let (bin, profile) = isolated_setup_shell(root);
        let cases = [
            (AgentProvider::ClaudeCode, "auth login", true),
            (AgentProvider::Codex, "login --device-auth", true),
            (AgentProvider::Cursor, "login", true),
            (AgentProvider::Grok, "login --device-auth", false),
            (AgentProvider::OpenCode, "auth login", true),
            (AgentProvider::Pi, "", false),
            (AgentProvider::Kiro, "login --use-device-flow", true),
        ];
        assert_eq!(cases.map(|(provider, _, _)| provider), AgentProvider::ALL);
        for (provider, _, _) in cases {
            fake_cli(
                &bin.join(provider.definition().executable),
                r#"
name=${0##*/}
root=${FIXTURE_SETUP_ROOT:?}
case "$*" in
    '--version') printf '%s 2.4.0\n' "$name"; exit 0 ;;
    'auth status --json'|'login status'|'status --format json'|'whoami --format json'|'auth list')
        if [ -f "$root/finished-$name" ]; then
            printf '%s\n' '{"loggedIn":true,"plan":"fixture-plan","authMethod":"fixture-method"}'
        else
            printf '%s\n' '{"loggedIn":false}'
        fi
        exit 0 ;;
esac
printf '%s\n' "$*" >> "$root/login-$name"
while [ ! -f "$root/release-$name" ]; do /bin/sleep 0.02; done
: > "$root/finished-$name"
"#,
            );
        }
        let mut runtime = config
            .start_local_terminals_with_shell(profile)
            .await
            .unwrap();
        runtime.enable_agent_discovery(None).unwrap();
        grant(&runtime.trust()).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(230), false).await;
        let before = caller_terminal::<terminal::AgentSetups>(&mut peer, &()).await;
        let Reply::Ok(before) = before else {
            panic!("initial authenticated setup inspection failed: {before:?}");
        };
        let before = terminal::AgentSetups::decode_output(before).unwrap();
        for (provider, _, has_status) in cases {
            let setup = before.iter().find(|row| row.provider == provider).unwrap();
            assert!(matches!(
                setup.installation,
                terminal::AgentInstallation::Installed { .. }
            ));
            assert_eq!(
                setup.sign_in,
                if has_status {
                    terminal::AgentSignIn::SignedOut
                } else {
                    terminal::AgentSignIn::Unknown
                }
            );
        }
        let panel_names = cases.map(|(provider, _, _)| provider.as_str());
        create_caller_panels(&mut peer, &epoch, &panel_names).await;
        let sessions = session_catalog(&mut peer).await.sessions;
        let mut launched = Vec::new();
        for (provider, arguments, _) in cases {
            let name = provider.definition().executable;
            let session = sessions
                .iter()
                .find(|entry| entry.id.panel.as_str() == provider.as_str())
                .unwrap()
                .id
                .clone();
            let launch = terminal::AgentLaunchRequest {
                provider,
                setup: Some(terminal::AgentSetupAction::SignIn),
                prompt: None,
                terminal: terminal::ShellLaunchRequest {
                    session: session.clone(),
                    operation: 1,
                    size: cate_protocol::terminal_screen::Size {
                        rows: 24,
                        cols: 80,
                        pixel_width: 0,
                        pixel_height: 0,
                    },
                    history_lines: 0,
                    palette: terminal_options().palette,
                },
            };
            let first = caller_terminal::<terminal::LaunchAgent>(&mut peer, &launch).await;
            let Reply::Ok(first) = first else {
                panic!("{provider:?} login launch refused: {first:?}");
            };
            let first = terminal::LaunchAgent::decode_output(first).unwrap();
            assert!(
                matches!(first.outcome, terminal::LaunchOutcome::Started { .. }),
                "{provider:?}: {first:?}"
            );
            assert_eq!(first.session, session);
            let log = root.join(format!("login-{name}"));
            timeout(Duration::from_secs(3), async {
                loop {
                    if fs::read_to_string(&log).is_ok_and(|text| !text.is_empty()) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .expect("native login child never started");
            let duplicate = caller_terminal::<terminal::LaunchAgent>(&mut peer, &launch).await;
            let Reply::Ok(duplicate) = duplicate else {
                panic!("{provider:?} duplicate login receipt unavailable: {duplicate:?}");
            };
            assert_eq!(
                terminal::LaunchAgent::decode_output(duplicate).unwrap(),
                first
            );
            assert_eq!(
                fs::read_to_string(log).unwrap(),
                format!("{arguments}\n"),
                "{provider:?}"
            );
            launched.push((provider, session));
        }
        for (provider, _) in &launched {
            fs::write(
                root.join(format!("release-{}", provider.definition().executable)),
                b"",
            )
            .unwrap();
        }
        timeout(Duration::from_secs(5), async {
            loop {
                let current = session_catalog(&mut peer).await.sessions;
                if launched.iter().all(|(_, id)| {
                    current.iter().any(|entry| {
                        &entry.id == id && entry.state == terminal::SessionState::Exited
                    })
                }) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("one of the native login commands did not retire");
        let refreshed = caller_terminal::<terminal::AgentSetups>(&mut peer, &()).await;
        let Reply::Ok(refreshed) = refreshed else {
            panic!("setup status did not refresh after child exit");
        };
        let refreshed = terminal::AgentSetups::decode_output(refreshed).unwrap();
        for (provider, _, has_status) in cases {
            let setup = refreshed
                .iter()
                .find(|row| row.provider == provider)
                .unwrap();
            let expected = if has_status {
                terminal::AgentSignIn::SignedIn {
                    plan: Some("fixture-plan".into()),
                    method: Some("fixture-method".into()),
                }
            } else {
                terminal::AgentSignIn::Unknown
            };
            assert_eq!(setup.sign_in, expected, "{provider:?}");
        }
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
#[ignore = "gap: native-agent-setup-restart-loses-interruption-receipt"]
fn an_interrupted_native_login_is_reported_after_restart_and_can_retry() {
    run(async {
        let (fixture, config) = config();
        let root = fixture.root();
        let (bin, profile) = isolated_setup_shell(root);
        fake_cli(
            &bin.join("codex"),
            r#"
case "$*" in
    '--version') printf '%s\n' 'codex 0.155.0'; exit 0 ;;
    'login status') printf '%s\n' 'not logged in'; exit 0 ;;
    'login --device-auth') ;;
    *) exit 15 ;;
esac
printf '%s\n' "$$" >> "$FIXTURE_SETUP_ROOT/login-pids"
if [ -f "$FIXTURE_SETUP_ROOT/allow-retry" ]; then
    printf '%s\n' success > "$FIXTURE_SETUP_ROOT/retry-outcome"
    exit 0
fi
exec /bin/sleep 20
"#,
        );
        let start = async |profile| {
            let mut runtime = config
                .start_local_terminals_with_shell(profile)
                .await
                .unwrap();
            runtime.enable_agent_discovery(None).unwrap();
            let trust = runtime.trust();
            if !trust.current().trusted {
                grant(&trust).await;
            }
            let epoch = runtime.endpoint().epoch().clone();
            let (stop, stopping) = tokio::sync::oneshot::channel();
            let owned = tokio::spawn(runtime.serve(async {
                let _ = stopping.await;
            }));
            (epoch, stop, owned)
        };
        let launch = async |peer: &mut ScreenPeer, session: &terminal::SessionInfo| {
            let request = terminal::AgentLaunchRequest {
                provider: AgentProvider::Codex,
                setup: Some(terminal::AgentSetupAction::SignIn),
                prompt: None,
                terminal: terminal::ShellLaunchRequest {
                    session: session.id.clone(),
                    operation: 1,
                    size: cate_protocol::terminal_screen::Size {
                        rows: 24,
                        cols: 80,
                        pixel_width: 0,
                        pixel_height: 0,
                    },
                    history_lines: 0,
                    palette: terminal_options().palette,
                },
            };
            let reply = caller_terminal::<terminal::LaunchAgent>(peer, &request).await;
            let Reply::Ok(reply) = reply else {
                panic!("the native Codex login did not start: {reply:?}");
            };
            let reply = terminal::LaunchAgent::decode_output(reply).unwrap();
            assert_eq!(reply.session, session.id);
            assert!(matches!(
                reply.outcome,
                terminal::LaunchOutcome::Started { .. }
            ));
        };
        let (old_epoch, stop, owned) = start(profile.clone()).await;
        let mut peer = ScreenPeer::open(&config, Some(222), false).await;
        create_caller_panels(&mut peer, &old_epoch, &["interrupted-login"]).await;
        let old = session_catalog(&mut peer).await.sessions.remove(0);
        launch(&mut peer, &old).await;
        let pids = root.join("login-pids");
        let first = timeout(Duration::from_secs(3), async {
            loop {
                if let Ok(value) = fs::read_to_string(&pids)
                    && let Ok(pid) = value.trim().parse::<u32>()
                {
                    break pid;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the private native login never executed");
        assert_eq!(
            session_catalog(&mut peer).await.sessions[0].state,
            terminal::SessionState::Running
        );
        drop(peer);
        stop.send(()).unwrap();
        owned.await.unwrap().unwrap();
        let live = std::process::Command::new("/bin/kill")
            .args(["-0", &first.to_string()])
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success();
        assert!(!live, "shutdown failed to reap the private login PTY");

        let (new_epoch, stop, owned) = start(profile).await;
        let mut peer = ScreenPeer::open(&config, Some(223), false).await;
        let after = session_catalog(&mut peer).await.sessions.remove(0);
        assert_eq!(after.id.panel, old.id.panel);
        assert_ne!(new_epoch, old_epoch);
        assert_eq!(after.id.epoch, new_epoch);
        assert!(
            after.terminal.is_none(),
            "native startup replayed an unfinished login"
        );
        assert_eq!(fs::read_to_string(&pids).unwrap().lines().count(), 1);
        fs::write(root.join("allow-retry"), b"").unwrap();
        launch(&mut peer, &after).await;
        timeout(Duration::from_secs(3), async {
            loop {
                if fs::read_to_string(root.join("retry-outcome"))
                    .is_ok_and(|value| value == "success\n")
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("an explicit new login in the restarted runtime did not finish");
        assert_eq!(fs::read_to_string(pids).unwrap().lines().count(), 2);
        drop(peer);
        stop.send(()).unwrap();
        owned.await.unwrap().unwrap();
        assert_eq!(
            after.state,
            terminal::SessionState::Exited,
            "the restarted native owner forgot the interrupted login instead of reporting its end"
        );
    });
}

#[test]
fn native_setup_login_refuses_missing_and_broken_executables_then_starts_a_retry() {
    run(async {
        let (fixture, config) = config();
        let root = fixture.root();
        let (bin, profile) = isolated_setup_shell(root);
        let mut runtime = config
            .start_local_terminals_with_shell(profile)
            .await
            .unwrap();
        runtime.enable_agent_discovery(None).unwrap();
        grant(&runtime.trust()).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(224), false).await;
        create_caller_panels(&mut peer, &epoch, &["setup-retry"]).await;
        let before = session_catalog(&mut peer).await.sessions.remove(0);
        let mut request = terminal::AgentLaunchRequest {
            provider: AgentProvider::Codex,
            setup: Some(terminal::AgentSetupAction::SignIn),
            prompt: None,
            terminal: terminal::ShellLaunchRequest {
                session: before.id.clone(),
                operation: 1,
                size: cate_protocol::terminal_screen::Size {
                    rows: 24,
                    cols: 80,
                    pixel_width: 0,
                    pixel_height: 0,
                },
                history_lines: 0,
                palette: terminal_options().palette,
            },
        };
        let missing = caller_terminal::<terminal::LaunchAgent>(&mut peer, &request).await;
        assert!(
            matches!(missing, Reply::Error(_)),
            "missing native executable must refuse: {missing:?}"
        );
        assert_eq!(session_catalog(&mut peer).await.sessions[0], before);
        let broken = bin.join("codex");
        fs::write(&broken, b"#!/__private_fixture_missing_interpreter__\n").unwrap();
        fs::set_permissions(&broken, fs::Permissions::from_mode(0o755)).unwrap();
        let refused = caller_terminal::<terminal::LaunchAgent>(&mut peer, &request).await;
        match refused {
            Reply::Ok(value) => assert!(matches!(
                terminal::LaunchAgent::decode_output(value).unwrap().outcome,
                terminal::LaunchOutcome::Rejected { .. }
            )),
            Reply::Error(error) => {
                assert!(!error.message.contains(root.to_str().unwrap()));
                assert!(
                    !error
                        .message
                        .contains("__private_fixture_missing_interpreter__")
                );
            }
        }
        let after = session_catalog(&mut peer).await.sessions.remove(0);
        assert_eq!(after.id, before.id);
        assert_eq!(after.state, terminal::SessionState::Idle);
        assert!(after.terminal.is_none());
        fake_cli(
            &broken,
            r#"printf '%s\n' "$$" > "$FIXTURE_SETUP_ROOT/retry-pid"; printf '%s\n' "$*" > "$FIXTURE_SETUP_ROOT/retry-argv"; exec /bin/sleep 20"#,
        );
        request.terminal.operation = after.launch_operation + 1;
        let retry = caller_terminal::<terminal::LaunchAgent>(&mut peer, &request).await;
        let Reply::Ok(retry) = retry else {
            panic!("the known-good retry did not start: {retry:?}");
        };
        let retry = terminal::LaunchAgent::decode_output(retry).unwrap();
        assert_eq!(retry.session, before.id);
        assert!(matches!(
            retry.outcome,
            terminal::LaunchOutcome::Started { .. }
        ));
        let argv = timeout(Duration::from_secs(3), async {
            loop {
                if let Ok(value) = fs::read_to_string(root.join("retry-argv"))
                    && !value.is_empty()
                {
                    break value;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the repaired private login did not execute");
        assert_eq!(argv, "login --device-auth\n");
        let cancel = terminal::StopRequest {
            session: before.id,
            operation: 1,
            discard: true,
        };
        let stopped = timeout(Duration::from_secs(3), async {
            loop {
                let canceled = caller_terminal::<terminal::Stop>(&mut peer, &cancel).await;
                let Reply::Ok(canceled) = canceled else {
                    panic!("the explicit cancel did not reach the active login: {canceled:?}");
                };
                let canceled = terminal::Stop::decode_output(canceled).unwrap();
                assert!(canceled.matches(&cancel));
                match canceled.outcome {
                    terminal::StopOutcome::Pending => {
                        tokio::time::sleep(Duration::from_millis(5)).await
                    }
                    terminal::StopOutcome::Stopped { terminal, .. } => break terminal,
                    other => panic!("the login cancel returned an unexpected receipt: {other:?}"),
                }
            }
        })
        .await
        .expect("the native login cancel did not reap the owned PTY");
        assert_eq!(
            retry.outcome,
            terminal::LaunchOutcome::Started { terminal: stopped }
        );
        let pid = fs::read_to_string(root.join("retry-pid")).unwrap();
        assert!(
            !std::process::Command::new("/bin/kill")
                .args(["-0", pid.trim()])
                .stderr(std::process::Stdio::null())
                .status()
                .unwrap()
                .success()
        );
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
#[ignore = "gap: native-agent-setup-does-not-enable-hooks"]
fn native_codex_setup_enables_the_selected_workspace_hook_integration() {
    use cate_model::AgentHookMode;
    use cate_protocol::agent_rpc::HookModeChange;

    run(async {
        let (fixture, config) = config();
        let root = fixture.root();
        let (bin, profile) = isolated_setup_shell(root);
        fake_cli(
            &bin.join("codex"),
            r#"case "$*" in
    '--version') printf 'codex 0.155.0\n' ;;
    'login status') printf 'Not logged in\n' ;;
    'login --device-auth') printf '"%s"\n' "$*" > "$FIXTURE_SETUP_ROOT/login-command" ;;
    *) exit 2 ;;
esac"#,
        );
        let mut runtime = config
            .start_local_terminals_with_shell(profile)
            .await
            .unwrap();
        runtime.enable_agent_discovery(None).unwrap();
        let trust = runtime.trust();
        grant(&trust).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(230), false).await;

        let initial = trust.agent_hook_policy().await.unwrap();
        assert!(initial.overrides.is_empty());
        let signed_out = |reply| {
            let Reply::Ok(value) = reply else {
                panic!("Codex setup inspection failed: {reply:?}");
            };
            let rows = terminal::AgentSetups::decode_output(value).unwrap();
            assert!(rows.iter().any(|row| row.provider == AgentProvider::Codex
                && row.sign_in == terminal::AgentSignIn::SignedOut));
        };
        signed_out(caller_terminal::<terminal::AgentSetups>(&mut peer, &()).await);

        create_caller_panels(&mut peer, &epoch, &["codex-setup"]).await;
        let mut sessions = session_catalog(&mut peer).await.sessions;
        assert_eq!(sessions.len(), 1);
        let request = terminal::AgentLaunchRequest {
            provider: AgentProvider::Codex,
            setup: Some(terminal::AgentSetupAction::SignIn),
            prompt: None,
            terminal: terminal::ShellLaunchRequest {
                session: sessions.pop().unwrap().id,
                operation: 1,
                size: cate_protocol::terminal_screen::Size {
                    rows: 24,
                    cols: 80,
                    pixel_width: 0,
                    pixel_height: 0,
                },
                history_lines: 0,
                palette: terminal_options().palette,
            },
        };
        let reply = caller_terminal::<terminal::LaunchAgent>(&mut peer, &request).await;
        let Reply::Ok(value) = reply else {
            panic!("native Codex sign-in failed: {reply:?}");
        };
        let launched = terminal::LaunchAgent::decode_output(value).unwrap();
        assert!(matches!(
            launched.outcome,
            terminal::LaunchOutcome::Started { .. }
        ));
        let login = root.join("login-command");
        let command = timeout(Duration::from_secs(3), ready(&login))
            .await
            .unwrap();
        assert_eq!(command, "login --device-auth");
        signed_out(caller_terminal::<terminal::AgentSetups>(&mut peer, &()).await);

        let after_setup = trust.agent_hook_policy().await.unwrap();
        let enabled = BTreeMap::from([(AgentProvider::Codex, AgentHookMode::On)]);
        if after_setup.overrides != enabled {
            // The same workspace can persist the requested policy when the
            // integration is opted in through its explicit owner.
            trust
                .set_agent_hook_mode(HookModeChange {
                    expected: after_setup.cursor.clone(),
                    provider: AgentProvider::Codex,
                    mode: AgentHookMode::On,
                })
                .await
                .unwrap();
            assert_eq!(trust.agent_hook_policy().await.unwrap().overrides, enabled);
        }
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
        assert_eq!(after_setup.overrides, enabled);
    });
}
