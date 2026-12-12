use super::*;
use cate_engine::{AgentLaunchProfile, ShellCandidate, TerminalShellProfile};
use cate_model::{AgentProvider, AgentStatus};
use cate_protocol::{
    CallerToken, Reply, RpcErrorCode, RpcMethod, external_api as api, terminal_rpc as terminal,
};
use std::{
    io::Write,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
};

#[path = "phase2_agent_api/placement.rs"]
mod placement;

#[test]
#[ignore = "spawned only inside a disposable Codex agent API PTY"]
fn agent_api_child() {
    run(async {
        let token = std::env::var("CATE_TOKEN").unwrap();
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open("api-caller-token")
            .unwrap()
            .write_all(token.as_bytes())
            .unwrap();
        let mut caller = transcript_fixture_peer().await;
        for (marker, event) in [
            ("api-admit-session", "SessionStart"),
            ("api-begin-turn", "UserPromptSubmit"),
        ] {
            ready(Path::new(marker)).await;
            let codex_home = PathBuf::from(std::env::var_os("CODEX_HOME").unwrap());
            let payload = serde_json::json!({
                "session_id":"api-fixture-session", "hook_event_name":event,
                "transcript_path":codex_home.join("sessions/rollout-fixture-api-fixture-session.jsonl"),
            });
            assert!(matches!(
                caller_terminal::<api::ReportAgentHook>(
                    &mut caller,
                    &api::AgentHookReport {
                        payload: payload.as_object().unwrap().clone()
                    },
                )
                .await,
                Reply::Ok(_)
            ));
            fs::write(format!("{marker}-acknowledged"), b"true").unwrap();
        }
        ready(Path::new("api-retire-agent")).await;
    });
}

