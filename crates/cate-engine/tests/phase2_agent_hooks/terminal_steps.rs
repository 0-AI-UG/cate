use super::*;
use cate_protocol::external_api::TerminalResource;
use serde_json::{Value, json};
use std::io::Read;

#[tokio::test]
#[ignore = "spawned only inside a disposable agent fixture PTY"]
async fn terminal_step_child() {
    if !hook_fixture_child_requested() {
        return;
    }
    timeout(Duration::from_secs(12), async {
        let cwd = std::env::current_dir().unwrap();
        let (mut read, mut write) = hook_peer().await;
        let reports: Vec<Value> =
            serde_json::from_slice(&fs::read("reports.json").unwrap()).unwrap();
        for (index, payload) in reports.into_iter().enumerate() {
            if index != 0 {
                wait_for_file(Path::new("send-tool-step")).await;
            }
            call::<api::ReportAgentHook>(
                &mut read,
                &mut write,
                index as u64 + 1,
                &api::AgentHookReport {
                    payload: payload.as_object().unwrap().clone(),
                },
            )
            .await;
            fs::write(format!("agent-report-{index}"), b"").unwrap();
        }
        if Path::new("check-refusal").is_file() {
            let payload = json!({
                "hook_event_name":"PostToolUse", "session_id":"sess-1", "cwd":cwd,
                "tool_name":"Bash", "tool_input":{"command":"ls"}
            });
            let socket = std::path::PathBuf::from(std::env::var_os("CATE_SOCKET").unwrap());
            let unknown = NegotiatedConnection::connect_caller(
                connect_local(&socket).await.unwrap(),
                VersionInfo::default(),
                CallerToken::from_bytes([0; 32]),
                Instant::now() + Duration::from_secs(5),
            )
            .await
            .unwrap();
            assert_hook_is_refused(
                unknown,
                &api::AgentHookReport {
                    payload: payload.as_object().unwrap().clone(),
                },
            )
            .await;
            write
                .enqueue(&Frame::Control(Message::Request {
                    id: 8,
                    method: "api.agent.hook".into(),
                    params: json!({"payload":payload, "terminalId":"pty-unknown"}),
                }))
                .unwrap();
            write.flush().await.unwrap();
            let refusal = read.next_frame().await.unwrap();
            let Some(Frame::Control(Message::Response {
                id: 8,
                reply: Reply::Error(error),
            })) = refusal
            else {
                panic!("unexpected response to foreign terminal: {refusal:?}");
            };
            assert_eq!(error.code, RpcErrorCode::InvalidRequest);
            fs::write("unauthorized-reports-refused", b"").unwrap();
        }
        if Path::new("await-approval-input").is_file() {
            let mut buffer = [0];
            while std::io::stdin().read(&mut buffer).unwrap() == 0 {
                tokio::task::yield_now().await;
            }
            assert_eq!(buffer, [b'\r']);
            fs::write("approval-return-received", b"").unwrap();
        }
        wait_for_file(Path::new("retire-agent-steps")).await;
    })
    .await
    .expect("disposable tool report fixture did not finish");
}

enum ChildAction {
    Report,
    CheckRefusal,
    AwaitApprovalReturn,
}

struct StepFixture {
    _fixture: TestRun,
    workspace: std::path::PathBuf,
    peer: ActivityPeer,
    target: TerminalResource,
    shutdown: tokio::sync::oneshot::Sender<()>,
    serving: tokio::task::JoinHandle<()>,
}

