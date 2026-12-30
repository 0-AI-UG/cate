#![cfg(unix)]

#[path = "phase2_agent_hook_bridge/connected_context.rs"]
mod connected_context;
#[path = "phase2_agent_hook_bridge/connection.rs"]
mod connection;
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
    AgentHookMode, AgentProvider, AgentStatus, Batch, ClientId, Operation, Panel, PanelId,
    PanelKind, PlacementTarget, WindowId,
};
use cate_protocol::{
    ClientDeclaration, DocumentMutation, Message, OperationKey, Reply, RpcErrorCode, RpcMethod,
    VersionInfo, agent_rpc as agent, external_api as api, terminal_rpc as terminal,
    terminal_screen::Size, trust_rpc::TrustChange,
};
use cate_test_support::{AgentCode, TestRun, commit_all, prompt_context, report};
use cate_transport::{Frame, FrameReader, FrameWriter, NegotiatedConnection, connect_local};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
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
    /// Once its turn `sequence` is done: the runtime looks first whether an
    /// agent it started works on.
    async fn done(&mut self, sequence: u64) -> agent::ActivitySnapshot {
        timeout(Duration::from_secs(4), async {
            loop {
                let activity = self.call::<agent::Activity>(&()).await;
                if (activity.turn_completions.iter()).any(|done| done.sequence == sequence) {
                    return activity;
                }
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the ended turn was never done")
    }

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
                Reply::Error(error)
                    if error.code == RpcErrorCode::ResourceExhausted
                        || error.message == "text owner busy" =>
                {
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
    let target = PlacementTarget::window(WindowId::main());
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
            kind: Default::default(),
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

async fn attached_submit(home: &Path) {
    // The queued prompt comes through Cate's code in the CLI, with its
    // session; its files are asked for before the turn starts.
    let command = AgentCode::from_env().command("codex", None).await;
    assert_eq!(command["kind"], "prompt", "{command}");
    assert_eq!(command["text"], ATTACHED_PROMPT);
    assert_eq!(command["sessionId"], SESSION);
    let context = prompt_context("codex", SESSION).await;
    let mut payload = event("TurnStart", home);
    payload["turn_id"] = ATTACHED_TURN.into();
    payload["prompt"] = ATTACHED_PROMPT.into();
    report("codex", &payload).await;
    fs::write("attached-prompt-context", context).unwrap();
    wait_for_file(Path::new("complete-attached-turn")).await;
    let mut payload = event("TurnEnd", home);
    payload["turn_id"] = ATTACHED_TURN.into();
    report("codex", &payload).await;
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
        let mut prompt = event("TurnStart", &home);
        prompt["prompt"] = "fixture prompt".into();
        report("codex", &prompt).await;
        fs::write("prompt-bridge-replied", b"").unwrap();
        wait_for_file(Path::new("ask-permission")).await;
        let mut ask = event("Ask", &home);
        ask["ask_id"] = "fixture-ask".into();
        report("codex", &ask).await;
        fs::write("permission-bridge-replied", b"").unwrap();
        wait_for_file(Path::new("permission-answered")).await;
        let mut answered = event("AskEnd", &home);
        answered["ask_id"] = "fixture-ask".into();
        report("codex", &answered).await;
        fs::write("answered-bridge-replied", b"").unwrap();
        wait_for_file(Path::new("complete-turn")).await;
        report("codex", &event("TurnEnd", &home)).await;
        fs::write("stop-bridge-replied", b"").unwrap();
        while !Path::new("retire-codex").is_file() {
            if Path::new("queue-attached-prompt").is_file() {
                attached_submit(&home).await;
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

async fn probe_permission_bridge(queue_follow_up: bool) {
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
stty -icanon -isig -echo -icrnl min 1 time 0 || exit 1
CATE_TEST_PTY_CHILD=1 exec "$CATE_AGENT_FIXTURE" --ignored --exact permission_bridge_child --nocapture
"#,
        )
        .unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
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
        runtime.use_cli("/usr/bin/true".into());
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
                },
            )]))
            .unwrap();
        let trust = runtime.trust();
        trust
            .change(TrustChange { expected: trust.current().cursor, trusted: true })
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
        wait_for_file(&workspace.join("permission-bridge-replied")).await;
        let reported = peer.call::<agent::Activity>(&()).await;
        assert_eq!(status(&reported, &target), AgentStatus::AwaitingApproval);
        // A key alone answers nothing: the CLI says when it was answered.
        peer.enter(&target, 1).await;
        let still = peer.call::<agent::Activity>(&()).await;
        assert_eq!(status(&still, &target), AgentStatus::AwaitingApproval);
        fs::write(workspace.join("permission-answered"), b"").unwrap();
        wait_for_file(&workspace.join("answered-bridge-replied")).await;
        let resumed = peer.call::<agent::Activity>(&()).await;
        assert_eq!(status(&resumed, &target), AgentStatus::Running);
        fs::write(workspace.join("complete-turn"), b"").unwrap();
        wait_for_file(&workspace.join("stop-bridge-replied")).await;
        let complete = peer.done(1).await;
        assert_eq!(status(&complete, &target), AgentStatus::Idle);
        assert_eq!(complete.turn_completions.len(), 1);
        assert_eq!(complete.turn_completions[0].terminal, target);

        if queue_follow_up {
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
                        files: vec![ATTACHED_FILE.into()], now: false },
                })
                .await;
            assert_eq!(queued.prompts.len(), 1);
            wait_for_file(&workspace.join("attached-prompt-context")).await;
            assert_eq!(
                fs::read_to_string(workspace.join("attached-prompt-context")).unwrap(),
                format!("Files attached to this prompt:\n- {}", path.display())
            );
            assert!(peer.call::<agent::TerminalPrompts>(&target).await.prompts.is_empty());
            fs::write(workspace.join("complete-attached-turn"), b"").unwrap();
            wait_for_file(&workspace.join("attached-stop-replied")).await;
            let after_delivery = peer.call::<agent::Activity>(&()).await;
            assert_eq!(status(&after_delivery, &target), AgentStatus::Idle);
        }

        fs::write(workspace.join("retire-codex"), b"").unwrap();
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .expect("disposable native Codex permission bridge did not finish")
}

