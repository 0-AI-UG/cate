//! Tool calls an agent's hooks report become the chat's steps.
use super::{
    CODEX_TITLE_SESSION, ScreenPeer, caller_terminal, config, create_caller_panels, grant, ready,
    receive_conversation_update, run, session_catalog, terminal_options, transcript_fixture_peer,
};
use cate_engine::AgentLaunchProfile;
use cate_model::AgentProvider;
use cate_protocol::{Reply, RpcMethod, agent_rpc as agent, external_api as api, terminal_rpc};
use serde_json::json;
use std::{collections::BTreeMap, fs, os::unix::fs::PermissionsExt, path::Path, time::Duration};
use tokio::time::timeout;

async fn report(peer: &mut ScreenPeer, payload: serde_json::Value) {
    assert!(matches!(
        caller_terminal::<api::ReportAgentHook>(
            peer,
            &api::AgentHookReport {
                provider: None,
                payload: payload.as_object().unwrap().clone(),
            }
        )
        .await,
        Reply::Ok(_)
    ));
}

#[test]
#[ignore = "spawned inside the owned private Codex step PTY"]
fn codex_step_fixture() {
    run(async {
        let mut peer = transcript_fixture_peer().await;
        ready(Path::new("steps-open")).await;
        let session = CODEX_TITLE_SESSION;
        report(
            &mut peer,
            json!({"hook_event_name":"SessionStart","session_id":session}),
        )
        .await;
        report(
            &mut peer,
            json!({"hook_event_name":"UserPromptSubmit","session_id":session,"prompt":"Run tests"}),
        )
        .await;
        report(
            &mut peer,
            json!({"hook_event_name":"PostToolUse","session_id":session,"tool_name":"shell",
                   "tool_use_id":"call-1","tool_input":{"command":["cargo","test"]}}),
        )
        .await;
        fs::write("steps-reported", b"true").unwrap();
        ready(Path::new("steps-close")).await;
    });
}