impl StepFixture {
    async fn start(
        provider: AgentProvider,
        reports: impl FnOnce(&Path) -> Vec<Value>,
        child_action: ChildAction,
    ) -> Self {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let workspace = root.join("p");
        let home = root.join("home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        fs::write(
            workspace.join("reports.json"),
            serde_json::to_vec(&reports(&workspace)).unwrap(),
        )
        .unwrap();
        let action_marker = match child_action {
            ChildAction::Report => None,
            ChildAction::CheckRefusal => Some("check-refusal"),
            ChildAction::AwaitApprovalReturn => Some("await-approval-input"),
        };
        if let Some(marker) = action_marker {
            fs::write(workspace.join(marker), b"").unwrap();
        }
        let transcript_root = root.join("provider");
        fs::create_dir_all(transcript_root.join("sessions")).unwrap();
        fs::create_dir_all(transcript_root.join("projects")).unwrap();
        let (transcript_variable, transcript_path) = match provider {
            AgentProvider::Codex => ("CODEX_HOME", transcript_root),
            AgentProvider::ClaudeCode => ("CLAUDE_CONFIG_DIR", transcript_root),
            AgentProvider::Cursor => ("CURSOR_DATA_DIR", transcript_root),
            AgentProvider::Grok => ("GROK_HOME", transcript_root),
            AgentProvider::Kiro => ("KIRO_HOME", transcript_root),
            AgentProvider::OpenCode => ("OPENCODE_DB", transcript_root.join("opencode.db")),
            AgentProvider::Pi => ("PI_CODING_AGENT_DIR", transcript_root),
        };
        let executable = root.join(provider.definition().executable);
        script(
            &executable,
            r#"
stty -icanon -isig -echo -icrnl -inlcr min 0 time 2 || exit 1
CATE_TEST_PTY_CHILD=1 exec "$CATE_AGENT_FIXTURE" --ignored --exact terminal_steps::terminal_step_child --nocapture
"#,
        );
        let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
        let mut runtime = config
            .start_local_terminals_with_shell(shell(home))
            .await
            .unwrap();
        runtime
            .configure_agent_launches(BTreeMap::from([(
                provider,
                AgentLaunchProfile {
                    executable,
                    environment: BTreeMap::from([
                        (
                            "CATE_AGENT_FIXTURE".into(),
                            std::env::current_exe().unwrap().to_str().unwrap().into(),
                        ),
                        (
                            transcript_variable.into(),
                            transcript_path.to_str().unwrap().into(),
                        ),
                    ]),
                    hook_bridge: None,
                },
            )]))
            .unwrap();
        let trust = runtime.trust();
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let panel_id = PanelId::new("agent-tool-steps").unwrap();
        add_terminal(runtime.document_handle(), &panel_id, 1, None).await;
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(async move {
            runtime
                .serve(async {
                    let _ = stopped.await;
                })
                .await
                .unwrap();
        });
        let (mut read, mut write) = owner_peer(&config).await;
        let target = launch_terminal(&mut read, &mut write, 1, &panel_id, provider).await;
        wait_for_file(&workspace.join("agent-report-0")).await;
        let peer = ActivityPeer {
            read,
            write,
            next_request: 3,
        };
        Self {
            _fixture: fixture,
            workspace,
            peer,
            target,
            shutdown,
            serving,
        }
    }

    async fn update(&mut self, feed: &mut cate_client::AgentConversationFeed) {
        let reply = self
            .peer
            .request::<agent::PollConversation>(&feed.request())
            .await;
        feed.apply(reply).unwrap();
    }

    async fn status(&mut self, provider: AgentProvider) -> cate_model::AgentStatus {
        let activity = self.peer.request::<agent::Activity>(&()).await;
        let [entry] = activity.entries.as_slice() else {
            panic!("{provider:?}: expected activity for one agent");
        };
        assert_eq!(entry.session, self.target.session);
        assert_eq!(entry.terminal, self.target.terminal);
        assert_eq!(entry.provider, provider);
        entry.status
    }

    async fn retire(self) {
        fs::write(self.workspace.join("retire-agent-steps"), b"").unwrap();
        drop(self.peer);
        self.shutdown.send(()).unwrap();
        self.serving.await.unwrap();
    }
}

fn claude_prompt() -> Value {
    json!({"hook_event_name":"UserPromptSubmit", "session_id":"sess-1", "prompt":"Tool step"})
}

#[tokio::test]
async fn failed_claude_and_kiro_tool_reports_remain_visible_without_recording_edits() {
    timeout(Duration::from_secs(20), async {
        let failures = [
            (AgentProvider::ClaudeCode, claude_prompt(), json!({
                "hook_event_name":"PostToolUseFailure", "session_id":"sess-1",
                "tool_use_id":"e", "tool_name":"Write",
                "tool_input":{"file_path":"failed.txt", "content":"after\n"},
                "tool_response":{"type":"create"}, "error":"denied by the file system",
            })),
            (AgentProvider::Kiro, json!({
                "hook_event_name":"UserPromptSubmit", "session_id":"sess-1", "prompt":"Tool step"
            }), json!({
                "hook_event_name":"PostToolUse", "session_id":"sess-1",
                "tool_use_id":"e", "tool_name":"fs_write",
                "tool_input":{"path":"failed.txt","text":"after\n"},
                "tool_response":{"is_error":true},
            })),
        ];
        for (provider, prompt, failure) in failures {
            let mut run = StepFixture::start(provider, |_| vec![prompt, failure], ChildAction::Report).await;
            let mut feed = cate_client::AgentConversationFeed::new(run.target.clone());
            run.update(&mut feed).await;
            assert!(feed.snapshot().unwrap().steps.is_empty());
            fs::write(run.workspace.join("send-tool-step"), b"").unwrap();
            run.update(&mut feed).await;
            let [step] = feed.snapshot().unwrap().steps.as_slice() else {
                panic!("{provider:?}: expected one failed tool step");
            };
            assert_eq!(step.subject.as_deref(), Some("failed.txt"));
            assert!(step.failed);
            let history = run.peer.request::<agent::EditHistory>(&agent::EditHistoryRequest {
                checkout: None,
                source: Some(run.target.session.clone()), before: None, limit: 1,
            }).await;
            assert!(history.records.is_empty());
            run.retire().await;
        }
    }).await.expect("private Claude/Kiro failed edit deadline");
}

