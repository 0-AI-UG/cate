use super::{
    ScreenPeer, caller_terminal, config, create_caller_panels, grant, ready, run, session_catalog,
    terminal_catalog, terminal_command, terminal_options, transcript_fixture_peer,
};
use cate_engine::AgentLaunchProfile;
use cate_model::{AgentProvider, AgentStatus};
use cate_protocol::{
    Reply, RpcMethod, agent_rpc as agent, external_api as api, terminal_rpc as terminal,
};
use serde_json::json;
use std::{collections::BTreeMap, fs, os::unix::fs::PermissionsExt, path::Path, time::Duration};
use tokio::{sync::oneshot, time::timeout};

async fn rpc<M: RpcMethod>(peer: &mut ScreenPeer, input: &M::Params) -> M::Output {
    let reply = caller_terminal::<M>(peer, input).await;
    let Reply::Ok(value) = reply else {
        panic!("approval fixture RPC {} failed: {reply:?}", M::SPEC.name);
    };
    M::decode_output(value).unwrap()
}

#[test]
#[ignore = "spawned inside the owned private approval PTY"]
fn report_turn_waiting_for_approval() {
    run(async {
        let mut peer = transcript_fixture_peer().await;
        let cwd = std::env::current_dir().unwrap();
        for (name, extra) in [
            ("SessionStart", json!({})),
            ("UserPromptSubmit", json!({})),
            (
                "Notification",
                json!({"notification_type":"permission_prompt","message":"Allow Bash?"}),
            ),
        ] {
            let mut payload =
                json!({"hook_event_name":name,"session_id":"approval-session","cwd":cwd});
            payload
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            rpc::<api::ReportAgentHook>(
                &mut peer,
                &api::AgentHookReport {
                    provider: None,
                    payload: payload.as_object().unwrap().clone(),
                },
            )
            .await;
        }
        fs::write("approval-waiting", b"true").unwrap();
        ready(Path::new("approval-close")).await;
    });
}

/// Claude Code hooks no approval reply, so the Enter that answers its
/// permission prompt through the terminal input path resumes the turn.
#[test]
fn enter_written_to_the_agent_pty_resumes_a_turn_waiting_for_approval() {
    run(async {
        let (fixture, config) = config();
        let workspace = config.runtime.workspace();
        let executable = fixture.root().join("claude");
        // The fixture keeps the PTY open while it reads nothing from it.
        fs::write(&executable, b"#!/bin/sh\nexec \"$CATE_AGENT_FIXTURE\" --ignored --exact approval_input::report_turn_waiting_for_approval --nocapture\n").unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let mut runtime = config.start_local_terminals().await.unwrap();
        grant(&runtime.trust()).await;
        runtime
            .configure_agent_launches(BTreeMap::from([(
                AgentProvider::ClaudeCode,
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
        let mut peer = ScreenPeer::open(&config, Some(176), false).await;
        create_caller_panels(&mut peer, &epoch, &["approval-input"]).await;
        let session = session_catalog(&mut peer).await.sessions.remove(0).id;
        let launched = rpc::<terminal::LaunchAgent>(
            &mut peer,
            &terminal::AgentLaunchRequest {
                provider: AgentProvider::ClaudeCode,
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
            },
        )
        .await;
        let terminal::LaunchOutcome::Started { terminal } = launched.outcome else {
            panic!("approval PTY did not start");
        };
        timeout(
            Duration::from_secs(3),
            ready(&workspace.join("approval-waiting")),
        )
        .await
        .expect("private agent child did not report the permission wait");
        assert_eq!(
            rpc::<agent::Activity>(&mut peer, &()).await.entries[0].status,
            AgentStatus::AwaitingApproval
        );

        let mut command = terminal::TerminalCommand {
            epoch: terminal_catalog(&mut peer).await.epoch,
            sequence: 1,
            terminal,
            action: terminal::TerminalAction::Input {
                bytes: b"y".to_vec(),
            },
        };
        // Input without Enter does not answer the prompt, even after the
        // runtime's next activity publication.
        assert!(matches!(
            terminal_command(&mut peer, &command).await,
            Reply::Ok(_)
        ));
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(
            rpc::<agent::Activity>(&mut peer, &()).await.entries[0].status,
            AgentStatus::AwaitingApproval
        );
        command.sequence = 2;
        command.action = terminal::TerminalAction::Input {
            bytes: b"\r".to_vec(),
        };
        assert!(matches!(
            terminal_command(&mut peer, &command).await,
            Reply::Ok(_)
        ));
        // Activity is published by the process driver after the write.
        let resumed = timeout(Duration::from_secs(3), async {
            loop {
                let activity = rpc::<agent::Activity>(&mut peer, &()).await;
                if activity.entries[0].status != AgentStatus::AwaitingApproval {
                    break activity;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("Enter did not resume the turn waiting for approval");
        assert_eq!(resumed.entries[0].status, AgentStatus::Running);
        assert!(resumed.turn_completions.is_empty());

        fs::write(workspace.join("approval-close"), b"true").unwrap();
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}
