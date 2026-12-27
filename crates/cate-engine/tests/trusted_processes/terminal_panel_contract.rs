//! Legacy terminal-panel control through the native workspace owner and PTY service.
use super::*;
use cate_model::{Batch, Operation};
use cate_protocol::{
    DocumentRpcResult, Message, Reply, RpcErrorCode, RpcMethod, file_rpc::FilePath,
    terminal_rpc as rpc,
};
use cate_transport::Frame;

#[path = "terminal_panel_contract/mobile_agent_worktree_name.rs"]
mod mobile_agent_worktree_name;

fn shell_options(session: rpc::SessionId) -> rpc::ShellLaunchRequest {
    rpc::ShellLaunchRequest {
        session,
        operation: 1,
        size: cate_protocol::terminal_screen::Size {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        },
        palette: terminal_options().palette,
        history_lines: 32,
    }
}

fn profile(home: PathBuf, program: &str, args: &[&str]) -> cate_engine::TerminalShellProfile {
    fs::create_dir(&home).unwrap();
    cate_engine::TerminalShellProfile {
        home,
        preferred: Some(cate_engine::ShellCandidate {
            program: program.into(),
            args: args.iter().copied().map(Into::into).collect(),
        }),
        fallbacks: Vec::new(),
        terminal_type: "xterm-256color".into(),
        environment: BTreeMap::from([
            ("PATH".into(), "/usr/bin:/bin".into()),
            ("PS1".into(), "CATE PANEL$ ".into()),
        ]),
    }
}

async fn launch_shell(peer: &mut ScreenPeer, session: rpc::SessionId) -> u64 {
    let Reply::Ok(value) = caller_terminal::<rpc::Shell>(peer, &shell_options(session)).await
    else {
        panic!("the private panel shell was rejected");
    };
    let rpc::LaunchOutcome::Started { terminal } =
        rpc::Shell::decode_output(value).unwrap().launch.outcome
    else {
        panic!("the private panel shell did not spawn");
    };
    terminal
}

async fn input(
    peer: &mut ScreenPeer,
    session: &rpc::SessionId,
    terminal: u64,
    sequence: u64,
    bytes: &[u8],
) {
    let Reply::Ok(value) = terminal_command(
        peer,
        &rpc::TerminalCommand {
            epoch: session.epoch.clone(),
            terminal,
            sequence,
            action: rpc::TerminalAction::Input {
                bytes: bytes.to_vec(),
            },
        },
    )
    .await
    else {
        panic!("input rejected for private panel PTY");
    };
    assert_eq!(
        rpc::Control::decode_output(value).unwrap().outcome,
        rpc::TerminalOutcome::Input {
            accepted: u32::try_from(bytes.len()).unwrap()
        }
    );
}