#[tokio::test]
async fn the_owned_claude_conversation_feed_receives_and_names_live_tool_steps() {
    timeout(Duration::from_secs(15), async {
        let shell = json!({
            "hook_event_name":"PostToolUse", "session_id":"sess-1", "tool_use_id":"b",
            "tool_name":"Bash", "tool_input":{"command":"npm test", "description":"Run it"},
            "tool_response":{"stdout":"", "stderr":""},
        });
        let mut run = StepFixture::start(
            AgentProvider::ClaudeCode,
            |_| vec![claude_prompt(), shell],
            ChildAction::Report,
        )
        .await;
        let mut feed = cate_client::AgentConversationFeed::new(run.target.clone());
        run.update(&mut feed).await;
        assert!(feed.snapshot().unwrap().steps.is_empty());
        fs::write(run.workspace.join("send-tool-step"), b"").unwrap();
        run.update(&mut feed).await;
        let [step] = feed.snapshot().unwrap().steps.as_slice() else {
            panic!("the owned panel must receive one completed tool step");
        };
        assert_eq!(step.tool, "Bash");
        assert_eq!(step.subject.as_deref(), Some("npm test"));
        assert!(!step.failed);
        run.retire().await;
    })
    .await
    .expect("owned Claude conversation step deadline");
}

#[tokio::test]
async fn hook_tool_steps_require_an_admitted_caller_and_cannot_target_another_terminal() {
    timeout(Duration::from_secs(15), async {
        let mut run = StepFixture::start(
            AgentProvider::ClaudeCode,
            |_| vec![claude_prompt()],
            ChildAction::CheckRefusal,
        )
        .await;
        wait_for_file(&run.workspace.join("unauthorized-reports-refused")).await;
        let mut feed = cate_client::AgentConversationFeed::new(run.target.clone());
        run.update(&mut feed).await;
        assert!(feed.snapshot().unwrap().steps.is_empty());
        run.retire().await;
    })
    .await
    .expect("private foreign terminal and caller refusal deadline");
}