#[test]
fn actual_agent_api_lists_only_agents_and_distinguishes_idle_shell_from_missing_panel() {
    run(async {
        let (fixture, config) = config();
        let workspace = config.runtime.workspace();
        let executable = fixture
            .root()
            .join(AgentProvider::Codex.definition().executable);
        fs::write(
            &executable,
            b"#!/bin/sh\n[ \"${1-}\" != app-server ] || exit 1\nexec \"$CATE_AGENT_FIXTURE\" --ignored --exact phase2_agent_api::agent_api_child --nocapture\n",
        )
        .unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let codex_home = fixture.root().canonicalize().unwrap().join("codex-home");
        fs::create_dir_all(codex_home.join("sessions")).unwrap();
        fs::write(
            codex_home.join("sessions/rollout-fixture-api-fixture-session.jsonl"),
            format!(
                "{}\n{}\n",
                serde_json::json!({"type":"session_meta", "payload": {"id":"api-fixture-session", "cwd":workspace}}),
                serde_json::json!({"type":"event_msg", "payload": {"type":"user_message", "message":"hello fixture"}}),
            ),
        ).unwrap();
        let home = fixture.root().join("home");
        fs::create_dir(&home).unwrap();
        let mut runtime = config
            .start_local_terminals_with_shell(TerminalShellProfile {
                preferred: Some(ShellCandidate {
                    program: "/bin/sh".into(),
                    args: vec!["-i".into()],
                }),
                fallbacks: vec![],
                home,
                terminal_type: "xterm-256color".into(),
                environment: BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]),
            })
            .await
            .unwrap();
        runtime
            .configure_agent_launches(BTreeMap::from([(
                AgentProvider::Codex,
                AgentLaunchProfile {
                    executable,
                    environment: BTreeMap::from([
                        (
                            "CATE_AGENT_FIXTURE".into(),
                            std::env::current_exe().unwrap().to_str().unwrap().into(),
                        ),
                        ("CODEX_HOME".into(), codex_home.to_str().unwrap().into()),
                    ]),
                    hook_bridge: Some(std::env::var_os("CATE_TEST_CLI").unwrap().into()),
                },
            )]))
            .unwrap();
        grant(&runtime.trust()).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut owner = ScreenPeer::open(&config, Some(196), false).await;
        let mut policy = cli_policy(&mut owner).await;
        policy.enabled = true;
        policy.control = true;
        assert!(matches!(
            change_cli(&mut owner, &policy).await,
            Reply::Ok(_)
        ));
        create_caller_panels(&mut owner, &epoch, &["backend", "idle-shell"]).await;
        let sessions = session_catalog(&mut owner).await;
        let settings = |panel: &str| terminal::ShellLaunchRequest {
            session: sessions
                .sessions
                .iter()
                .find(|row| row.id.panel.as_str() == panel)
                .unwrap()
                .id
                .clone(),
            operation: 1,
            size: cate_protocol::terminal_screen::Size {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            },
            history_lines: 0,
            palette: terminal_options().palette,
        };
        let Reply::Ok(value) =
            caller_terminal::<terminal::Shell>(&mut owner, &settings("idle-shell")).await
        else {
            panic!("the disposable plain shell did not launch");
        };
        assert!(matches!(
            terminal::Shell::decode_output(value)
                .unwrap()
                .launch
                .outcome,
            terminal::LaunchOutcome::Started { .. }
        ));
        let Reply::Ok(value) = caller_terminal::<terminal::LaunchAgent>(
            &mut owner,
            &terminal::AgentLaunchRequest {
                provider: AgentProvider::Codex,
                prompt: None,
                terminal: settings("backend"),
                setup: None,
            },
        )
        .await
        else {
            panic!("the disposable Codex terminal did not launch");
        };
        assert!(matches!(
            terminal::LaunchAgent::decode_output(value).unwrap().outcome,
            terminal::LaunchOutcome::Started { .. }
        ));
        let token = timeout(Duration::from_secs(3), async {
            loop {
                if let Ok(value) = fs::read_to_string(workspace.join("api-caller-token"))
                    && let Some(token) = CallerToken::parse(value)
                {
                    return token;
                }
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the owned agent did not publish its local fixture credential");
        let mut caller = caller_peer(&config, token.clone(), false).await;
        let Reply::Ok(value) = caller_terminal::<api::ListAgents>(&mut caller, &()).await else {
            panic!("the authenticated agent list did not answer");
        };
        let [starting]: [api::AgentRun; 1] = api::ListAgents::decode_output(value)
            .unwrap()
            .try_into()
            .unwrap();
        assert_eq!(starting.panel_id.as_str(), "backend");
        assert_eq!(starting.state, AgentStatus::Unknown);
        assert!(!starting.can_receive_prompt);

        let read = |panel: &str| api::AgentPromptTarget {
            target_panel_id: panel.into(),
        };
        for (panel, missing) in [("backend", false), ("missing", true)] {
            let reply =
                caller_terminal::<api::ReadAgentConversation>(&mut caller, &read(panel)).await;
            let Reply::Error(error) = reply else {
                panic!("a conversation exists before admission for {panel}")
            };
            assert_eq!(error.code, RpcErrorCode::Gone);
            assert_eq!(
                error.message.contains("agent-panel-not-found"),
                missing,
                "{panel}: {error:?}"
            );
        }
        let mut waiter = caller_peer(&config, token, false).await;
        let wait_request = api::AgentWaitRequest {
            panels: vec!["backend".into()],
            timeout_ms: api::AGENT_WAIT_MIN_MS,
        };
        let ready = {
            let waiting = caller_terminal::<api::WaitForAgents>(&mut waiter, &wait_request);
            tokio::pin!(waiting);
            let premature = timeout(Duration::from_millis(100), &mut waiting).await;
            assert!(
                premature.is_err(),
                "readiness resolved before admission: {premature:?}"
            );
            fs::write(workspace.join("api-admit-session"), b"true").unwrap();
            let Reply::Ok(value) = timeout(Duration::from_secs(5), &mut waiting).await.unwrap()
            else {
                panic!("the exact admitted provider did not become ready");
            };
            api::WaitForAgents::decode_output(value).unwrap()
        };
        assert!(!ready.timed_out);
        assert_eq!(ready.agents.len(), 1);
        assert_eq!(ready.agents[0].panel_id, starting.panel_id);
        assert!(ready.agents[0].can_receive_prompt);
        let missing_request = api::AgentWaitRequest {
            panels: vec!["missing".into()],
            ..wait_request
        };
        assert!(
            matches!(caller_terminal::<api::WaitForAgents>(&mut waiter, &missing_request).await,
            Reply::Error(error) if error.code == RpcErrorCode::Gone && error.message == "agent-panel-not-found")
        );
        let Reply::Ok(value) =
            caller_terminal::<api::ReadAgentConversation>(&mut caller, &read("backend")).await
        else {
            panic!("the exact admitted transcript did not become readable");
        };
        let conversation = api::ReadAgentConversation::decode_output(value).unwrap();
        assert_eq!(conversation.provider_session, "api-fixture-session");
        assert_eq!(conversation.messages[0].text, "hello fixture");
        assert_eq!(conversation.terminal.session.panel, starting.panel_id);

        fs::write(workspace.join("api-begin-turn"), b"true").unwrap();
        super::ready(&workspace.join("api-begin-turn-acknowledged")).await;
        let Reply::Ok(value) = caller_terminal::<api::ListAgents>(&mut caller, &()).await else {
            panic!("the authenticated running agent list did not answer");
        };
        let running = api::ListAgents::decode_output(value).unwrap();
        assert_eq!(running.len(), 1);
        assert_eq!(running[0].panel_id, starting.panel_id);
        assert_eq!(running[0].agent_id, AgentProvider::Codex);
        assert_eq!(running[0].state, AgentStatus::Running);
        assert!(!running[0].can_receive_prompt);
        assert_eq!(running[0].prompts, api::AgentPromptCounts::default());
        for (panel, missing) in [("idle-shell", false), ("missing", true)] {
            let reply = caller_terminal::<api::SendAgentPrompt>(
                &mut caller,
                &api::AgentPromptSend {
                    target_panel_id: panel.into(),
                    prompt: "owned fixture prompt".into(),
                },
            )
            .await;
            let Reply::Error(error) = reply else {
                panic!("unavailable target {panel} accepted a prompt")
            };
            assert_eq!(error.code, RpcErrorCode::Gone);
            assert_eq!(
                error.message.contains("agent-panel-not-found"),
                missing,
                "{panel}: {error:?}"
            );
            assert_eq!(
                error
                    .message
                    .contains("cate agent start --panel idle-shell"),
                !missing,
                "{panel}: {error:?}"
            );
        }
        fs::write(workspace.join("api-retire-agent"), b"true").unwrap();
        drop((caller, waiter, owner));
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn native_review_rejects_the_removed_git_panel_operations() {
    use cate_model::{
        Batch, DockId, Operation, Panel, PanelId, PanelKind, PlacementTarget, WindowId,
    };
    use cate_protocol::{
        DocumentRpcResult, Message,
        agent_rpc::{EditHistory, EditHistoryRequest},
        document_rpc::Snapshot,
    };
    use cate_transport::Frame;
    use serde_json::json;

    run(async {
        let (_fixture, config) = config();
        let runtime = config.start_local_terminals().await.unwrap();
        grant(&runtime.trust()).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut owner = ScreenPeer::open(&config, Some(197), false).await;
        let Reply::Ok(snapshot) = owner.call::<Snapshot>(&()).await else {
            panic!("workspace document must be available to the owner");
        };
        let DocumentRpcResult::Value(snapshot) = Snapshot::decode_output(snapshot).unwrap() else {
            panic!("workspace document snapshot expected");
        };
        let panel = PanelId::new("read-only-review").unwrap();
        let created = panel_change(
            &mut owner,
            &epoch,
            1,
            snapshot.sequence,
            Batch {
                operations: vec![Operation::CreatePanel {
                    id: panel.clone(),
                    panel: Panel {
                        kind: PanelKind::Review,
                        title: "Native Review".into(),
                        canvas: None,
                        worktree: None,
                        fields: Default::default(),
                    },
                    target: PlacementTarget::Window {
                        window: WindowId::main(),
                        stack: DockId::new("main-stack").unwrap(),
                    },
                }],
                discard: Default::default(),
            },
        )
        .await;
        assert!(
            matches!(created, DocumentRpcResult::Value(_)),
            "fixture Review panel was not created: {created:?}"
        );

        // Native Review still admits queries for actual archived edits.
        let history = EditHistoryRequest {
            checkout: None,
            source: None,
            before: None,
            limit: 1,
        };
        let before = owner.call::<EditHistory>(&history).await;
        assert!(matches!(before, Reply::Ok(_)));
        for operation in [
            "stage",
            "unstage",
            "discard",
            "commit",
            "createPullRequest",
            "applyCommand",
            "diff",
            "images",
            "selectComparison",
            "setSpec",
            "update",
        ] {
            owner.next += 1;
            owner
                .write
                .enqueue(&Frame::Control(Message::Request {
                    id: owner.next,
                    method: "session.op".into(),
                    params: json!({"panelId": panel, "op": {"kind": operation}}),
                }))
                .unwrap();
            owner.write.flush().await.unwrap();
            let reply = owner.receive(owner.next).await;
            assert!(
                matches!(&reply, Reply::Error(error)
                if error.code == RpcErrorCode::MethodNotFound),
                "{operation} reached a native Review operation: {reply:?}"
            );
        }
        assert_eq!(owner.call::<EditHistory>(&history).await, before);
        drop(owner);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}
