use super::{
    ScreenPeer, caller_terminal, config, create_caller_panels, grant, ready, run, session_catalog,
    terminal_options, transcript_fixture_peer,
};
use cate_engine::AgentLaunchProfile;
use cate_model::{AgentProvider, AgentStatus};
use cate_protocol::file_rpc::FilePath;
use cate_protocol::{
    Reply, RpcMethod, agent_rpc as agent, external_api as api, terminal_rpc as terminal,
};
use serde_json::json;
use std::{collections::BTreeMap, fs, os::unix::fs::PermissionsExt, path::Path, time::Duration};
use tokio::{sync::oneshot, time::timeout};

#[path = "kiro_lifecycle/approved_edit.rs"]
mod approved_edit;

async fn rpc<M: RpcMethod>(peer: &mut ScreenPeer, input: &M::Params) -> M::Output {
    let reply = caller_terminal::<M>(peer, input).await;
    let Reply::Ok(value) = reply else {
        panic!("Kiro fixture RPC {} failed: {reply:?}", M::SPEC.name);
    };
    M::decode_output(value).unwrap()
}

#[test]
#[ignore = "spawned inside the owned private Kiro lifecycle PTY"]
fn report_kiro_session_end() {
    run(async {
        let mut peer = transcript_fixture_peer().await;
        let cwd = std::env::current_dir().unwrap();
        async fn report(peer: &mut ScreenPeer, cwd: &Path, name: &str, session: &str) {
            let payload = json!({"hook_event_name":name,"session_id":session,"cwd":cwd});
            rpc::<api::ReportAgentHook>(
                peer,
                &api::AgentHookReport {
                    payload: payload.as_object().unwrap().clone(),
                },
            )
            .await;
        }
        report(&mut peer, &cwd, "SessionStart", "kiro-active").await;
        report(&mut peer, &cwd, "UserPromptSubmit", "kiro-active").await;
        fs::write("kiro-running", b"true").unwrap();
        ready(Path::new("kiro-check-stop")).await;
        report(&mut peer, &cwd, "Stop", "kiro-active").await;
        fs::write("kiro-reported-stop", b"true").unwrap();
        ready(Path::new("kiro-check-late-tool")).await;
        let path = cwd.join("late-edit.txt");
        assert_eq!(fs::read_to_string(&path).unwrap(), "before\n");
        fs::write(&path, "after\n").unwrap();
        let payload = json!({
            "hook_event_name":"PostToolUse", "session_id":"kiro-active", "cwd":cwd,
            "tool_name":"str_replace", "tool_use_id":"kiro-late-tool",
            "tool_input":{"path":path,"oldStr":"before\n","newStr":"after\n"},
            "tool_response":format!("Replaced text in {}", path.display()),
        });
        rpc::<api::ReportAgentHook>(
            &mut peer,
            &api::AgentHookReport {
                payload: payload.as_object().unwrap().clone(),
            },
        )
        .await;
        report(&mut peer, &cwd, "postToolUse", "kiro-active").await;
        fs::write("kiro-reported-late-tool", b"true").unwrap();
        ready(Path::new("kiro-check-next-turn")).await;
        report(&mut peer, &cwd, "UserPromptSubmit", "kiro-active").await;
        fs::write("kiro-reported-next-turn", b"true").unwrap();
        ready(Path::new("kiro-check-foreign")).await;
        report(&mut peer, &cwd, "SessionEnd", "kiro-foreign").await;
        fs::write("kiro-reported-foreign", b"true").unwrap();
        ready(Path::new("kiro-check-end")).await;
        report(&mut peer, &cwd, "SessionEnd", "kiro-active").await;
        report(&mut peer, &cwd, "Stop", "kiro-active").await;
        report(&mut peer, &cwd, "SessionStart", "kiro-active").await;
        fs::write("kiro-reported-end", b"true").unwrap();
        ready(Path::new("kiro-check-new")).await;
        report(&mut peer, &cwd, "SessionStart", "kiro-new").await;
        fs::write("kiro-reported-new", b"true").unwrap();
        ready(Path::new("kiro-lifecycle-close")).await;
    });
}