fn tool_reports(provider: AgentProvider, workspace: &Path) -> Vec<Value> {
    let canonical = workspace.join("src/created.txt");
    let path = canonical.to_str().unwrap();
    let command = "npm test -- --run\nsecond line";
    let (edit, command) = match provider {
        AgentProvider::ClaudeCode => (
            json!({"hook_event_name":"PostToolUse", "session_id":"s", "tool_use_id":"e", "tool_name":"Write",
                "tool_input":{"file_path":path, "content":"after\n"}, "tool_response":{"type":"create"}}),
            json!({"hook_event_name":"PostToolUse", "session_id":"s", "tool_use_id":"b", "tool_name":"Bash",
                "tool_input":{"command":command, "description":"Run it"}, "tool_response":{"stdout":"","stderr":""}}),
        ),
        AgentProvider::Codex => (
            json!({"hook_event_name":"PostToolUse", "session_id":"s", "turn_id":"t", "tool_use_id":"e", "tool_name":"apply_patch",
                "tool_input":{"command":format!("*** Begin Patch\n*** Add File: {path}\n+after\n*** End Patch")}, "tool_response":"Success."}),
            json!({"hook_event_name":"PostToolUse", "session_id":"s", "turn_id":"t", "tool_use_id":"b", "tool_name":"Bash",
                "tool_input":{"command":command}, "tool_response":""}),
        ),
        AgentProvider::Cursor => (
            json!({"hook_event_name":"afterFileEdit", "conversation_id":"s", "file_path":path,
                "edits":[{"old_string":"", "new_string":"after\n"}]}),
            json!({"hook_event_name":"postToolUse", "conversation_id":"s", "tool_use_id":"b", "tool_name":"Shell",
                "tool_input":{"command":command}, "tool_output":"{\"exitCode\":0}"}),
        ),
        AgentProvider::Grok => (
            json!({"hookEventName":"post_tool_use", "sessionId":"s", "toolUseId":"e", "toolName":"write",
                "toolInput":{"file_path":path, "content":"after\n"}, "toolResponse":{}}),
            json!({"hookEventName":"post_tool_use", "sessionId":"s", "toolUseId":"b", "toolName":"run_terminal_command",
                "toolInput":{"command":command, "description":"Run it"}, "toolResponse":{}}),
        ),
        AgentProvider::Kiro => (
            json!({"hook_event_name":"PostToolUse", "session_id":"s", "tool_use_id":"e", "tool_name":"fs_write",
                "tool_input":{"path":path, "text":"after\n"}, "tool_response":{}}),
            json!({"hook_event_name":"PostToolUse", "session_id":"s", "tool_use_id":"b", "tool_name":"execute_bash",
                "tool_input":{"command":command}, "tool_response":{}}),
        ),
        AgentProvider::Pi => (
            json!({"type":"tool_execution_end", "sessionId":"s", "toolCallId":"e", "toolName":"write",
                "input":{"path":path, "content":"after\n"}, "result":{}}),
            json!({"type":"tool_execution_end", "sessionId":"s", "toolCallId":"b", "toolName":"bash",
                "input":{"command":command}, "result":{}}),
        ),
        AgentProvider::OpenCode => (
            json!({"type":"message.part.updated", "sessionID":"ses_steps",
                "part":{"type":"tool", "tool":"write", "callID":"e", "state":{"status":"completed",
                    "input":{"filePath":path, "content":"after\n"}, "metadata":{}}}}),
            json!({"type":"message.part.updated", "sessionID":"ses_steps",
                "part":{"type":"tool", "tool":"bash", "callID":"b", "state":{"status":"completed",
                    "input":{"command":command, "description":"Run it"}, "metadata":{}}}}),
        ),
    };
    if provider == AgentProvider::OpenCode {
        vec![
            json!({"type":"session.created", "sessionID":"ses_steps"}),
            edit,
            command,
        ]
    } else {
        vec![edit, command]
    }
}

async fn assert_edit_and_command_step_names(provider: AgentProvider) {
    let mut run = StepFixture::start(
        provider,
        |workspace| tool_reports(provider, workspace),
        ChildAction::Report,
    )
    .await;
    fs::write(run.workspace.join("send-tool-step"), b"").unwrap();
    let last_report = if provider == AgentProvider::OpenCode {
        "agent-report-2"
    } else {
        "agent-report-1"
    };
    wait_for_file(&run.workspace.join(last_report)).await;
    let mut feed = cate_client::AgentConversationFeed::new(run.target.clone());
    run.update(&mut feed).await;
    let steps = &feed.snapshot().unwrap().steps;
    let [edit, command] = steps.as_slice() else {
        panic!("{provider:?}: expected both reports as tool steps, got {steps:?}");
    };
    for step in steps {
        assert!(!step.tool.is_empty());
        assert!(
            step.at.parse::<jiff::Timestamp>().is_ok(),
            "invalid step timestamp: {step:?}"
        );
    }
    assert_eq!(
        command.subject.as_deref(),
        Some("npm test -- --run"),
        "{provider:?}"
    );
    let edit_name = edit.subject.clone();
    run.retire().await;
    assert_eq!(
        edit_name.as_deref(),
        Some("src/created.txt"),
        "{provider:?}: tool step should name the file edited"
    );
}

#[tokio::test]
async fn six_owned_providers_name_completed_edits_and_first_command_lines_as_panel_steps() {
    timeout(Duration::from_secs(30), async {
        for provider in [
            AgentProvider::ClaudeCode,
            AgentProvider::Cursor,
            AgentProvider::Grok,
            AgentProvider::Kiro,
            AgentProvider::Pi,
            AgentProvider::OpenCode,
        ] {
            assert_edit_and_command_step_names(provider).await;
        }
    })
    .await
    .expect("private provider step names deadline");
}

#[tokio::test]
async fn codex_apply_patch_and_command_steps_display_the_edited_path_and_first_command_line() {
    timeout(
        Duration::from_secs(15),
        assert_edit_and_command_step_names(AgentProvider::Codex),
    )
    .await
    .expect("private Codex step names deadline");
}