/// Launch `provider` as a fake CLI that runs `fixture`, and return the
/// steps the chat shows once the fixture has reported its hooks.
fn steps_of_fake_cli(
    provider: AgentProvider,
    fixture_test: &str,
    home_variable: &str,
    home_store: &str,
) -> Vec<cate_model::AgentStep> {
    let mut reported = Vec::new();
    run(async {
        let (fixture, config) = config();
        let workspace = config.runtime.workspace().to_owned();
        let executable = fixture.root().join(provider.as_str());
        fs::write(
            &executable,
            format!(
                "#!/bin/sh\nexec \"$CATE_AGENT_FIXTURE\" --ignored --exact agent_steps::{fixture_test} --nocapture\n"
            ),
        )
        .unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let home = fixture
            .root()
            .join(format!("{}-steps-home", provider.as_str()));
        fs::create_dir_all(home.join(home_store)).unwrap();
        let mut runtime = config.start_local_terminals().await.unwrap();
        grant(&runtime.trust()).await;
        let epoch = runtime.endpoint().epoch().clone();
        runtime
            .configure_agent_launches(BTreeMap::from([(
                provider,
                AgentLaunchProfile {
                    executable,
                    environment: BTreeMap::from([
                        (home_variable.into(), home.to_str().unwrap().into()),
                        (
                            "CATE_AGENT_FIXTURE".into(),
                            std::env::current_exe().unwrap().to_str().unwrap().into(),
                        ),
                    ]),
                    hook_bridge: None,
                },
            )]))
            .unwrap();
        let (shutdown, stopping) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopping.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(233), false).await;
        create_caller_panels(&mut peer, &epoch, &["steps"]).await;
        let session = session_catalog(&mut peer).await.sessions.remove(0).id;
        let launch = terminal_rpc::AgentLaunchRequest {
            provider,
            setup: None,
            prompt: None,
            terminal: terminal_rpc::ShellLaunchRequest {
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
        let Reply::Ok(value) =
            caller_terminal::<terminal_rpc::LaunchAgent>(&mut peer, &launch).await
        else {
            panic!("{provider:?} step fixture launch refused");
        };
        let terminal_rpc::LaunchOutcome::Started { terminal } =
            terminal_rpc::LaunchAgent::decode_output(value)
                .unwrap()
                .outcome
        else {
            panic!("{provider:?} step fixture did not start");
        };
        let target = api::TerminalResource { session, terminal };
        let mut feed = cate_client::AgentConversationFeed::new(target);
        let pending = peer.send::<agent::PollConversation>(&feed.request()).await;
        feed.apply(receive_conversation_update(&mut peer, pending).await)
            .unwrap();
        assert!(feed.steps().is_empty());
        assert!(feed.snapshot().unwrap().steps_since.is_some());

        fs::write(workspace.join("steps-open"), b"true").unwrap();
        timeout(
            Duration::from_secs(5),
            ready(&workspace.join("steps-reported")),
        )
        .await
        .unwrap();
        timeout(Duration::from_secs(5), async {
            while feed.steps().is_empty() {
                let pending = peer.send::<agent::PollConversation>(&feed.request()).await;
                feed.apply(receive_conversation_update(&mut peer, pending).await)
                    .unwrap();
            }
        })
        .await
        .unwrap();
        let steps = feed.steps().to_vec();
        fs::write(workspace.join("steps-close"), b"true").unwrap();
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
        reported = steps;
    });
    reported
}

#[test]
fn codex_tool_hooks_become_conversation_steps() {
    let steps = steps_of_fake_cli(
        AgentProvider::Codex,
        "codex_step_fixture",
        "CODEX_HOME",
        "sessions",
    );
    assert_eq!(steps.len(), 1);
    assert_eq!(steps[0].tool, "Bash");
    assert_eq!(steps[0].subject.as_deref(), Some("cargo test"));
    assert!(steps[0].at.ends_with('Z'));
}

#[test]
#[ignore = "spawned inside the owned private OpenCode step PTY"]
fn opencode_step_fixture() {
    run(async {
        let mut peer = transcript_fixture_peer().await;
        ready(Path::new("steps-open")).await;
        let session = "ses_steps1";
        report(
            &mut peer,
            json!({"type":"session.created","sessionID":session}),
        )
        .await;
        report(
            &mut peer,
            json!({"type":"session.status","sessionID":session,"status":{"type":"busy"}}),
        )
        .await;
        // The plugin forwards a completed tool part with its input cut down.
        report(
            &mut peer,
            json!({"type":"message.part.updated","sessionID":session,"part":{
                "type":"tool","tool":"grep","callID":"call-1","sessionID":session,
                "state":{"status":"completed","input":{"pattern":"fn main"}}}}),
        )
        .await;
        // Another session's tool part is not this agent's step.
        report(
            &mut peer,
            json!({"type":"message.part.updated","sessionID":"ses_other","part":{
                "type":"tool","tool":"bash","callID":"call-2","sessionID":"ses_other",
                "state":{"status":"completed","input":{"command":"ls"}}}}),
        )
        .await;
        fs::write("steps-reported", b"true").unwrap();
        ready(Path::new("steps-close")).await;
    });
}

#[test]
fn opencode_tool_parts_become_conversation_steps() {
    let steps = steps_of_fake_cli(
        AgentProvider::OpenCode,
        "opencode_step_fixture",
        "OPENCODE_DB",
        "",
    );
    assert_eq!(steps.len(), 1);
    assert_eq!(steps[0].tool, "Search");
    assert_eq!(steps[0].subject.as_deref(), Some("fn main"));
}

#[test]
#[ignore = "spawned inside the owned private Pi step PTY"]
fn pi_step_fixture() {
    run(async {
        let mut peer = transcript_fixture_peer().await;
        ready(Path::new("steps-open")).await;
        let session = "pi-steps-session";
        report(
            &mut peer,
            json!({"type":"session_start","sessionId":session}),
        )
        .await;
        report(
            &mut peer,
            json!({"type":"before_agent_start","sessionId":session,"turnId":"turn-1"}),
        )
        .await;
        report(
            &mut peer,
            json!({"type":"tool_execution_end","sessionId":session,"turnId":"turn-1",
                   "toolName":"read","input":{"path":"Cargo.toml"},"isError":false}),
        )
        .await;
        fs::write("steps-reported", b"true").unwrap();
        ready(Path::new("steps-close")).await;
    });
}

#[test]
fn pi_tool_executions_become_conversation_steps() {
    let steps = steps_of_fake_cli(
        AgentProvider::Pi,
        "pi_step_fixture",
        "PI_CODING_AGENT_DIR",
        "sessions",
    );
    assert_eq!(steps.len(), 1);
    assert_eq!(steps[0].tool, "Read");
    assert_eq!(steps[0].subject.as_deref(), Some("Cargo.toml"));
}
