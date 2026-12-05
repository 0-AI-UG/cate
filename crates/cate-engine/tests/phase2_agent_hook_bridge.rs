#![cfg(unix)]

#[path = "phase2_agent_hook_bridge/claude_bash.rs"]
mod claude_bash;
#[path = "phase2_agent_hook_bridge/hook_subscription.rs"]
mod hook_subscription;
#[path = "phase2_agent_hook_bridge/opencode_child.rs"]
mod opencode_child;
#[path = "phase2_agent_hook_bridge/permission_details.rs"]
mod permission_details;
#[path = "phase2_agent_hook_bridge/relation_prompt.rs"]
mod relation_prompt;
#[path = "phase2_agent_hook_bridge/review_sources.rs"]
mod review_sources;

use cate_engine::{AgentLaunchProfile, EngineConfig, ShellCandidate, TerminalShellProfile};
use cate_model::{
    AgentHookMode, AgentProvider, AgentStatus, Batch, ClientId, DockId, Operation, Panel, PanelId,
    PanelKind, PlacementTarget, WindowId,
};
use cate_protocol::{
    ClientDeclaration, DocumentMutation, Message, OperationKey, Reply, RpcErrorCode, RpcMethod,
    VersionInfo, agent_rpc as agent, external_api as api, terminal_rpc as terminal,
    terminal_screen::Size, trust_rpc::TrustChange,
};
use cate_test_support::TestRun;
use cate_transport::{Frame, FrameReader, FrameWriter, NegotiatedConnection, connect_local};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, Read},
    os::unix::{
        fs::{PermissionsExt, symlink},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};
use tokio::{
    io::{ReadHalf, WriteHalf},
    net::UnixStream,
    time::{Instant, sleep, timeout},
};

const SESSION: &str = "99999999-1111-4222-8333-444444444444";
const TURN: &str = "fixture-permission-turn";
const ATTACHED_TURN: &str = "fixture-attached-turn";
const ATTACHED_PROMPT: &str = "Read the attached workspace note";
const ATTACHED_FILE: &str = "fixture-note.txt";
const ATTACHED_CONTENT: &str = "A disposable attachment fixture.\n";

/// Only the launcher owns the private PTY environment and working directory.
fn hook_fixture_child_requested() -> bool {
    std::env::var_os("CATE_TEST_PTY_CHILD").as_deref() == Some(std::ffi::OsStr::new("1"))
        && std::env::args_os().any(|arg| arg == "--exact")
}

struct Peer {
    read: FrameReader<ReadHalf<UnixStream>>,
    write: FrameWriter<WriteHalf<UnixStream>>,
    next: u64,
}

impl Peer {
    async fn call<M: RpcMethod>(&mut self, request: &M::Params) -> M::Output {
        loop {
            let id = self.next;
            self.next += 1;
            self.write
                .enqueue(&Frame::Control(M::request(id, request).unwrap()))
                .unwrap();
            self.write.flush().await.unwrap();
            let Some(Frame::Control(Message::Response {
                id: observed,
                reply,
            })) = self.read.next_frame().await.unwrap()
            else {
                panic!("no response for {}", M::SPEC.name);
            };
            assert_eq!(observed, id);
            match reply {
                Reply::Ok(value) => return M::decode_output(value).unwrap(),
                Reply::Error(error) if error.code == RpcErrorCode::ResourceExhausted => {
                    sleep(Duration::from_millis(100)).await;
                }
                other => panic!("{} rejected: {other:?}", M::SPEC.name),
            }
        }
    }

    async fn enter(&mut self, target: &api::TerminalResource, sequence: u64) {
        let reply = self
            .call::<terminal::Control>(&terminal::TerminalCommand {
                epoch: target.session.epoch.clone(),
                sequence,
                terminal: target.terminal,
                action: terminal::TerminalAction::Input { bytes: vec![13] },
            })
            .await;
        assert_eq!(
            reply.outcome,
            terminal::TerminalOutcome::Input { accepted: 1 }
        );
    }
}

