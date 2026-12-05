use super::*;
use cate_client::{
    AgentNotificationActivity, NotificationEvent, NotificationGate, NotificationSettings,
};
use cate_model::AgentStatus::{self, AwaitingApproval, Idle, Running};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io::Read;

const SESSION: &str = "ses_active";
const PREVIOUS: &str = "ses_previous";

#[derive(Debug, Deserialize, Serialize)]
enum Input {
    Hook(Value),
    Return,
}

#[tokio::test]
#[ignore = "spawned only inside a disposable lifecycle fixture PTY"]
async fn lifecycle_report_child() {
    if !hook_fixture_child_requested() {
        return;
    }
    timeout(Duration::from_secs(20), async {
        let (read, write) = hook_peer().await;
        let mut peer = ActivityPeer {
            read,
            write,
            next_request: 1,
        };
        for index in 0.. {
            let path = format!("report-{index}.json");
            while !Path::new(&path).is_file() {
                if Path::new("retire-lifecycle-fixture").is_file() {
                    return;
                }
                sleep(Duration::from_millis(10)).await;
            }
            match serde_json::from_slice::<Input>(&fs::read(path).unwrap()).unwrap() {
                Input::Hook(payload) => {
                    let report = api::AgentHookReport {
                        payload: payload.as_object().unwrap().clone(),
                    };
                    peer.request::<api::ReportAgentHook>(&report).await;
                }
                Input::Return => {
                    let mut byte = [0];
                    while std::io::stdin().read(&mut byte).unwrap() == 0 {
                        tokio::task::yield_now().await;
                    }
                    assert_eq!(byte, [b'\r']);
                }
            }
            let states = peer.request::<api::ListAgents>(&()).await;
            fs::write(
                format!("states-{index}.json"),
                serde_json::to_vec(&states).unwrap(),
            )
            .unwrap();
            fs::write(format!("reported-{index}"), b"").unwrap();
        }
    })
    .await
    .expect("private provider lifecycle fixture deadline");
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Attention {
    None,
    Input,
    Permission,
}

struct Step {
    input: Input,
    status: AgentStatus,
    attention: Attention,
}

fn step(payload: Value, status: AgentStatus) -> Step {
    Step {
        input: Input::Hook(payload),
        status,
        attention: Attention::None,
    }
}

fn attention(payload: Value, status: AgentStatus, attention: Attention) -> Step {
    Step {
        input: Input::Hook(payload),
        status,
        attention,
    }
}

async fn check(provider: AgentProvider, steps: impl IntoIterator<Item = Step>) {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root().canonicalize().unwrap();
    let workspace = root.join("p");
    let home = root.join("home");
    fs::create_dir(&workspace).unwrap();
    fs::create_dir(&home).unwrap();
    let executable = root.join(provider.definition().executable);
    script(
        &executable,
        r#"
stty -icanon -isig -echo -icrnl -inlcr min 0 time 2 || exit 1
CATE_TEST_PTY_CHILD=1 exec "$CATE_AGENT_FIXTURE" --ignored --exact status_integration::lifecycle_report_child --nocapture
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
                environment: BTreeMap::from([(
                    "CATE_AGENT_FIXTURE".into(),
                    std::env::current_exe().unwrap().to_str().unwrap().into(),
                )]),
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
    let panel = PanelId::new("agent-status-integration").unwrap();
    add_terminal(runtime.document_handle(), &panel, 1, None).await;
    let (shutdown, stopped) = tokio::sync::oneshot::channel();
    let serving = tokio::spawn(runtime.serve(async {
        let _ = stopped.await;
    }));
    let (mut read, mut write) = owner_peer(&config).await;
    let terminal = launch_terminal(&mut read, &mut write, 1, &panel, provider).await;
    let mut peer = ActivityPeer {
        read,
        write,
        next_request: 3,
    };
    let before_hooks = peer.request::<agent::Activity>(&()).await;
    let [entry] = before_hooks.entries.as_slice() else {
        panic!("{provider:?}: expected an agent before its first hook: {before_hooks:?}");
    };
    assert_eq!(entry.provider, provider);
    assert_eq!(entry.session, terminal.session);
    assert_eq!(entry.terminal, terminal.terminal);
    assert_eq!(entry.status, AgentStatus::Unknown);

    let mut activity = AgentNotificationActivity::new(terminal.session.epoch.clone());
    let mut gate = NotificationGate::default();
    let mut now = Duration::ZERO;

    for (
        index,
        Step {
            input,
            status,
            attention,
        },
    ) in steps.into_iter().enumerate()
    {
        let pending = workspace.join("report.pending");
        fs::write(&pending, serde_json::to_vec(&input).unwrap()).unwrap();
        fs::rename(pending, workspace.join(format!("report-{index}.json"))).unwrap();
        if matches!(input, Input::Return) {
            let receipt = peer
                .request::<terminal::Control>(&terminal::TerminalCommand {
                    epoch: terminal.session.epoch.clone(),
                    sequence: 1,
                    terminal: terminal.terminal,
                    action: terminal::TerminalAction::Input { bytes: vec![b'\r'] },
                })
                .await;
            assert_eq!(
                receipt.outcome,
                terminal::TerminalOutcome::Input { accepted: 1 }
            );
        }
        timeout(
            Duration::from_secs(4),
            wait_for_file(&workspace.join(format!("reported-{index}"))),
        )
        .await
        .unwrap_or_else(|_| panic!("{provider:?}: fixture did not acknowledge {input:?}"));
        let states: Vec<api::AgentRun> = serde_json::from_slice(
            &fs::read(workspace.join(format!("states-{index}.json"))).unwrap(),
        )
        .unwrap();
        let [state] = states.as_slice() else {
            panic!("{provider:?}: expected one actual agent run, got {states:?}");
        };
        assert_eq!(state.panel_id, panel);
        assert_eq!(state.agent_id, provider);
        assert_eq!(state.state, status, "{provider:?}: {input:?}");
        assert_eq!(
            state.can_receive_prompt,
            status == Idle,
            "{provider:?}: {input:?}"
        );
        let snapshot = peer.request::<agent::Activity>(&()).await;
        assert_eq!(snapshot.entries[0].session, terminal.session);
        assert_eq!(snapshot.entries[0].terminal, terminal.terminal);
        assert_eq!(
            snapshot.entries[0].status, status,
            "{provider:?}: {input:?}"
        );
        let sessions = peer.request::<terminal::Sessions>(&()).await;
        activity.observe(&snapshot, &sessions, &mut gate, &(), now);
        now += Duration::from_secs(1);
        let due = gate.take_due(now, NotificationSettings::default(), false);
        match (attention, due.as_slice()) {
            (Attention::None, []) => {}
            (
                Attention::Input,
                [(_, NotificationEvent::AgentNeedsInput { panel: noticed, .. })],
            )
            | (
                Attention::Permission,
                [(_, NotificationEvent::AgentNeedsPermission { panel: noticed, .. })],
            ) => {
                assert_eq!(noticed, &panel);
            }
            _ => panic!("{provider:?}: {input:?} expected {attention:?}, got {due:?}"),
        }
    }
    fs::write(workspace.join("retire-lifecycle-fixture"), b"").unwrap();
    drop(peer);
    shutdown.send(()).unwrap();
    serving.await.unwrap().unwrap();
}

fn lifecycle(provider: AgentProvider, session: &str) -> [Value; 3] {
    match provider {
        AgentProvider::ClaudeCode | AgentProvider::Codex => [
            json!({"hook_event_name":"SessionStart","session_id":session}),
            json!({"hook_event_name":"UserPromptSubmit","session_id":session}),
            json!({"hook_event_name":"Stop","session_id":session}),
        ],
        AgentProvider::Cursor => [
            json!({"hook_event_name":"sessionStart","session_id":session}),
            json!({"hook_event_name":"beforeSubmitPrompt","session_id":session}),
            json!({"hook_event_name":"stop","session_id":session}),
        ],
        AgentProvider::Grok => [
            json!({"hookEventName":"session_start","sessionId":session}),
            json!({"hookEventName":"user_prompt_submit","sessionId":session}),
            json!({"hookEventName":"stop","sessionId":session}),
        ],
        AgentProvider::Kiro => [
            json!({"hook_event_name":"agentSpawn","session_id":session}),
            json!({"hook_event_name":"userPromptSubmit","session_id":session}),
            json!({"hook_event_name":"stop","session_id":session}),
        ],
        AgentProvider::Pi => [
            json!({"type":"session_start","sessionId":session}),
            json!({"type":"before_agent_start","sessionId":session}),
            json!({"type":"agent_settled","sessionId":session}),
        ],
        AgentProvider::OpenCode => [
            json!({"type":"session.created","sessionID":session}),
            json!({"type":"session.status","status":{"type":"busy"},"sessionID":session}),
            json!({"type":"session.status","status":{"type":"idle"},"sessionID":session}),
        ],
    }
}

fn bash(event: &str) -> Value {
    json!({"hook_event_name":event, "session_id":SESSION, "turn_id":"turn-1", "tool_name":"Bash"})
}

#[tokio::test]
async fn authenticated_provider_lifecycles_remain_stable_for_two_consecutive_turns() {
    timeout(Duration::from_secs(30), async {
        for provider in AgentProvider::ALL {
            let [initial, start, end] = lifecycle(provider, SESSION);
            check(
                provider,
                [
                    step(initial, Idle),
                    step(start.clone(), Running),
                    attention(end.clone(), Idle, Attention::Input),
                    step(start, Running),
                    attention(end, Idle, Attention::Input),
                ],
            )
            .await;
        }
    })
    .await
    .expect("registered provider lifecycle deadline");
}

#[tokio::test]
async fn a_deferred_codex_session_start_preserves_the_active_first_turn() {
    let [session_start, turn_start, _] = lifecycle(AgentProvider::Codex, SESSION);
    check(
        AgentProvider::Codex,
        [step(turn_start, Running), step(session_start, Running)],
    )
    .await;
}

async fn check_bash_approval(provider: AgentProvider) {
    check(
        provider,
        [
            step(bash("UserPromptSubmit"), Running),
            step(bash("PermissionRequest"), Running),
            step(bash("PreToolUse"), Running),
        ],
    )
    .await;
}

#[tokio::test]
async fn codex_approved_bash_remains_running_after_pre_tool_use() {
    check_bash_approval(AgentProvider::Codex).await;
}

#[tokio::test]
async fn claude_approved_bash_remains_running_after_pre_tool_use() {
    check_bash_approval(AgentProvider::ClaudeCode).await;
}

#[tokio::test]
async fn ambiguous_bash_permission_checks_stay_silent_until_the_turn_boundary() {
    for provider in [AgentProvider::Codex, AgentProvider::ClaudeCode] {
        check(
            provider,
            [
                step(bash("UserPromptSubmit"), Running),
                step(bash("PermissionRequest"), Running),
                step(bash("PermissionRequest"), Running),
                step(bash("PermissionRequest"), Running),
                attention(bash("Stop"), Idle, Attention::Input),
            ],
        )
        .await;
    }
}

#[tokio::test]
async fn claude_only_notifies_once_a_permission_check_escalates_to_a_human() {
    let notice = json!({"hook_event_name":"Notification", "notification_type":"permission_prompt",
        "session_id":SESSION, "turn_id":"turn-1"});
    check(
        AgentProvider::ClaudeCode,
        [
            step(bash("UserPromptSubmit"), Running),
            step(bash("PermissionRequest"), Running),
            attention(notice, AwaitingApproval, Attention::Permission),
        ],
    )
    .await;
}

#[tokio::test]
async fn claude_denied_permission_and_failed_tool_reports_resume_silently() {
    for event in ["PostToolUseFailure", "PermissionDenied"] {
        check(
            AgentProvider::ClaudeCode,
            [
                step(bash("PermissionRequest"), Running),
                step(bash(event), Running),
            ],
        )
        .await;
    }
}

#[tokio::test]
async fn codex_and_claude_subagent_hooks_cannot_change_parent_readiness() {
    for provider in [AgentProvider::Codex, AgentProvider::ClaudeCode] {
        let mut steps = vec![step(bash("UserPromptSubmit"), Running)];
        for event in ["SessionStart", "PermissionRequest", "Stop", "SessionEnd"] {
            steps.push(step(
                json!({
                    "hook_event_name":event, "session_id":"child-session", "agent_id":"child-agent",
                }),
                Running,
            ));
        }
        check(provider, steps).await;
    }
}

#[tokio::test]
async fn a_different_provider_session_cannot_settle_the_current_turn() {
    for provider in AgentProvider::ALL {
        let [_, start, _] = lifecycle(provider, SESSION);
        let [_, _, stale_end] = lifecycle(provider, PREVIOUS);
        check(provider, [step(start, Running), step(stale_end, Running)]).await;
    }
}

#[tokio::test]
async fn ordinary_provider_tool_checks_do_not_publish_a_human_wait() {
    for (provider, tool) in [
        (
            AgentProvider::Cursor,
            json!({"hook_event_name":"beforeShellExecution","command":"echo ok"}),
        ),
        (
            AgentProvider::Kiro,
            json!({"hook_event_name":"PreToolUse","tool_name":"execute_bash"}),
        ),
        (
            AgentProvider::Grok,
            json!({"hookEventName":"pre_tool_use","toolName":"run_terminal_command"}),
        ),
        (
            AgentProvider::OpenCode,
            json!({"type":"tool.execute.before"}),
        ),
    ] {
        let [_, start, _] = lifecycle(provider, SESSION);
        check(provider, [step(start, Running), step(tool, Running)]).await;
    }
}

#[tokio::test]
async fn a_terminal_permission_answer_resumes_the_active_turn_before_any_further_hook() {
    for (provider, permission, before_return) in [
        (
            AgentProvider::ClaudeCode,
            bash("PermissionRequest"),
            Running,
        ),
        (AgentProvider::Codex, bash("PermissionRequest"), Running),
        (
            AgentProvider::Grok,
            json!({
                "hookEventName":"notification", "notificationType":"permission_prompt",
                "sessionId":SESSION,
            }),
            AwaitingApproval,
        ),
        (
            AgentProvider::OpenCode,
            json!({
                "type":"permission.asked", "sessionID":SESSION,
            }),
            AwaitingApproval,
        ),
    ] {
        let start = match provider {
            AgentProvider::Codex | AgentProvider::ClaudeCode => bash("UserPromptSubmit"),
            _ => lifecycle(provider, SESSION)[1].clone(),
        };
        let alert = if before_return == AwaitingApproval {
            Attention::Permission
        } else {
            Attention::None
        };
        check(
            provider,
            [
                step(start, Running),
                attention(permission, before_return, alert),
                Step {
                    input: Input::Return,
                    status: Running,
                    attention: Attention::None,
                },
            ],
        )
        .await;
    }
}