#[tokio::test]
#[ignore = "gap: exited-pty-persists-in-live-agent-activity"]
async fn natural_exit_reports_the_panel_code_and_removes_live_agent_activity() {
    timeout(Duration::from_secs(15), async {
        let mut run = StepFixture::start(
            AgentProvider::ClaudeCode,
            |_| vec![claude_prompt()],
            ChildAction::Report,
        )
        .await;
        let before = run.peer.request::<agent::Activity>(&()).await;
        let [activity] = before.entries.as_slice() else {
            panic!("running agent should publish one activity row");
        };
        assert_eq!(activity.session, run.target.session);
        assert_eq!(activity.terminal, run.target.terminal);

        fs::write(run.workspace.join("retire-agent-steps"), b"").unwrap();
        loop {
            let catalog = run.peer.request::<terminal::Sessions>(&()).await;
            let info = catalog
                .sessions
                .iter()
                .find(|row| row.id == run.target.session)
                .unwrap();
            if info.state == terminal::SessionState::Exited {
                break;
            }
            sleep(Duration::from_millis(20)).await;
        }
        let terminal = run
            .peer
            .request::<terminal::List>(&())
            .await
            .terminals
            .into_iter()
            .find(|row| row.cursor.terminal == run.target.terminal)
            .unwrap();
        assert_eq!(terminal.exit.unwrap().code, Some(0));
        let after = run.peer.request::<agent::Activity>(&()).await;
        let remaining = after
            .entries
            .iter()
            .find(|row| row.session == run.target.session);
        let remaining_status = remaining.map(|row| row.status);
        run.retire().await;
        assert_eq!(
            remaining_status, None,
            "the joined exit should remove the panel's live agent activity"
        );
    })
    .await
    .expect("natural agent terminal exit deadline");
}

#[tokio::test]
async fn each_native_provider_keeps_its_active_turn_running_after_terminal_return() {
    use cate_model::AgentStatus::{AwaitingApproval, Running};
    timeout(Duration::from_secs(30), async {
        let cases = [
            (
                AgentProvider::Codex,
                json!({"hook_event_name":"UserPromptSubmit"}),
                Some(json!({"hook_event_name":"PermissionRequest"})),
                Running,
            ),
            (
                AgentProvider::ClaudeCode,
                json!({"hook_event_name":"UserPromptSubmit"}),
                Some(json!({"hook_event_name":"PermissionRequest"})),
                Running,
            ),
            (
                AgentProvider::Grok,
                json!({"hookEventName":"user_prompt_submit"}),
                Some(
                    json!({"hookEventName":"notification", "notificationType":"permission_prompt"}),
                ),
                AwaitingApproval,
            ),
            (
                AgentProvider::OpenCode,
                json!({"type":"session.status", "status":{"type":"busy"}}),
                Some(json!({"type":"permission.asked"})),
                AwaitingApproval,
            ),
            (
                AgentProvider::Pi,
                json!({"type":"before_agent_start"}),
                Some(json!({"type":"ui_prompt_start", "title":"Allow command?"})),
                AwaitingApproval,
            ),
            (
                AgentProvider::Cursor,
                json!({"hook_event_name":"beforeSubmitPrompt"}),
                None,
                Running,
            ),
            (
                AgentProvider::Kiro,
                json!({"hook_event_name":"UserPromptSubmit"}),
                None,
                Running,
            ),
        ];
        for (provider, start, wait, before_return) in cases {
            let needs_wait = wait.is_some();
            let reports = std::iter::once(start)
                .chain(wait)
                .map(|mut payload| {
                    for field in ["session_id", "sessionId", "sessionID"] {
                        payload[field] = json!("ses_approval");
                    }
                    payload
                })
                .collect();
            let mut run =
                StepFixture::start(provider, |_| reports, ChildAction::AwaitApprovalReturn).await;
            assert_eq!(run.status(provider).await, Running, "{provider:?}");

            fs::write(run.workspace.join("send-tool-step"), b"").unwrap();
            if needs_wait {
                wait_for_file(&run.workspace.join("agent-report-1")).await;
            }
            assert_eq!(run.status(provider).await, before_return, "{provider:?}");
            let command = run
                .peer
                .request::<terminal::Control>(&terminal::TerminalCommand {
                    epoch: run.target.session.epoch.clone(),
                    sequence: 1,
                    terminal: run.target.terminal,
                    action: terminal::TerminalAction::Input { bytes: vec![b'\r'] },
                })
                .await;
            assert_eq!(
                command.outcome,
                terminal::TerminalOutcome::Input { accepted: 1 }
            );
            wait_for_file(&run.workspace.join("approval-return-received")).await;
            timeout(Duration::from_secs(2), async {
                while run.status(provider).await != Running {
                    sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .unwrap_or_else(|_| panic!("{provider:?}: Return did not publish Running"));
            sleep(Duration::from_millis(150)).await;
            assert_eq!(run.status(provider).await, Running, "{provider:?}");
            run.retire().await;
        }
    })
    .await
    .expect("owned provider permission order deadline");
}