#[test]
fn kiro_session_end_fences_queued_input_without_a_completion_receipt() {
    run(async {
        let (fixture, config) = config();
        let workspace = config.runtime.workspace();
        fs::write(workspace.join("late-edit.txt"), "before\n").unwrap();
        let executable = fixture.root().join("kiro-cli");
        fs::write(&executable, b"#!/bin/sh\nexec \"$CATE_AGENT_FIXTURE\" --ignored --exact kiro_lifecycle::report_kiro_session_end --nocapture\n").unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let mut runtime = config.start_local_terminals().await.unwrap();
        grant(&runtime.trust()).await;
        runtime
            .configure_agent_launches(BTreeMap::from([(
                AgentProvider::Kiro,
                AgentLaunchProfile {
                    executable,
                    environment: BTreeMap::from([(
                        "CATE_AGENT_FIXTURE".into(),
                        std::env::current_exe().unwrap().to_str().unwrap().into(),
                    )]),
                    hook_bridge: None,
                },
            )]))
            .unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stop) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stop.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(175), false).await;
        create_caller_panels(&mut peer, &epoch, &["kiro-lifecycle"]).await;
        let session = session_catalog(&mut peer).await.sessions.remove(0).id;
        let launched = rpc::<terminal::LaunchAgent>(
            &mut peer,
            &terminal::AgentLaunchRequest {
                provider: AgentProvider::Kiro,
                setup: None,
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
            },
        )
        .await;
        let terminal::LaunchOutcome::Started { terminal } = launched.outcome else {
            panic!("Kiro lifecycle PTY did not start");
        };
        let target = api::TerminalResource { session, terminal };
        timeout(
            Duration::from_secs(3),
            ready(&workspace.join("kiro-running")),
        )
        .await
        .expect("private Kiro child did not report the starting turn");
        let running = rpc::<agent::Activity>(&mut peer, &()).await;
        assert_eq!(running.entries[0].status, AgentStatus::Running);
        assert!(running.turn_completions.is_empty());

        async fn checkpoint(workspace: &Path, name: &str) {
            fs::write(workspace.join(format!("kiro-check-{name}")), b"true").unwrap();
            timeout(
                Duration::from_secs(3),
                ready(&workspace.join(format!("kiro-reported-{name}"))),
            )
            .await
            .unwrap_or_else(|_| panic!("private Kiro child did not report {name}"));
        }
        checkpoint(workspace, "stop").await;
        let completed = rpc::<agent::Activity>(&mut peer, &()).await;
        assert_eq!(completed.entries[0].status, AgentStatus::Idle);
        assert_eq!(
            completed.turn_completions,
            [agent::AgentTurnCompletion {
                terminal: target.clone(),
                sequence: 1,
            }]
        );
        checkpoint(workspace, "late-tool").await;
        assert_eq!(rpc::<agent::Activity>(&mut peer, &()).await, completed);
        let edits = rpc::<agent::EditHistory>(
            &mut peer,
            &agent::EditHistoryRequest {
                checkout: None,
                source: Some(target.session.clone()),
                before: None,
                limit: 8,
            },
        )
        .await;
        let [edit] = edits.records.as_slice() else {
            panic!("the late authenticated tool report did not retain one edit");
        };
        assert_eq!(edit.source, target.session);
        assert_eq!(edit.provider, AgentProvider::Kiro);
        assert_eq!(edit.conversation, "kiro-active");
        assert_eq!(
            edit.files[0].changed.path,
            FilePath::Utf8("late-edit.txt".into())
        );
        assert_eq!(
            fs::read_to_string(workspace.join("late-edit.txt")).unwrap(),
            "after\n"
        );
        checkpoint(workspace, "next-turn").await;
        let running = rpc::<agent::Activity>(&mut peer, &()).await;
        assert_eq!(running.entries[0].status, AgentStatus::Running);
        assert!(running.turn_completions.is_empty());

        let queue = rpc::<agent::TerminalPrompts>(&mut peer, &target).await;
        let queued = rpc::<agent::ChangeTerminalPrompt>(
            &mut peer,
            &agent::TerminalPromptChange {
                terminal: target.clone(),
                expected_revision: queue.revision,
                action: agent::PromptAction::Enqueue {
                    text: "preserved Kiro prompt".into(),
                },
            },
        )
        .await;
        assert_eq!(queued.prompts[0].state, agent::PromptState::Queued);

        fs::write(workspace.join("kiro-check-foreign"), b"true").unwrap();
        timeout(
            Duration::from_secs(3),
            ready(&workspace.join("kiro-reported-foreign")),
        )
        .await
        .expect("private Kiro child did not report the foreign SessionEnd");
        assert_eq!(rpc::<agent::Activity>(&mut peer, &()).await, running);

        fs::write(workspace.join("kiro-check-end"), b"true").unwrap();
        timeout(
            Duration::from_secs(3),
            ready(&workspace.join("kiro-reported-end")),
        )
        .await
        .expect("private Kiro child did not report the exact SessionEnd and replay");
        let ended = rpc::<agent::Activity>(&mut peer, &()).await;
        assert_eq!(ended.entries[0].terminal, target.terminal);
        assert_eq!(ended.entries[0].status, AgentStatus::Idle);
        assert!(ended.turn_completions.is_empty());
        assert!(
            session_catalog(&mut peer)
                .await
                .sessions
                .iter()
                .any(|session| {
                    session.id == target.session
                        && session.terminal == Some(target.terminal)
                        && session.state == terminal::SessionState::Running
                })
        );
        assert!(rpc::<agent::TerminalPrompts>(&mut peer, &target).await == queued);

        let poll = peer
            .send::<agent::PollTerminalPrompts>(&agent::TerminalPromptCursor {
                terminal: target.clone(),
                revision: queued.revision,
            })
            .await;
        assert!(
            timeout(Duration::from_millis(350), peer.receive(poll))
                .await
                .is_err()
        );
        fs::write(workspace.join("kiro-check-new"), b"true").unwrap();
        timeout(
            Duration::from_secs(3),
            ready(&workspace.join("kiro-reported-new")),
        )
        .await
        .expect("private Kiro child did not report the new SessionStart");
        let Reply::Ok(value) = timeout(Duration::from_secs(3), peer.receive(poll))
            .await
            .unwrap()
        else {
            panic!("new authenticated Kiro session did not restore prompt eligibility");
        };
        let advanced = agent::PollTerminalPrompts::decode_output(value).unwrap();
        assert!(advanced.revision > queued.revision);
        assert_eq!(advanced.prompts[0].id, queued.prompts[0].id);
        assert_ne!(advanced.prompts[0].state, agent::PromptState::Queued);
        fs::write(workspace.join("kiro-lifecycle-close"), b"true").unwrap();
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
#[ignore = "spawned inside the owned private Kiro interrupt PTY"]
fn report_kiro_interrupted_turn() {
    run(async {
        let mut peer = transcript_fixture_peer().await;
        let cwd = std::env::current_dir().unwrap();
        for name in ["SessionStart", "UserPromptSubmit"] {
            let payload = json!({"hook_event_name":name,"session_id":"kiro-held","cwd":cwd});
            rpc::<api::ReportAgentHook>(
                &mut peer,
                &api::AgentHookReport {
                    payload: payload.as_object().unwrap().clone(),
                },
            )
            .await;
        }
        fs::write("kiro-running", b"true").unwrap();
        ready(Path::new("kiro-interrupt-close")).await;
    });
}

#[test]
fn kiro_ctrl_c_ends_its_hook_proven_turn_and_advances_the_queue() {
    run(async {
        let (fixture, config) = config();
        let workspace = config.runtime.workspace();
        let executable = fixture.root().join("kiro-cli");
        // Kiro keeps running after Ctrl-C; the fixture ignores SIGINT likewise.
        fs::write(&executable, b"#!/bin/sh\ntrap '' INT\nexec \"$CATE_AGENT_FIXTURE\" --ignored --exact kiro_lifecycle::report_kiro_interrupted_turn --nocapture\n").unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let mut runtime = config.start_local_terminals().await.unwrap();
        grant(&runtime.trust()).await;
        runtime
            .configure_agent_launches(BTreeMap::from([(
                AgentProvider::Kiro,
                AgentLaunchProfile {
                    executable,
                    environment: BTreeMap::from([(
                        "CATE_AGENT_FIXTURE".into(),
                        std::env::current_exe().unwrap().to_str().unwrap().into(),
                    )]),
                    hook_bridge: None,
                },
            )]))
            .unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stop) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stop.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(175), false).await;
        create_caller_panels(&mut peer, &epoch, &["kiro-interrupt"]).await;
        let session = session_catalog(&mut peer).await.sessions.remove(0).id;
        let launched = rpc::<terminal::LaunchAgent>(
            &mut peer,
            &terminal::AgentLaunchRequest {
                provider: AgentProvider::Kiro,
                setup: None,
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
            },
        )
        .await;
        let terminal::LaunchOutcome::Started { terminal } = launched.outcome else {
            panic!("Kiro interrupt PTY did not start");
        };
        let target = api::TerminalResource { session, terminal };
        timeout(
            Duration::from_secs(3),
            ready(&workspace.join("kiro-running")),
        )
        .await
        .expect("private Kiro child did not report the starting turn");
        assert_eq!(
            rpc::<agent::Activity>(&mut peer, &()).await.entries[0].status,
            AgentStatus::Running
        );
        let queue = rpc::<agent::TerminalPrompts>(&mut peer, &target).await;
        let queued = rpc::<agent::ChangeTerminalPrompt>(
            &mut peer,
            &agent::TerminalPromptChange {
                terminal: target.clone(),
                expected_revision: queue.revision,
                action: agent::PromptAction::Enqueue {
                    text: "after the Kiro interrupt".into(),
                },
            },
        )
        .await;
        assert_eq!(queued.prompts[0].state, agent::PromptState::Queued);

        rpc::<agent::Interrupt>(&mut peer, &target).await;
        let interrupted = rpc::<agent::Activity>(&mut peer, &()).await;
        assert_eq!(interrupted.entries[0].status, AgentStatus::Idle);
        // An interrupt is not a completed turn.
        assert!(interrupted.turn_completions.is_empty());
        let advanced = timeout(Duration::from_secs(3), async {
            loop {
                let current = rpc::<agent::TerminalPrompts>(&mut peer, &target).await;
                if current.prompts[0].state != agent::PromptState::Queued {
                    break current;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the queued Kiro prompt was not typed after Ctrl-C");
        assert_eq!(advanced.prompts[0].id, queued.prompts[0].id);
        assert!(
            session_catalog(&mut peer)
                .await
                .sessions
                .iter()
                .any(|session| session.id == target.session
                    && session.state == terminal::SessionState::Running)
        );
        fs::write(workspace.join("kiro-interrupt-close"), b"true").unwrap();
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}