async fn add_terminal(doc: &cate_engine::DocumentHandle, panel_id: &PanelId, counter: u64) {
    let stack = DockId::new("main").unwrap();
    let target = if counter == 1 {
        PlacementTarget::Window {
            window: WindowId::main(),
            stack,
        }
    } else {
        PlacementTarget::Tab { stack, index: 1 }
    };
    let initial = doc.snapshot().await.unwrap();
    doc.apply(DocumentMutation {
        epoch: initial.epoch.clone(),
        base_sequence: initial.sequence,
        key: OperationKey {
            client: ClientId::new("permission-fixture").unwrap(),
            counter,
        },
        batch: Batch {
            operations: vec![Operation::CreatePanel {
                id: panel_id.clone(),
                panel: Panel {
                    kind: PanelKind::Terminal,
                    title: "Terminal".into(),
                    fields: Default::default(),
                    canvas: None,
                    worktree: None,
                },
                target,
            }],
            discard: Default::default(),
        },
    })
    .await
    .unwrap();
}

async fn connect_owner(config: &EngineConfig) -> Peer {
    let stream = connect_local(&config.runtime.socket()).await.unwrap();
    let (read, write) = NegotiatedConnection::connect_client(
        stream,
        VersionInfo::default(),
        ClientDeclaration {
            public_key: vec![119],
            name: "fixture permission hook owner".into(),
            features: Vec::new(),
        },
        Instant::now() + Duration::from_secs(5),
    )
    .await
    .unwrap()
    .into_parts();
    Peer {
        read,
        write,
        next: 1,
    }
}

async fn launch_agent(
    peer: &mut Peer,
    panel_id: &PanelId,
    provider: AgentProvider,
) -> api::TerminalResource {
    let session = peer
        .call::<terminal::Sessions>(&())
        .await
        .sessions
        .into_iter()
        .find(|info| &info.id.panel == panel_id)
        .unwrap()
        .id;
    let reply = peer
        .call::<terminal::LaunchAgent>(&terminal::AgentLaunchRequest {
            provider,
            prompt: None,
            setup: None,
            terminal: terminal::ShellLaunchRequest {
                session: session.clone(),
                operation: 1,
                size: Size {
                    rows: 24,
                    cols: 80,
                    pixel_width: 0,
                    pixel_height: 0,
                },
                history_lines: 0,
                palette: terminal::LaunchPalette {
                    ansi: [[10, 20, 30]; 16],
                    foreground: [232, 232, 232],
                    background: [23, 23, 23],
                    cursor: [222, 222, 222],
                },
            },
        })
        .await;
    let terminal::LaunchOutcome::Started { terminal } = reply.outcome else {
        panic!("native fixture launch did not start: {reply:?}");
    };
    api::TerminalResource { session, terminal }
}