#[tokio::test]
async fn a_codex_permission_ask_awaits_the_person_until_it_is_answered() {
    probe_permission_bridge(false).await;
}

#[tokio::test]
async fn a_queued_prompt_is_handed_to_codex_with_its_files_and_starts_the_turn() {
    probe_permission_bridge(true).await;
}

#[tokio::test]
#[ignore = "spawned only inside a disposable Codex or Claude fixture PTY"]
async fn cross_provider_hook_child() {
    if !hook_fixture_child_requested() {
        return;
    }
    timeout(Duration::from_secs(12), async {
        let own = std::env::var("CATE_FIXTURE_PROVIDER").unwrap();
        let other = match own.as_str() {
            "codex" => "claude-code",
            "claude-code" => "codex",
            _ => panic!("unexpected fixture provider {own:?}"),
        };
        let payload = json!({
            "hook_event_name": "SessionStart",
            "session_id": SESSION,
            "cwd": std::env::current_dir().unwrap(),
        });
        fs::write(format!("{own}-ready"), b"").unwrap();
        wait_for_file(Path::new("exercise-provider-mismatch")).await;
        report(other, &payload).await;
        fs::write(format!("{own}-mismatch-replied"), b"").unwrap();
        if own == "codex" {
            wait_for_file(Path::new("exercise-provider-match")).await;
            report(&own, &payload).await;
            fs::write("codex-match-replied", b"").unwrap();
        }
        wait_for_file(Path::new("retire-provider-fixtures")).await;
    })
    .await
    .expect("disposable cross-provider hook fixture did not finish");
}

#[tokio::test]
async fn a_report_for_the_other_provider_changes_nothing() {
    timeout(Duration::from_secs(20), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let workspace = root.join("p");
        let home = root.join("home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        let profiles = [AgentProvider::ClaudeCode, AgentProvider::Codex]
            .into_iter()
            .map(|provider| {
                let executable = root.join(provider.definition().executable);
                fs::write(
                    &executable,
                    b"#!/bin/sh\nCATE_TEST_PTY_CHILD=1 exec \"$CATE_AGENT_FIXTURE\" --ignored --exact cross_provider_hook_child --nocapture\n",
                )
                .unwrap();
                fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
                let environment = BTreeMap::from([
                    (
                        "CATE_AGENT_FIXTURE".into(),
                        std::env::current_exe().unwrap().to_str().unwrap().into(),
                    ),
                    (
                        "CATE_FIXTURE_PROVIDER".into(),
                        provider.as_str().to_owned(),
                    ),
                ]);
                (provider, AgentLaunchProfile {
                    executable,
                    environment,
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
        runtime.use_cli("/usr/bin/true".into());
        runtime.configure_agent_launches(profiles).unwrap();
        let trust = runtime.trust();
        trust
            .change(TrustChange { expected: trust.current().cursor, trusted: true })
            .await
            .unwrap();
        let doc = runtime.document_handle();
        let claude = PanelId::new("claude-provider-fixture").unwrap();
        let codex = PanelId::new("codex-provider-fixture").unwrap();
        add_terminal(doc, &claude, 1).await;
        add_terminal(doc, &codex, 2).await;
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let mut peer = connect_owner(&config).await;
        let claude = launch_agent(&mut peer, &claude, AgentProvider::ClaudeCode).await;
        let codex = launch_agent(&mut peer, &codex, AgentProvider::Codex).await;
        wait_for_file(&workspace.join("claude-code-ready")).await;
        wait_for_file(&workspace.join("codex-ready")).await;
        let baseline = peer.call::<agent::Activity>(&()).await;
        assert_eq!(baseline.entries.len(), 2);
        assert!(baseline.entries.iter().all(|entry| entry.status == AgentStatus::Unknown));

        fs::write(workspace.join("exercise-provider-mismatch"), b"").unwrap();
        wait_for_file(&workspace.join("claude-code-mismatch-replied")).await;
        wait_for_file(&workspace.join("codex-mismatch-replied")).await;
        assert_eq!(peer.call::<agent::Activity>(&()).await, baseline);

        fs::write(workspace.join("exercise-provider-match"), b"").unwrap();
        wait_for_file(&workspace.join("codex-match-replied")).await;
        let matching = peer.call::<agent::Activity>(&()).await;
        let codex_actual = matching.entries.iter().find(|entry| entry.terminal == codex.terminal).unwrap();
        let claude_actual = matching.entries.iter().find(|entry| entry.terminal == claude.terminal).unwrap();
        assert_eq!(codex_actual.session, codex.session);
        assert_eq!(codex_actual.provider, AgentProvider::Codex);
        assert_eq!(codex_actual.status, AgentStatus::Idle);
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

/// Write the computer's choice for one agent, before the runtime starts.
fn choose_before_start(config: &EngineConfig, provider: AgentProvider, mode: AgentHookMode) {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let directory = config.runtime.directory();
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory)
        .unwrap();
    let hooks = cate_model::with_agent_hook_mode(&json!({}), provider, mode);
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(directory.join("settings.json"))
        .unwrap();
    serde_json::to_writer(&mut file, &json!({"agentHookInjection": hooks})).unwrap();
}