#[test]
fn removing_an_exited_command_panel_fences_any_fallback_shell() {
    run(async {
        let (fixture, config) = config();
        let workspace = config.runtime.workspace();
        let shell = profile(
            fixture.root().join("home"),
            "/bin/sh",
            &["-c", "touch fallback-started; exec /bin/cat"],
        );
        let runtime = config
            .start_local_terminals_with_shell(shell)
            .await
            .unwrap();
        let trust = runtime.trust();
        grant(&trust).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(196), false).await;
        create_caller_panels(&mut peer, &epoch, &["retire-command"]).await;
        let session = session_catalog(&mut peer).await.sessions.remove(0).id;
        let options = shell_options(session.clone());
        let launch = rpc::LaunchRequest {
            session: session.clone(),
            operation: options.operation,
            program: FilePath::Utf8("/bin/sh".into()),
            args: vec!["-c".into(), "printf 'command ended\\n'; exit 1".into()],
            environment: BTreeMap::new(),
            size: options.size,
            palette: options.palette,
            history_lines: options.history_lines,
        };
        let Reply::Ok(value) = launch_rpc(&mut peer, &launch).await else {
            panic!("the private command was rejected");
        };
        let rpc::LaunchOutcome::Started { terminal } =
            rpc::Launch::decode_output(value).unwrap().outcome
        else {
            panic!("the private command did not start");
        };
        let row = timeout(
            Duration::from_secs(3),
            continuation_exited(&mut peer, &session),
        )
        .await
        .unwrap();
        assert_eq!(row.terminal, Some(terminal));
        let source = terminal_catalog(&mut peer)
            .await
            .terminals
            .into_iter()
            .find(|row| row.cursor.terminal == terminal)
            .unwrap();
        assert_eq!(source.exit.unwrap().code, Some(1));
        let changed = panel_change(
            &mut peer,
            &epoch,
            2,
            1,
            Batch {
                operations: vec![Operation::RemovePanel {
                    id: session.panel.clone(),
                }],
                discard: Default::default(),
            },
        )
        .await;
        assert!(
            matches!(changed, DocumentRpcResult::Value(_)),
            "panel removal failed: {changed:?}"
        );
        assert!(session_catalog(&mut peer).await.sessions.is_empty());
        assert!(
            matches!(caller_terminal::<rpc::ContinueShell>(&mut peer, &rpc::ContinueShellRequest {
            session, source: source.cursor, operation: 1,
        }).await, Reply::Error(error) if error.code == RpcErrorCode::Gone)
        );
        timeout(Duration::from_secs(3), async {
            while terminal_catalog(&mut peer)
                .await
                .terminals
                .iter()
                .any(|row| row.cursor.terminal == terminal)
            {
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("removed command kept its old PTY screen");
        assert!(!workspace.join("fallback-started").exists());
        timeout(Duration::from_secs(3), async {
            loop {
                match trust.tracked_processes() {
                    Ok(0) => break,
                    Ok(_) | Err(TrustError::Capacity) => sleep(Duration::from_millis(20)).await,
                    result => panic!("could not check retired panel process count: {result:?}"),
                }
            }
        })
        .await
        .expect("removed panel retained a tracked child");
        drop(peer);
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn terminal_termination_stops_the_process_and_unknown_operations_are_rejected() {
    run(async {
        let (fixture, config) = config();
        let shell = profile(
            fixture.root().join("home"),
            "/bin/sh",
            &["-c", "exec /bin/cat"],
        );
        let runtime = config
            .start_local_terminals_with_shell(shell)
            .await
            .unwrap();
        grant(&runtime.trust()).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(197), false).await;
        create_caller_panels(&mut peer, &epoch, &["terminate-shell"]).await;
        let session = session_catalog(&mut peer).await.sessions.remove(0).id;
        let terminal = launch_shell(&mut peer, session.clone()).await;
        peer.next += 1;
        let id = peer.next;
        peer.write
            .enqueue(&Frame::Control(Message::Request {
                id,
                method: "terminal.nope".into(),
                params: serde_json::json!({"session":session}),
            }))
            .unwrap();
        peer.write.flush().await.unwrap();
        assert!(
            matches!(peer.receive(id).await, Reply::Error(error) if error.code == RpcErrorCode::MethodNotFound)
        );
        assert_eq!(
            session_catalog(&mut peer).await.sessions[0].terminal,
            Some(terminal)
        );
        let request = rpc::StopRequest {
            session: session.clone(),
            operation: 1,
            discard: true,
        };
        let exit = timeout(Duration::from_secs(3), async {
            loop {
                match stop_rpc(&mut peer, &request).await.outcome {
                    rpc::StopOutcome::Pending => sleep(Duration::from_millis(20)).await,
                    rpc::StopOutcome::Stopped {
                        terminal: stopped,
                        exit,
                    } => {
                        assert_eq!(stopped, terminal);
                        break exit;
                    }
                    other => panic!("native termination rejected: {other:?}"),
                }
            }
        })
        .await
        .expect("native termination did not join the PTY child");
        assert!(exit.valid());
        assert!(
            terminal_catalog(&mut peer)
                .await
                .terminals
                .iter()
                .any(|row| row.cursor.terminal == terminal && row.exit == Some(exit))
        );
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn real_panel_pty_publishes_foreground_title_checkout_and_exit() {
    run(async {
        let (fixture, config) = config();
        let sub = config.runtime.workspace().join("sub");
        fs::create_dir(&sub).unwrap();
        fs::write(sub.join("notes.txt"), b"relative fixture link\n").unwrap();
        let shell = profile(
            fixture.root().join("home"),
            "/bin/bash",
            &["--noprofile", "--norc", "-i"],
        );
        let runtime = config
            .start_local_terminals_with_shell(shell)
            .await
            .unwrap();
        grant(&runtime.trust()).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let key = 198;
        let mut peer = ScreenPeer::open(&config, Some(key), false).await;
        create_caller_panels(&mut peer, &epoch, &["follow-shell"]).await;
        let session = session_catalog(&mut peer).await.sessions.remove(0).id;
        let terminal = launch_shell(&mut peer, session.clone()).await;
        input(
            &mut peer,
            &session,
            terminal,
            1,
            b"cd sub; printf '\\033]2;Panel fixture title\\007'; /bin/cat; exit 3\n",
        )
        .await;
        let observed = timeout(Duration::from_secs(5), async {
            loop {
                if let Some(row) = terminal_catalog(&mut peer)
                    .await
                    .terminals
                    .into_iter()
                    .find(|row| {
                        row.cursor.terminal == terminal
                            && row.foreground.as_ref().and_then(|job| job.name.as_deref())
                                == Some("cat")
                    })
                {
                    break row;
                }
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("native PTY catalog did not report the foreground cat");
        assert!(observed.exit.is_none());
        timeout(Duration::from_secs(3), async {
            let mut view = 1;
            loop {
                let screen = continuation_frame(&mut peer, &config, key, terminal, view).await;
                if screen.metadata.title == "Panel fixture title" {
                    break;
                }
                view += 1;
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("native PTY frame did not publish its OSC title");
        let request = rpc::TerminalLinkRequest {
            epoch,
            terminal,
            path: "notes.txt".into(),
        };
        let Reply::Ok(value) = peer.call::<rpc::ResolveLink>(&request).await else {
            panic!("terminal link resolution failed");
        };
        assert_eq!(
            rpc::ResolveLink::decode_output(value).unwrap().file,
            Some(FilePath::Utf8("sub/notes.txt".into()))
        );
        input(&mut peer, &session, terminal, 2, b"\x04").await;
        let exited = timeout(
            Duration::from_secs(4),
            continuation_exited(&mut peer, &session),
        )
        .await
        .unwrap();
        assert_eq!(exited.terminal, Some(terminal));
        let final_state = terminal_catalog(&mut peer)
            .await
            .terminals
            .into_iter()
            .find(|row| row.cursor.terminal == terminal)
            .unwrap();
        assert_eq!(final_state.exit.unwrap().code, Some(3));
        assert!(final_state.foreground.is_none());
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn rebinding_the_panel_fences_its_old_pty_and_launches_in_the_registered_checkout() {
    checkout_transition(false);
}

#[test]
#[ignore = "gap: terminal-worktree-switch-awaits-explicit-shell-launch"]
fn rebinding_the_panel_automatically_opens_the_new_checkout_shell() {
    checkout_transition(true);
}

pub(super) fn initialize_worktree_fixture_repository(workspace: &std::path::Path) {
    let git = |args: &[&str]| {
        let output = std::process::Command::new("/usr/bin/git")
            .current_dir(workspace)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .args([
                "-c",
                "user.name=Cate fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init", "-q", "-b", "fixture"]);
    fs::write(workspace.join("baseline.txt"), b"baseline\n").unwrap();
    git(&["add", "--", "baseline.txt"]);
    git(&["commit", "-m", "Fixture baseline", "--", "baseline.txt"]);
}

fn checkout_transition(expect_automatic: bool) {
    use cate_model::{ClientId, WorktreeId};
    use cate_protocol::{DocumentMutation, OperationKey, repository_rpc as repo};

    run(async {
        let (fixture, config) = config();
        let workspace = config.runtime.workspace();
        initialize_worktree_fixture_repository(workspace);
        let locations = fixture.root().join("shell-directories");
        let mut shell = profile(
            fixture.root().join("home"),
            "/bin/sh",
            // A shell that waits: a program in its place would guard the close.
            &[
                "-c",
                "pwd -P >> \"$CATE_FIXTURE_CWDS\"; while read -r line; do :; done",
            ],
        );
        shell.environment.insert(
            "CATE_FIXTURE_CWDS".into(),
            locations.to_str().unwrap().into(),
        );
        let runtime = config
            .start_local_terminals_with_shell(shell)
            .await
            .unwrap();
        grant(&runtime.trust()).await;
        let document = runtime.document_handle().clone();
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(199), false).await;
        create_caller_panels(&mut peer, &epoch, &["worktree-shell"]).await;
        let original = session_catalog(&mut peer).await.sessions.remove(0).id;
        let old_terminal = launch_shell(&mut peer, original.clone()).await;
        timeout(Duration::from_secs(3), async {
            while !fs::read_to_string(&locations).is_ok_and(|record| !record.trim().is_empty()) {
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the original shell did not record its checkout");
        let Reply::Ok(value) = caller_terminal::<repo::Status>(&mut peer, &()).await else {
            panic!("private Git status unavailable");
        };
        let commit = repo::Status::decode_output(value).unwrap().head.unwrap();
        let Reply::Ok(value) = caller_terminal::<repo::CreateWorktree>(
            &mut peer,
            &repo::CreateWorktreeRequest {
                name: "rebound-terminal".into(),
                commit,
            },
        )
        .await
        else {
            panic!("private managed checkout creation was rejected");
        };
        let linked = repo::CreateWorktree::decode_output(value).unwrap();
        let repo::LinkedCheckout::Ready {
            path: FilePath::Utf8(path),
        } = linked.checkout
        else {
            panic!("private managed checkout not ready");
        };
        let before = document.snapshot().await.unwrap();
        let (worktree, _) = before
            .document
            .worktrees
            .iter()
            .find(|(_, record)| record.path == path)
            .unwrap();
        let worktree = worktree.clone();
        let bind = |counter, sequence, target| DocumentMutation {
            epoch: epoch.clone(),
            base_sequence: sequence,
            key: OperationKey {
                client: ClientId::new("switch-terminal-fixture").unwrap(),
                counter,
            },
            batch: Batch {
                operations: vec![Operation::SetPanelWorktree {
                    id: original.panel.clone(),
                    worktree: Some(target),
                }],
                discard: Default::default(),
            },
        };
        document
            .apply(bind(1, before.sequence, worktree.clone()))
            .await
            .unwrap();
        let changed = document.snapshot().await.unwrap();
        assert_eq!(
            changed.document.panels[&original.panel].worktree,
            Some(worktree)
        );
        let first = session_catalog(&mut peer).await.sessions.remove(0);
        assert_eq!(first.id.panel, original.panel);
        assert_ne!(first.id, original);
        assert_ne!(first.terminal, Some(old_terminal));
        let receipt = caller_terminal::<rpc::Control>(
            &mut peer,
            &rpc::TerminalCommand {
                epoch: epoch.clone(),
                sequence: 1,
                terminal: old_terminal,
                action: rpc::TerminalAction::Input {
                    bytes: b"retired".into(),
                },
            },
        )
        .await;
        let Reply::Ok(value) = receipt else {
            panic!("stale terminal input did not return an outcome");
        };
        assert_eq!(
            rpc::Control::decode_output(value).unwrap().outcome,
            rpc::TerminalOutcome::Rejected {
                reason: rpc::TerminalRejection::Gone
            }
        );
        assert!(
            document
                .apply(bind(
                    2,
                    changed.sequence,
                    WorktreeId::new("missing").unwrap()
                ))
                .await
                .is_err()
        );
        let deadline = tokio::time::Instant::now() + Duration::from_millis(650);
        let switched = loop {
            let row = session_catalog(&mut peer).await.sessions.remove(0);
            if row.state == rpc::SessionState::Running || tokio::time::Instant::now() >= deadline {
                break row;
            }
            sleep(Duration::from_millis(20)).await;
        };
        let started_automatically = switched.state == rpc::SessionState::Running;
        if !started_automatically {
            assert_eq!(switched.state, rpc::SessionState::Idle);
            let fresh = launch_shell(&mut peer, switched.id).await;
            assert_ne!(fresh, old_terminal);
        }
        timeout(Duration::from_secs(4), async {
            while fs::read_to_string(&locations).unwrap().lines().count() < 2 {
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("replacement shell did not publish its cwd");
        let recorded = fs::read_to_string(&locations).unwrap();
        assert_eq!(
            recorded.lines().collect::<Vec<_>>(),
            [workspace.to_str().unwrap(), path.as_str()]
        );
        drop((document, peer));
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
        if expect_automatic {
            assert!(
                started_automatically,
                "worktree binding retired the old PTY but left the replacement panel Idle until an explicit Shell request"
            );
        }
    });
}

#[test]
fn failed_native_agent_placement_can_be_compensated_by_removing_the_worktree() {
    use cate_model::AgentProvider;
    use cate_protocol::{CallerToken, external_api as api, repository_rpc as repo};
    use std::{os::unix::fs::PermissionsExt, path::Path};

    run(async {
        let (fixture, config) = config();
        let workspace = config.runtime.workspace();
        initialize_worktree_fixture_repository(workspace);
        let executable = fixture.root().join("codex");
        fs::write(&executable, "#!/bin/sh\nprintf started > agent-started\n").unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let mut runtime = config
            .start_local_terminals_with_shell(profile(fixture.root().join("home"), "/bin/sh", &[]))
            .await
            .unwrap();
        runtime
            .configure_agent_launches(BTreeMap::from([(
                AgentProvider::Codex,
                cate_engine::AgentLaunchProfile {
                    executable,
                    environment: BTreeMap::new(),
                    hook_bridge: None,
                },
            )]))
            .unwrap();
        // In use here: Auto turns its hooks on.
        fs::create_dir(config.runtime.workspace().join(".codex")).unwrap();
        grant(&runtime.trust()).await;
        let document = runtime.document_handle().clone();
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(199), false).await;
        create_caller_panels(&mut peer, &epoch, &["agent-worktree-caller"]).await;
        let caller_session = session_catalog(&mut peer).await.sessions.remove(0).id;
        let caller_marker = fixture.root().join("caller");
        let caller_pty =
            caller_wire_launch(&mut peer, caller_session.clone(), &caller_marker).await;
        let token = ready(&caller_marker.with_extension("caller")).await;
        let token = CallerToken::parse(token["token"].as_str().unwrap().into()).unwrap();
        let mut policy = cli_policy(&mut peer).await;
        policy.enabled = true;
        policy.enabled = true;
        assert!(matches!(change_cli(&mut peer, &policy).await, Reply::Ok(_)));

        let Reply::Ok(status) = caller_terminal::<repo::Status>(&mut peer, &()).await else {
            panic!("private Git status unavailable");
        };
        let commit = repo::Status::decode_output(status).unwrap().head.unwrap();
        let Reply::Ok(created) = caller_terminal::<repo::CreateWorktree>(
            &mut peer,
            &repo::CreateWorktreeRequest {
                name: "agent-fix".into(),
                commit,
            },
        )
        .await
        else {
            panic!("private managed checkout creation was rejected");
        };
        let created = repo::CreateWorktree::decode_output(created).unwrap();
        let repo::LinkedCheckout::Ready {
            path: FilePath::Utf8(path),
        } = created.checkout
        else {
            panic!("managed checkout is not ready");
        };
        let checkout = Path::new(&path);
        let before = document.snapshot().await.unwrap();
        let worktree = before
            .document
            .worktrees
            .iter()
            .find(|(_, record)| record.path == path)
            .unwrap()
            .0
            .clone();
        let mut caller = caller_peer(&config, token, false).await;

        let failed = caller_terminal::<api::StartAgent>(
            &mut caller,
            &api::AgentStartRequest {
                prompt: "Fix it".into(),
                agent_id: Some(AgentProvider::Codex),
                title: None,
                worktree_id: Some(worktree.clone()),
                canvas_panel_id: Some("absent-canvas".into()),
                terminal_panel_id: None,
                new_worktree: None,
                position: None,
            },
        )
        .await;
        assert!(matches!(failed, Reply::Error(error)
            if error.code == RpcErrorCode::InvalidRequest && error.message == "no canvas panel has that ID"));
        let after = document.snapshot().await.unwrap();
        assert_eq!(after.sequence, before.sequence);
        assert_eq!(after.document, before.document);
        let sessions = session_catalog(&mut peer).await.sessions;
        let [caller_session_after] = sessions.as_slice() else {
            panic!("failed placement must leave only the original calling terminal");
        };
        assert_eq!(caller_session_after.id, caller_session);
        assert_eq!(caller_session_after.terminal, Some(caller_pty));
        assert!(checkout.join("baseline.txt").is_file());
        assert!(!checkout.join("agent-started").exists());

        let Reply::Ok(removal) = caller_terminal::<repo::RemoveWorktree>(
            &mut peer,
            &repo::RemoveWorktreeRequest {
                registration: created.registration.clone(),
                observation: created.observation.unwrap(),
            },
        )
        .await
        else {
            panic!("native cleanup of the exact managed checkout failed");
        };
        let archive = repo::RemoveWorktree::decode_output(removal).unwrap();
        assert_eq!(archive.registration, created.registration);
        assert_eq!(archive.state, repo::WorktreeArchiveState::Recoverable);
        assert!(!checkout.exists());
        let cleaned = document.snapshot().await.unwrap();
        assert!(!cleaned.document.worktrees.contains_key(&worktree));
        assert_eq!(cleaned.document.panels, before.document.panels);

        drop((caller, document, peer));
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}