async fn wait_for_file(path: &Path) {
    if timeout(Duration::from_secs(5), async {
        while !path.is_file() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .is_err()
    {
        let diagnostic = path
            .parent()
            .and_then(|root| fs::read_to_string(root.join("bridge-failure")).ok())
            .unwrap_or_default();
        panic!("missing disposable bridge marker {path:?}. {diagnostic}");
    }
}

fn rollout(home: &Path) -> PathBuf {
    home.join("sessions/2026/09/27")
        .join(format!("rollout-fixture-{SESSION}.jsonl"))
}

fn event(name: &str, home: &Path) -> Value {
    json!({
        "hook_event_name": name,
        "session_id": SESSION,
        "turn_id": TURN,
        "cwd": std::env::current_dir().unwrap(),
        "transcript_path": rollout(home),
        "tool_name": "Bash",
        "tool_input": {"command": "fixture command text only"},
    })
}

fn invoke_generated_hook(settings: &Value, event: &str, payload: &Value) -> Vec<u8> {
    let command = settings["hooks"][event][0]["hooks"][0]["command"]
        .as_str()
        .unwrap();
    let mut bridge = Command::new("/bin/sh")
        .args(["-c", command])
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    serde_json::to_writer(bridge.stdin.take().unwrap(), payload).unwrap();
    let output = bridge.wait_with_output().unwrap();
    if !output.status.success() {
        let diagnostic = format!(
            "{event} failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
        fs::write("bridge-failure", &diagnostic).unwrap();
        panic!("{diagnostic}");
    }
    output.stdout
}

fn generated_hook(settings: &Value, event: &str, payload: &Value) {
    assert!(
        invoke_generated_hook(settings, event, payload).is_empty(),
        "{event} bridge wrote unexpected stdout"
    );
}

async fn attached_submit(settings: &Value, home: &Path) {
    let mut typed = Vec::new();
    std::io::stdin().lock().read_until(13, &mut typed).unwrap();
    assert!(
        typed
            .windows(ATTACHED_PROMPT.len())
            .any(|window| window == ATTACHED_PROMPT.as_bytes()),
        "queued prompt was not pasted and submitted to the native PTY"
    );
    let mut payload = event("UserPromptSubmit", home);
    payload["turn_id"] = ATTACHED_TURN.into();
    payload["prompt"] = ATTACHED_PROMPT.into();
    let reply = invoke_generated_hook(settings, "UserPromptSubmit", &payload);
    fs::write("attached-prompt-bridge-reply", reply).unwrap();
    wait_for_file(Path::new("complete-attached-turn")).await;
    let mut payload = event("Stop", home);
    payload["turn_id"] = ATTACHED_TURN.into();
    generated_hook(settings, "Stop", &payload);
    fs::write("attached-stop-replied", b"").unwrap();
}

#[tokio::test]
#[ignore = "spawned only inside a disposable Codex fixture PTY"]
async fn permission_bridge_child() {
    if !hook_fixture_child_requested() {
        return;
    }
    timeout(Duration::from_secs(12), async {
        let home = PathBuf::from(std::env::var_os("CODEX_HOME").unwrap());
        let settings: Value =
            serde_json::from_slice(&fs::read(".codex/hooks.json").unwrap()).unwrap();
        generated_hook(
            &settings,
            "UserPromptSubmit",
            &event("UserPromptSubmit", &home),
        );
        fs::write("prompt-bridge-replied", b"").unwrap();
        wait_for_file(Path::new("ask-permission")).await;
        generated_hook(
            &settings,
            "PermissionRequest",
            &event("PermissionRequest", &home),
        );
        fs::write("permission-bridge-replied", b"").unwrap();
        let mut key = [0];
        std::io::stdin().read_exact(&mut key).unwrap();
        assert_eq!(key, [13]);
        fs::write("permission-enter-read", b"").unwrap();
        wait_for_file(Path::new("complete-turn")).await;
        generated_hook(&settings, "Stop", &event("Stop", &home));
        fs::write("stop-bridge-replied", b"").unwrap();
        while !Path::new("retire-codex").is_file() {
            if Path::new("queue-attached-prompt").is_file() {
                attached_submit(&settings, &home).await;
                wait_for_file(Path::new("retire-codex")).await;
                break;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("disposable bridge fixture did not finish");
}

fn activity_entry<'a>(
    snapshot: &'a agent::ActivitySnapshot,
    target: &api::TerminalResource,
) -> &'a agent::ActivityEntry {
    let entry = snapshot
        .entries
        .iter()
        .find(|entry| entry.terminal == target.terminal && entry.session == target.session)
        .unwrap();
    assert_eq!(entry.provider, AgentProvider::Codex);
    entry
}

fn status(snapshot: &agent::ActivitySnapshot, target: &api::TerminalResource) -> AgentStatus {
    activity_entry(snapshot, target).status
}

struct BridgeObservation {
    after_permission: AgentStatus,
    context_delivery: Option<[agent::ActivityEntry; 2]>,
}

async fn probe_permission_bridge(
    enter_during_config_read: bool,
    queue_follow_up: bool,
) -> BridgeObservation {
    timeout(Duration::from_secs(20), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let workspace = root.join("p");
        let home = root.join("home");
        let codex_home = root.join("codex-home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        let rollout = rollout(&codex_home);
        fs::create_dir_all(rollout.parent().unwrap()).unwrap();
        fs::write(
            &rollout,
            format!(
                "{}\n{}\n",
                json!({"type": "session_meta", "payload": {"id": SESSION, "cwd": workspace}}),
                json!({"type": "event_msg", "payload": {"type": "user_message", "message": "fixture prompt"}})
            ),
        )
        .unwrap();
        let executable = root.join("codex");
        fs::write(
            &executable,
            r#"#!/bin/sh
if test "${1-}" = app-server; then
    IFS= read -r initialize || exit 1
    printf '%s\n' '{"id":1,"result":{}}'
    IFS= read -r initialized || exit 1
    IFS= read -r config || exit 1
    printf '%s\n' "$config" > "$CODEX_HOME/approval-config-request"
    /usr/bin/touch "$CODEX_HOME/approval-read-started"
    while ! test -f "$CODEX_HOME/release-approval-config"; do /bin/sleep 0.02; done
    printf '%s\n' '{"id":2,"result":{"config":{"approval_policy":"on-request","approvals_reviewer":"user"}}}'
    exit 0
fi
stty -icanon -isig -echo -icrnl min 1 time 0 || exit 1
CATE_TEST_PTY_CHILD=1 exec "$CATE_AGENT_FIXTURE" --ignored --exact permission_bridge_child --nocapture
"#,
        )
        .unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let bridge = root.join("Cate's hook bridge");
        symlink(
            std::env::var_os("CATE_TEST_CLI").expect("inject the Cargo-built cate CLI"),
            &bridge,
        )
        .unwrap();
        let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
        let mut runtime = config
            .start_local_terminals_with_shell(TerminalShellProfile {
                preferred: Some(ShellCandidate {
                    program: "/bin/sh".into(),
                    args: vec![],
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
                        ("CODEX_HOME".into(), codex_home.to_str().unwrap().into()),
                        (
                            "CATE_AGENT_FIXTURE".into(),
                            std::env::current_exe().unwrap().to_str().unwrap().into(),
                        ),
                    ]),
                    hook_bridge: Some(bridge),
                },
            )]))
            .unwrap();
        let trust = runtime.trust();
        trust
            .change(TrustChange { expected: trust.current().cursor, trusted: true })
            .await
            .unwrap();
        let expected = trust.agent_hook_policy().await.unwrap().cursor;
        trust
            .set_agent_hook_mode(agent::HookModeChange {
                expected,
                provider: AgentProvider::Codex,
                mode: AgentHookMode::On,
            })
            .await
            .unwrap();
        let panel_id = PanelId::new("permission-fixture").unwrap();
        add_terminal(runtime.document_handle(), &panel_id, 1).await;
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let mut peer = connect_owner(&config).await;
        let target = launch_agent(&mut peer, &panel_id, AgentProvider::Codex).await;

        wait_for_file(&workspace.join("prompt-bridge-replied")).await;
        let prompt = peer.call::<agent::Activity>(&()).await;
        assert_eq!(status(&prompt, &target), AgentStatus::Running);
        let mut conversation = cate_client::AgentConversationFeed::new(target.clone());
        let update = peer.call::<agent::PollConversation>(&conversation.request()).await;
        conversation.apply(update).unwrap();
        assert_eq!(
            conversation.snapshot().unwrap().page.as_ref().unwrap().provider_session,
            SESSION
        );
        fs::write(workspace.join("ask-permission"), b"").unwrap();
        wait_for_file(&codex_home.join("approval-read-started")).await;
        let request: Value =
            serde_json::from_slice(&fs::read(codex_home.join("approval-config-request")).unwrap())
                .unwrap();
        assert_eq!(request["method"], "config/read");
        assert_eq!(
            Path::new(request["params"]["cwd"].as_str().unwrap()).canonicalize().unwrap(),
            workspace
        );
        assert!(!workspace.join("permission-bridge-replied").exists());
        if enter_during_config_read {
            peer.enter(&target, 1).await;
        }

        fs::write(codex_home.join("release-approval-config"), b"").unwrap();
        wait_for_file(&workspace.join("permission-bridge-replied")).await;
        let reported = peer.call::<agent::Activity>(&()).await;
        let after_permission = status(&reported, &target);
        if !enter_during_config_read {
            assert_eq!(after_permission, AgentStatus::AwaitingApproval);
        }
        if after_permission == AgentStatus::AwaitingApproval {
            peer.enter(&target, if enter_during_config_read { 2 } else { 1 }).await;
            let resumed = timeout(
                Duration::from_secs(3),
                peer.call::<agent::PollActivity>(&reported.cursor),
            )
            .await
            .expect("Return did not resume the verified manual permission wait");
            assert_eq!(status(&resumed, &target), AgentStatus::Running);
        }
        wait_for_file(&workspace.join("permission-enter-read")).await;
        fs::write(workspace.join("complete-turn"), b"").unwrap();
        wait_for_file(&workspace.join("stop-bridge-replied")).await;
        let complete = peer.call::<agent::Activity>(&()).await;
        assert_eq!(status(&complete, &target), AgentStatus::Idle);
        assert_eq!(complete.turn_completions.len(), 1);
        assert_eq!(complete.turn_completions[0].terminal, target);

        let context_delivery = if queue_follow_up {
            let path = workspace.join(ATTACHED_FILE);
            fs::write(&path, ATTACHED_CONTENT).unwrap();
            let queue = peer.call::<agent::TerminalPrompts>(&target).await;
            assert!(queue.text_files);
            assert!(queue.prompts.is_empty());
            fs::write(workspace.join("queue-attached-prompt"), b"").unwrap();
            let queued = peer
                .call::<agent::ChangeTerminalPrompt>(&agent::TerminalPromptChange {
                    terminal: target.clone(),
                    expected_revision: queue.revision,
                    action: agent::PromptAction::EnqueueWithFiles {
                        text: ATTACHED_PROMPT.into(),
                        files: vec![ATTACHED_FILE.into()],
                    },
                })
                .await;
            assert_eq!(queued.prompts.len(), 1);
            wait_for_file(&workspace.join("attached-prompt-bridge-reply")).await;
            let response: Value = serde_json::from_slice(
                &fs::read(workspace.join("attached-prompt-bridge-reply")).unwrap(),
            )
            .unwrap();
            let hook = &response["hookSpecificOutput"];
            assert_eq!(hook["hookEventName"], "UserPromptSubmit");
            let context = hook["additionalContext"].as_str().unwrap();
            let (summary, list) = context.split_once('\n').unwrap();
            assert!(summary.contains("staged copies"));
            let staged: Vec<PathBuf> = serde_json::from_str(list).unwrap();
            assert_eq!(staged.len(), 1);
            assert_ne!(staged[0], path);
            assert_eq!(fs::read_to_string(&staged[0]).unwrap(), ATTACHED_CONTENT);
            assert!(peer.call::<agent::TerminalPrompts>(&target).await.prompts.is_empty());
            fs::write(workspace.join("complete-attached-turn"), b"").unwrap();
            wait_for_file(&workspace.join("attached-stop-replied")).await;
            let after_delivery = peer.call::<agent::Activity>(&()).await;
            assert_eq!(status(&after_delivery, &target), AgentStatus::Idle);
            Some([
                activity_entry(&complete, &target).clone(),
                activity_entry(&after_delivery, &target).clone(),
            ])
        } else {
            None
        };

        fs::write(workspace.join("retire-codex"), b"").unwrap();
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
        BridgeObservation { after_permission, context_delivery }
    })
    .await
    .expect("disposable native Codex permission bridge did not finish")
}

#[tokio::test]
async fn generated_native_permission_bridge_reports_manual_approval_without_stdout() {
    probe_permission_bridge(false, false).await;
}

#[tokio::test]
#[ignore = "gap: legacy-native-permission-input-outruns-config"]
async fn return_during_permission_config_read_settles_the_wait_for_that_turn() {
    let observed = probe_permission_bridge(true, false).await.after_permission;
    assert_eq!(
        observed,
        AgentStatus::Running,
        "the completed manual config read reopened approval after Return was already admitted for this turn"
    );
}

#[tokio::test]
async fn generated_native_prompt_bridge_returns_attachment_context_only_for_the_admitted_submit() {
    probe_permission_bridge(false, true).await;
}

fn context_sent_at(entry: agent::ActivityEntry) -> Option<u64> {
    let wire = serde_json::to_value(entry).unwrap();
    wire.get("context_sent_at")
        .or_else(|| wire.get("contextSentAt"))
        .and_then(Value::as_u64)
}

#[tokio::test]
#[ignore = "gap: agent-panel-context-sent-time"]
async fn refreshing_native_agent_activity_reports_when_context_was_delivered() {
    let [before, after] = probe_permission_bridge(false, true)
        .await
        .context_delivery
        .unwrap();
    assert_eq!(context_sent_at(before), None);
    assert!(
        context_sent_at(after).is_some_and(|time| time > 0),
        "refreshed activity has no context delivery timestamp after the generated bridge handed the agent the context"
    );
}

#[tokio::test]
#[ignore = "spawned only inside a disposable Grok or Claude fixture PTY"]
async fn cross_provider_hook_child() {
    if !hook_fixture_child_requested() {
        return;
    }
    timeout(Duration::from_secs(12), async {
        let own = std::env::var("CATE_AGENT_PROVIDER").unwrap();
        let claude = ".claude/settings.local.json";
        let grok = ".grok/hooks/cate-hook.json";
        let wrong_settings = match own.as_str() {
            "grok" => claude,
            "claude-code" => grok,
            _ => panic!("unexpected fixture provider {own:?}"),
        };
        let payload = json!({
            "hook_event_name": "SessionStart",
            "hookEventName": "session_start",
            "session_id": SESSION,
            "sessionId": SESSION,
            "cwd": std::env::current_dir().unwrap(),
        });
        fs::write(format!("{own}-ready"), b"").unwrap();
        wait_for_file(Path::new("exercise-provider-mismatch")).await;
        let wrong: Value = serde_json::from_slice(&fs::read(wrong_settings).unwrap()).unwrap();
        generated_hook(&wrong, "SessionStart", &payload);
        fs::write(format!("{own}-mismatch-replied"), b"").unwrap();
        if own == "grok" {
            wait_for_file(Path::new("exercise-provider-match")).await;
            let own: Value = serde_json::from_slice(&fs::read(grok).unwrap()).unwrap();
            generated_hook(&own, "SessionStart", &payload);
            fs::write("grok-match-replied", b"").unwrap();
        }
        wait_for_file(Path::new("retire-provider-fixtures")).await;
    })
    .await
    .expect("disposable cross-provider hook fixture did not finish");
}

#[tokio::test]
async fn generated_native_hooks_reject_the_other_providers_compatibility_scan() {
    timeout(Duration::from_secs(20), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let workspace = root.join("p");
        let home = root.join("home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        let bridge = root.join("Cate's hook bridge");
        symlink(
            std::env::var_os("CATE_TEST_CLI").expect("inject the Cargo-built cate CLI"),
            &bridge,
        )
        .unwrap();
        let profiles = [AgentProvider::ClaudeCode, AgentProvider::Grok]
            .into_iter()
            .map(|provider| {
                let executable = root.join(provider.definition().executable);
                fs::write(
                    &executable,
                    b"#!/bin/sh\nCATE_TEST_PTY_CHILD=1 exec \"$CATE_AGENT_FIXTURE\" --ignored --exact cross_provider_hook_child --nocapture\n",
                )
                .unwrap();
                fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
                let mut environment = BTreeMap::from([(
                    "CATE_AGENT_FIXTURE".into(),
                    std::env::current_exe().unwrap().to_str().unwrap().into(),
                )]);
                if provider == AgentProvider::Grok {
                    environment.insert("GROK_HOOK_EVENT".into(), "session_start".into());
                }
                (provider, AgentLaunchProfile {
                    executable,
                    environment,
                    hook_bridge: Some(bridge.clone()),
                })
            })
            .collect();
        let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
        let mut runtime = config
            .start_local_terminals_with_shell(TerminalShellProfile {
                preferred: Some(ShellCandidate {
                    program: "/bin/sh".into(),
                    args: vec![],
                }),
                fallbacks: vec![],
                home,
                terminal_type: "xterm-256color".into(),
                environment: BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]),
            })
            .await
            .unwrap();
        runtime.configure_agent_launches(profiles).unwrap();
        let trust = runtime.trust();
        trust
            .change(TrustChange { expected: trust.current().cursor, trusted: true })
            .await
            .unwrap();
        let doc = runtime.document_handle();
        let claude = PanelId::new("claude-provider-fixture").unwrap();
        let grok = PanelId::new("grok-provider-fixture").unwrap();
        add_terminal(doc, &claude, 1).await;
        add_terminal(doc, &grok, 2).await;
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let mut peer = connect_owner(&config).await;
        let claude = launch_agent(&mut peer, &claude, AgentProvider::ClaudeCode).await;
        let grok = launch_agent(&mut peer, &grok, AgentProvider::Grok).await;
        wait_for_file(&workspace.join("claude-code-ready")).await;
        wait_for_file(&workspace.join("grok-ready")).await;
        let baseline = peer.call::<agent::Activity>(&()).await;
        assert_eq!(baseline.entries.len(), 2);
        assert!(baseline.entries.iter().all(|entry| entry.status == AgentStatus::Unknown));

        fs::write(workspace.join("exercise-provider-mismatch"), b"").unwrap();
        wait_for_file(&workspace.join("claude-code-mismatch-replied")).await;
        wait_for_file(&workspace.join("grok-mismatch-replied")).await;
        assert_eq!(peer.call::<agent::Activity>(&()).await, baseline);

        fs::write(workspace.join("exercise-provider-match"), b"").unwrap();
        wait_for_file(&workspace.join("grok-match-replied")).await;
        let matching = peer.call::<agent::Activity>(&()).await;
        let grok_actual = matching.entries.iter().find(|entry| entry.terminal == grok.terminal).unwrap();
        let claude_actual = matching.entries.iter().find(|entry| entry.terminal == claude.terminal).unwrap();
        assert_eq!(grok_actual.session, grok.session);
        assert_eq!(grok_actual.provider, AgentProvider::Grok);
        assert_eq!(grok_actual.status, AgentStatus::Idle);
        assert_eq!(claude_actual.session, claude.session);
        assert_eq!(claude_actual.provider, AgentProvider::ClaudeCode);
        assert_eq!(claude_actual.status, AgentStatus::Unknown);

        fs::write(workspace.join("retire-provider-fixtures"), b"").unwrap();
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .expect("disposable native cross-provider hook probe did not finish");
}

#[tokio::test]
#[ignore = "gap: legacy-native-missing-hook-launcher-noise"]
async fn a_disappeared_generated_hook_launcher_exits_silently() {
    use std::io::Write;

    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root().canonicalize().unwrap();
    let workspace = root.join("p");
    let home = root.join("home");
    fs::create_dir(&workspace).unwrap();
    fs::create_dir(&home).unwrap();
    let launcher = root.join("native hook launcher");
    fs::write(&launcher, b"#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700)).unwrap();
    let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
    let runtime = config.start_local_terminals().await.unwrap();
    let trust = runtime.trust();
    trust
        .change(TrustChange {
            expected: trust.current().cursor,
            trusted: true,
        })
        .await
        .unwrap();
    assert!(
        trust
            .configure_agent_hooks(AgentProvider::ClaudeCode, Some(launcher.clone()))
            .await
            .unwrap()
    );
    let configured: Value =
        serde_json::from_slice(&fs::read(workspace.join(".claude/settings.local.json")).unwrap())
            .unwrap();
    let command = configured["hooks"]["SessionStart"][0]["hooks"][0]["command"]
        .as_str()
        .unwrap();
    let invoke = || {
        let mut child = Command::new("/bin/sh")
            .args(["-c", command])
            .env_clear()
            .env("HOME", &home)
            .env("PATH", "/usr/bin:/bin")
            .current_dir(&workspace)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let data = serde_json::to_vec(&json!({
            "hook_event_name": "SessionStart",
            "cwd": workspace,
        }))
        .unwrap();
        if let Err(error) = child.stdin.take().unwrap().write_all(&data) {
            assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe);
        }
        child.wait_with_output().unwrap()
    };
    let installed = invoke();
    assert!(
        installed.status.success() && installed.stdout.is_empty() && installed.stderr.is_empty()
    );
    fs::remove_file(launcher).unwrap();
    let removed = invoke();
    assert!(
        removed.status.success() && removed.stdout.is_empty() && removed.stderr.is_empty(),
        "the generated native hook exposed a missing launcher: {}: {}",
        removed.status,
        String::from_utf8_lossy(&removed.stderr)
    );
}
