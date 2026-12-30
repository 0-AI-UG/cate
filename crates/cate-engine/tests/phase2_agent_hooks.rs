#![cfg(unix)]

#[path = "phase2_agent_hooks/activity_admission.rs"]
mod activity_admission;
#[path = "phase2_agent_hooks/agent_panels.rs"]
mod agent_panels;
#[path = "phase2_agent_hooks/agent_status.rs"]
mod agent_status;
#[path = "phase2_agent_hooks/claude_interrupt.rs"]
mod claude_interrupt;
#[path = "phase2_agent_hooks/conversation_feed.rs"]
mod conversation_feed;
#[path = "phase2_agent_hooks/edit_capture.rs"]
mod edit_capture;
#[path = "phase2_agent_hooks/edit_store.rs"]
mod edit_store;
#[path = "phase2_agent_hooks/edit_turn.rs"]
mod edit_turn;
#[path = "phase2_agent_hooks/hook_receipts.rs"]
mod hook_receipts;
#[path = "phase2_agent_hooks/pi_auto_compaction.rs"]
mod pi_auto_compaction;
#[path = "phase2_agent_hooks/pi_automatic_work.rs"]
mod pi_automatic_work;
#[path = "phase2_agent_hooks/pi_edit.rs"]
mod pi_edit;
#[path = "phase2_agent_hooks/pi_fork_usage.rs"]
mod pi_fork_usage;
#[path = "phase2_agent_hooks/pi_idle_dialogs.rs"]
mod pi_idle_dialogs;
#[path = "phase2_agent_hooks/prompt_delivery.rs"]
mod prompt_delivery;
#[path = "phase2_agent_hooks/review_source.rs"]
mod review_source;
#[path = "phase2_agent_hooks/review_virtualization.rs"]
mod review_virtualization;
#[path = "phase2_agent_hooks/stamp_pi.rs"]
mod stamp_pi;
#[path = "phase2_agent_hooks/status_integration.rs"]
mod status_integration;
#[path = "phase2_agent_hooks/terminal_lifecycle.rs"]
mod terminal_lifecycle;
#[path = "phase2_agent_hooks/terminal_steps.rs"]
mod terminal_steps;
#[path = "phase2_agent_hooks/typed_agents.rs"]
mod typed_agents;

use cate_engine::{
    AgentLaunchProfile, DocumentHandle, EngineConfig, ShellCandidate, TerminalShellProfile,
};
use cate_model::{
    AgentHookMode, AgentProvider, Batch, ClientId, Operation, Panel, PanelId, PanelKind,
    PlacementTarget, WindowId, WorktreeId,
};
use cate_protocol::{
    CallerToken, ClientDeclaration, DocumentMutation, Message, OperationKey, Reply, RpcErrorCode,
    RpcMethod, VersionInfo, agent_rpc as agent, external_api as api,
    file_rpc::FilePath,
    repository_rpc as repo, runtime_rpc,
    terminal_rpc::{
        self as terminal, AgentLaunchRequest, LaunchOutcome, LaunchPalette, ShellLaunchRequest,
    },
    terminal_screen::Size,
    trust_rpc::TrustChange,
};
use cate_test_support::{AgentCode, TestRun, commit_all, report};

use cate_transport::{Frame, FrameReader, FrameWriter, NegotiatedConnection, connect_local};
use std::{collections::BTreeMap, fs, os::unix::fs::PermissionsExt, path::Path, time::Duration};
use tokio::{
    io::{ReadHalf, WriteHalf},
    net::UnixStream,
    time::{Instant, sleep, timeout},
};

async fn rpc_reply<M: RpcMethod>(
    read: &mut FrameReader<ReadHalf<UnixStream>>,
    write: &mut FrameWriter<WriteHalf<UnixStream>>,
    id: u64,
    request: &M::Params,
) -> Reply {
    write
        .enqueue(&Frame::Control(M::request(id, request).unwrap()))
        .unwrap();
    write.flush().await.unwrap();
    let Some(Frame::Control(Message::Response { id: actual, reply })) =
        read.next_frame().await.unwrap()
    else {
        panic!("missing response for {}", M::SPEC.name);
    };
    assert_eq!(actual, id);
    reply
}

async fn call<M: RpcMethod>(
    read: &mut FrameReader<ReadHalf<UnixStream>>,
    write: &mut FrameWriter<WriteHalf<UnixStream>>,
    id: u64,
    request: &M::Params,
) -> M::Output {
    let reply = rpc_reply::<M>(read, write, id, request).await;
    let Reply::Ok(value) = reply else {
        panic!("{} rejected: {reply:?}", M::SPEC.name)
    };
    M::decode_output(value).unwrap()
}

struct ActivityPeer {
    read: FrameReader<ReadHalf<UnixStream>>,
    write: FrameWriter<WriteHalf<UnixStream>>,
    next_request: u64,
}

impl ActivityPeer {
    async fn request<M: RpcMethod>(&mut self, request: &M::Params) -> M::Output {
        loop {
            let id = self.next_request;
            self.next_request += 1;
            match rpc_reply::<M>(&mut self.read, &mut self.write, id, request).await {
                Reply::Ok(value) => return M::decode_output(value).unwrap(),
                Reply::Error(error) if error.code == RpcErrorCode::ResourceExhausted => {
                    sleep(Duration::from_millis(100)).await;
                }
                reply => panic!("{} rejected: {reply:?}", M::SPEC.name),
            }
        }
    }

    /// The activity once its agent's ended turn counts as done: its helpers
    /// are looked at first.
    async fn done(&mut self) -> agent::ActivitySnapshot {
        timeout(Duration::from_secs(4), async {
            loop {
                let activity = self.request::<agent::Activity>(&()).await;
                if !activity.turn_completions.is_empty() {
                    return activity;
                }
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the ended turn was never done")
    }
    async fn ctrl_c(
        &mut self,
        sequence: u64,
        target: &api::TerminalResource,
    ) -> terminal::TerminalOutcome {
        self.request::<terminal::Control>(&terminal::TerminalCommand {
            epoch: target.session.epoch.clone(),
            sequence,
            terminal: target.terminal,
            action: terminal::TerminalAction::Input { bytes: vec![3] },
        })
        .await
        .outcome
    }
}

/// PTY fixture entrypoints share this integration test executable. Running
/// the ignored gap tests can select them, but only a fixture launch owns
/// their environment and working directory.
fn choose(hooks: serde_json::Value) -> runtime_rpc::MachineSettingChange {
    runtime_rpc::MachineSettingChange {
        key: "agentHookInjection".into(),
        value: hooks,
    }
}

fn hooks_in(feed: runtime_rpc::MachineSettingsFeed) -> Option<serde_json::Value> {
    match feed {
        runtime_rpc::MachineSettingsFeed::Snapshot { mut values, .. } => {
            values.remove("agentHookInjection")
        }
        runtime_rpc::MachineSettingsFeed::Change { .. } => None,
    }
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
    let hooks = cate_model::with_agent_hook_mode(&serde_json::json!({}), provider, mode);
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(directory.join("settings.json"))
        .unwrap();
    serde_json::to_writer(&mut file, &serde_json::json!({"agentHookInjection": hooks})).unwrap();
}

fn hook_fixture_child_requested() -> bool {
    std::env::var_os("CATE_TEST_PTY_CHILD").as_deref() == Some(std::ffi::OsStr::new("1"))
        && std::env::args_os().any(|arg| arg == "--exact")
}

fn script(path: &Path, body: &str) {
    fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

/// A shell script that reports with `cate_hook`.
fn script_with_hook(path: &Path, body: &str) {
    script(path, &format!("{}{body}", cate_test_support::HOOK_FUNCTION));
}

fn shell(home: std::path::PathBuf) -> TerminalShellProfile {
    TerminalShellProfile {
        preferred: Some(ShellCandidate {
            program: "/bin/sh".into(),
            args: vec![],
        }),
        fallbacks: vec![],
        home,
        terminal_type: "xterm-256color".into(),
        environment: BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]),
    }
}

async fn add_terminal(
    doc: &DocumentHandle,
    panel_id: &PanelId,
    counter: u64,
    worktree: Option<WorktreeId>,
) {
    let initial = doc.snapshot().await.unwrap();
    let target = PlacementTarget::window(WindowId::main());
    doc.apply(DocumentMutation {
        epoch: initial.epoch.clone(),
        base_sequence: initial.sequence,
        key: OperationKey {
            client: ClientId::new("hook-mode-fixture").unwrap(),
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
                    worktree,
                },
                target,
            }],
            discard: Default::default(),
        },
    })
    .await
    .unwrap();
    assert!(
        doc.snapshot()
            .await
            .unwrap()
            .document
            .panels
            .contains_key(panel_id)
    );
}

async fn owner_peer(
    config: &EngineConfig,
) -> (
    FrameReader<ReadHalf<UnixStream>>,
    FrameWriter<WriteHalf<UnixStream>>,
) {
    let stream = connect_local(&config.runtime.socket()).await.unwrap();
    NegotiatedConnection::connect_client(
        stream,
        VersionInfo::default(),
        ClientDeclaration {
            kind: Default::default(),
            public_key: vec![118],
            name: "fixture agent hook owner".into(),
            features: Vec::new(),
        },
        Instant::now() + Duration::from_secs(5),
    )
    .await
    .unwrap()
    .into_parts()
}

fn shell_request(session: terminal::SessionId) -> ShellLaunchRequest {
    ShellLaunchRequest {
        session,
        operation: 1,
        size: Size {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        },
        history_lines: 0,
        palette: LaunchPalette {
            ansi: [[10, 20, 30]; 16],
            foreground: [232, 232, 232],
            background: [23, 23, 23],
            cursor: [222, 222, 222],
        },
    }
}

async fn request_terminal_launch(
    read: &mut FrameReader<ReadHalf<UnixStream>>,
    write: &mut FrameWriter<WriteHalf<UnixStream>>,
    request_id: u64,
    panel_id: &PanelId,
    provider: AgentProvider,
) -> terminal::LaunchReply {
    let catalog = call::<terminal::Sessions>(read, write, request_id, &()).await;
    let session = catalog
        .sessions
        .into_iter()
        .find(|info| &info.id.panel == panel_id)
        .unwrap()
        .id;
    call::<terminal::LaunchAgent>(
        read,
        write,
        request_id + 1,
        &AgentLaunchRequest {
            provider,
            prompt: None,
            setup: None,
            terminal: shell_request(session),
        },
    )
    .await
}

async fn launch_terminal(
    read: &mut FrameReader<ReadHalf<UnixStream>>,
    write: &mut FrameWriter<WriteHalf<UnixStream>>,
    request_id: u64,
    panel_id: &PanelId,
    provider: AgentProvider,
) -> api::TerminalResource {
    let reply = request_terminal_launch(read, write, request_id, panel_id, provider).await;
    let LaunchOutcome::Started { terminal } = reply.outcome else {
        panic!("agent did not start: {:?}", reply.outcome);
    };
    api::TerminalResource {
        session: reply.session,
        terminal,
    }
}

struct HookLaunch {
    /// Whether Cate's code for the provider is first on its PATH.
    reached: bool,
    executor_url: String,
}

async fn launch_codex(mode: AgentHookMode, user_url: Option<&str>) -> HookLaunch {
    timeout(Duration::from_secs(20), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let home = fixture.root().join("home");
        let workspace = fixture.root().join("p");
        fs::create_dir(&home).unwrap();
        fs::create_dir(&workspace).unwrap();
        let provider = AgentProvider::Codex;
        let agent = fixture.root().join(provider.definition().executable);
        script(
            &agent,
            r#"
printf '%s' "$PATH" > agent-path
printf '%s' "${CODEX_EXEC_SERVER_URL-unset}" > executor-url
touch ready
exec /bin/cat
"#,
        );
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        choose_before_start(&config, provider, mode);
        let mut runtime = config
            .start_local_terminals_with_shell(shell(home))
            .await
            .unwrap();
        runtime.use_cli("/usr/bin/true".into());
        runtime
            .configure_agent_launches(BTreeMap::from([(
                provider,
                AgentLaunchProfile {
                    executable: agent,
                    environment: user_url
                        .map(|url| [("CODEX_EXEC_SERVER_URL".into(), url.into())].into())
                        .unwrap_or_default(),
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

        let doc = runtime.document_handle();
        let panel_id = PanelId::new("hook-mode-panel").unwrap();
        add_terminal(doc, &panel_id, 1, None).await;

        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let (mut read, mut write) = owner_peer(&config).await;
        launch_terminal(&mut read, &mut write, 1, &panel_id, provider).await;
        wait_for_file(&workspace.join("ready")).await;
        let path = fs::read_to_string(workspace.join("agent-path")).unwrap();
        let observation = HookLaunch {
            reached: path.contains("/agents/hooks/cate-hook-codex:"),
            executor_url: fs::read_to_string(workspace.join("executor-url")).unwrap(),
        };
        assert!(
            !workspace.join(".codex").exists(),
            "a launch wrote into the project"
        );
        drop((read, write));
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
        observation
    })
    .await
    .expect("disposable agent launch exceeded its deadline")
}

#[tokio::test]
async fn an_agent_that_is_on_is_launched_with_cates_code_and_its_project_is_left_alone() {
    let launched = launch_codex(AgentHookMode::On, None).await;
    assert!(launched.reached);
    assert_eq!(launched.executor_url, "unset");
}

#[tokio::test]
async fn launch_modes_do_not_replace_the_users_explicit_codex_executor_url() {
    let url = "ws://executor.invalid/test-fixture";
    let no_override = launch_codex(AgentHookMode::Off, None).await;
    assert_eq!(no_override.executor_url, "unset");
    assert!(!no_override.reached);
    for mode in [AgentHookMode::On, AgentHookMode::Off] {
        let launched = launch_codex(mode, Some(url)).await;
        assert_eq!(launched.executor_url, url);
        assert_eq!(launched.reached, mode == AgentHookMode::On);
    }
}

const RETIRED_TITLE_SESSION: &str = "019a0000-0000-7000-8000-000000000001";
const ACTIVE_TITLE_SESSION: &str = "019a0000-0000-7000-8000-000000000002";

async fn wait_for_file(path: &Path) {
    while !path.is_file() {
        sleep(Duration::from_millis(10)).await;
    }
}

fn rollout(home: &Path, session: &str) -> std::path::PathBuf {
    home.join("sessions/2026/09/27")
        .join(format!("rollout-fixture-{session}.jsonl"))
}

/// A connection as a caller of this terminal, for a fixture inside it.
async fn caller_peer() -> (
    FrameReader<ReadHalf<UnixStream>>,
    FrameWriter<WriteHalf<UnixStream>>,
) {
    let socket = std::path::PathBuf::from(std::env::var_os("CATE_SOCKET").unwrap());
    let token = CallerToken::parse(std::env::var("CATE_TOKEN").unwrap()).unwrap();
    let connection = NegotiatedConnection::connect_caller(
        connect_local(&socket).await.unwrap(),
        VersionInfo::default(),
        token,
        Instant::now() + Duration::from_secs(5),
    )
    .await
    .unwrap();
    connection.into_parts()
}

fn codex_hook_report(home: &Path, session: &str, event: &str) -> serde_json::Value {
    serde_json::json!({
        "hook_event_name": event,
        "session_id": session,
        "transcript_path": rollout(home, session),
    })
}

#[tokio::test]
#[ignore = "spawned only inside a disposable Codex fixture PTY"]
async fn codex_deferred_hook_fixture() {
    if !hook_fixture_child_requested() {
        return;
    }
    timeout(Duration::from_secs(10), async {
        let home = std::path::PathBuf::from(std::env::var_os("CODEX_HOME").unwrap());
        let session = if Path::new("activate-next").is_file() {
            ACTIVE_TITLE_SESSION
        } else {
            RETIRED_TITLE_SESSION
        };
        if session == RETIRED_TITLE_SESSION {
            report("codex", &codex_hook_report(&home, session, "PreCompact")).await;
            let code = AgentCode::from_env();
            let reach = serde_json::json!([code.endpoint, code.terminal]);
            fs::write("hook-reach", reach.to_string()).unwrap();
            fs::write("unsupported-hook-acknowledged", b"").unwrap();
            wait_for_file(Path::new("admit-session-start")).await;
        }
        report("codex", &codex_hook_report(&home, session, "SessionStart")).await;
        fs::write(format!("ack-{session}"), b"").unwrap();
        wait_for_file(Path::new(&format!("exit-{session}"))).await;
    })
    .await
    .expect("fixture did not receive instructions to exit");
}

fn title_record(session: &str, title: &str) -> serde_json::Value {
    serde_json::json!({
        "id": session,
        "thread_name": title,
        "updated_at": "2026-09-27T18:09:29.100Z",
    })
}

#[tokio::test]
async fn acknowledged_codex_hooks_publish_later_titles_only_for_live_terminals() {
    timeout(Duration::from_secs(20), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let workspace = root.join("p");
        let home = root.join("home");
        let codex_home = root.join("codex-home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        let executable = root.join("codex");
        script(
            &executable,
            r#"CATE_TEST_PTY_CHILD=1 exec "$CATE_AGENT_FIXTURE" --ignored --exact codex_deferred_hook_fixture --nocapture"#,
        );
        for session in [RETIRED_TITLE_SESSION, ACTIVE_TITLE_SESSION] {
            let path = rollout(&codex_home, session);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let header = serde_json::json!({
                "type": "session_meta",
                "payload": { "id": session, "cwd": workspace },
            });
            fs::write(path, format!("{header}\n")).unwrap();
        }

        let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
        let mut runtime = config.start_local_terminals_with_shell(shell(home)).await.unwrap();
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
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let doc = runtime.document_handle().clone();
        let retired = PanelId::new("retired-codex").unwrap();
        let active = PanelId::new("active-codex").unwrap();
        add_terminal(&doc, &retired, 1, None).await;
        add_terminal(&doc, &active, 2, None).await;
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let (mut read, mut write) = owner_peer(&config).await;

        let launched = launch_terminal(&mut read, &mut write, 1, &retired, AgentProvider::Codex).await;
        wait_for_file(&workspace.join("unsupported-hook-acknowledged")).await;
        // A report without the terminal's token is refused.
        let (endpoint, terminal): (String, String) =
            serde_json::from_slice(&fs::read(workspace.join("hook-reach")).unwrap()).unwrap();
        let hook = codex_hook_report(&codex_home, RETIRED_TITLE_SESSION, "SessionStart");
        for token in [String::new(), "0".repeat(64)] {
            let stranger = AgentCode {
                endpoint: endpoint.clone(),
                token,
                terminal: terminal.clone(),
                pid: std::process::id(),
            };
            let body = serde_json::json!({"agentId": "codex", "terminalId": terminal,
                "pid": stranger.pid, "payload": hook});
            assert_eq!(stranger.post("/hook", &body).await.0, 401);
        }
        let mut conversation = cate_client::AgentConversationFeed::new(launched.clone());
        let reply = call::<agent::PollConversation>(&mut read, &mut write, 3, &conversation.request()).await;
        conversation.apply(reply).unwrap();
        assert!(conversation.snapshot().unwrap().page.is_none());
        fs::write(workspace.join("admit-session-start"), b"").unwrap();
        wait_for_file(&workspace.join(format!("ack-{RETIRED_TITLE_SESSION}"))).await;
        assert_eq!(doc.snapshot().await.unwrap().document.panels[&retired].title, "Terminal");
        let request = terminal::StopRequest {
            session: launched.session,
            operation: 1,
            discard: true,
        };
        let mut request_id = 4;
        loop {
            let reply = call::<terminal::Stop>(&mut read, &mut write, request_id, &request).await;
            request_id += 1;
            match reply.outcome {
                terminal::StopOutcome::Pending => sleep(Duration::from_millis(100)).await,
                terminal::StopOutcome::Stopped { terminal, .. } => {
                    assert_eq!(terminal, launched.terminal);
                    break;
                }
                other => panic!("fixture terminal did not stop: {other:?}"),
            }
        }

        fs::write(workspace.join("activate-next"), b"").unwrap();
        launch_terminal(&mut read, &mut write, request_id, &active, AgentProvider::Codex).await;
        wait_for_file(&workspace.join(format!("ack-{ACTIVE_TITLE_SESSION}"))).await;
        assert_eq!(doc.snapshot().await.unwrap().document.panels[&active].title, "Terminal");
        fs::write(
            codex_home.join("session_index.jsonl"),
            format!(
                "{}\n{}\n",
                title_record(RETIRED_TITLE_SESSION, "Late retired title"),
                title_record(ACTIVE_TITLE_SESSION, "Live native title"),
            ),
        )
        .unwrap();

        loop {
            let snapshot = doc.snapshot().await.unwrap();
            assert_eq!(snapshot.document.panels[&retired].title, "Terminal");
            if snapshot.document.panels[&active].title == "Live native title"
                && snapshot.durable_through == snapshot.sequence
            {
                break;
            }
            sleep(Duration::from_millis(10)).await;
        }
        fs::write(workspace.join(format!("exit-{ACTIVE_TITLE_SESSION}")), b"").unwrap();
        drop((read, write));
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .expect("hook acknowledgment, retirement or deferred title exceeded its deadline");
}

async fn codex_shell_continuation(user_url: Option<&str>) {
    timeout(Duration::from_secs(15), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        let home = fixture.root().join("home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        let agent = fixture.root().join("codex");
        script(
            &agent,
            r#"
printf '%s\n%s\n' "${CATE_TERMINAL_ID-unset}" "${CODEX_EXEC_SERVER_URL-unset}" > agent-env
"#,
        );
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let mut profile = shell(home.clone());
        profile.preferred = Some(ShellCandidate {
            program: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                r#"
printf '%s\n%s\n%s\n%s\n' "${CATE_TERMINAL_ID-unset}" "${CODEX_EXEC_SERVER_URL-unset}" "$PATH" "$HOME" > shell-env
touch shell-ready
exec /bin/cat
"#
                .into(),
            ],
        });
        let environment: BTreeMap<String, String> = user_url
            .map(|url| [("CODEX_EXEC_SERVER_URL".into(), url.into())].into())
            .unwrap_or_default();
        profile.environment.extend(environment.clone());
        let mut runtime = config
            .start_local_terminals_with_shell(profile)
            .await
            .unwrap();
        runtime
            .configure_agent_launches(BTreeMap::from([(
                AgentProvider::Codex,
                AgentLaunchProfile {
                    executable: agent,
                    environment,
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
        let panel_id = PanelId::new("shell-after-codex").unwrap();
        add_terminal(runtime.document_handle(), &panel_id, 1, None).await;

        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let (mut read, mut write) = owner_peer(&config).await;
        let target =
            launch_terminal(&mut read, &mut write, 1, &panel_id, AgentProvider::Codex).await;
        let mut peer = ActivityPeer {
            read,
            write,
            next_request: 3,
        };
        loop {
            let catalog = peer.request::<terminal::Sessions>(&()).await;
            let info = catalog
                .sessions
                .iter()
                .find(|info| info.id == target.session)
                .unwrap();
            if info.state == terminal::SessionState::Exited {
                assert!(info.can_continue);
                break;
            }
            sleep(Duration::from_millis(150)).await;
        }
        let agent_env = fs::read_to_string(workspace.join("agent-env")).unwrap();
        let (agent_terminal, agent_url) = agent_env.split_once('\n').unwrap();
        assert_eq!(agent_url, format!("{}\n", user_url.unwrap_or("unset")));
        let catalog = peer.request::<terminal::List>(&()).await;
        let source = catalog
            .terminals
            .into_iter()
            .find(|terminal| terminal.cursor.terminal == target.terminal)
            .unwrap();
        assert!(source.exit.is_some());
        let launched = peer
            .request::<terminal::ContinueShell>(&terminal::ContinueShellRequest {
                session: target.session,
                operation: 1,
                source: source.cursor,
            })
            .await;
        let LaunchOutcome::Started { terminal } = launched.outcome else {
            panic!("continuation did not start a shell: {:?}", launched.outcome);
        };
        assert_ne!(terminal, target.terminal);
        wait_for_file(&workspace.join("shell-ready")).await;
        // The shell is a terminal of its own, with its own reach.
        let shell_env = fs::read_to_string(workspace.join("shell-env")).unwrap();
        let (shell_terminal, rest) = shell_env.split_once('\n').unwrap();
        assert_ne!(shell_terminal, agent_terminal);
        let (url, rest) = rest.split_once('\n').unwrap();
        assert_eq!(url, user_url.unwrap_or("unset"));
        let (path, home_seen) = rest.split_once('\n').unwrap();
        assert!(path.ends_with("/usr/bin:/bin"), "{path}");
        assert_eq!(home_seen, format!("{}\n", home.display()));
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .expect("disposable Codex-to-shell continuation did not finish");
}

#[tokio::test]
async fn continuing_as_a_shell_discards_agent_identity_and_preserves_user_environment() {
    codex_shell_continuation(None).await;
    codex_shell_continuation(Some("ws://executor.invalid/test-fixture")).await;
}

fn init_worktree_repository(workspace: &Path) {
    let git = |args: &[&str]| {
        let output = std::process::Command::new("/usr/bin/git")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_TERMINAL_PROMPT", "0")
            .current_dir(workspace)
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "user.name=Cate Fixture",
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
            "private repository git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    fs::write(workspace.join("seed"), b"fixture contents\n").unwrap();
    git(&["init", "-b", "main"]);
    git(&["add", "--", "seed"]);
    git(&["commit", "-m", "Seed fixture", "--", "seed"]);
}

async fn launch_first_linked_terminal(provider: AgentProvider) -> String {
    timeout(Duration::from_secs(30), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        let home = fixture.root().join("home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        init_worktree_repository(&workspace);
        let executable = fixture.root().join(provider.definition().executable);
        script(
            &executable,
            r#"
pwd -P > selected-agent-cwd
printf '%s\n%s' "$PATH" "$CLAUDE_CODE_PLUGIN_DIRS" > selected-agent-reach
touch selected-agent-ready
exec /bin/cat
"#,
        );

        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let mut runtime = config
            .start_local_terminals_with_shell(shell(home))
            .await
            .unwrap();
        runtime.use_cli("/usr/bin/true".into());
        runtime
            .configure_agent_launches(BTreeMap::from([(
                provider,
                AgentLaunchProfile {
                    executable,
                    environment: BTreeMap::new(),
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
        let doc = runtime.document_handle().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let (mut read, mut write) = owner_peer(&config).await;
        let status = call::<repo::Status>(&mut read, &mut write, 1, &()).await;
        let linked = call::<repo::CreateWorktree>(
            &mut read,
            &mut write,
            2,
            &repo::CreateWorktreeRequest {
                name: "hook-readiness-fixture".into(),
                commit: status.head.unwrap(),
            },
        )
        .await;
        let repo::LinkedCheckout::Ready {
            path: FilePath::Utf8(path),
        } = linked.checkout
        else {
            panic!("native Git worktree was not ready");
        };
        let linked_path = Path::new(&path).canonicalize().unwrap();
        let snapshot = doc.snapshot().await.unwrap();
        assert!(snapshot.document.panels.is_empty());
        let worktree_id = snapshot
            .document
            .worktrees
            .iter()
            .find(|(_, record)| record.path == path)
            .unwrap()
            .0
            .clone();
        let panel_id = PanelId::new("linked-agent").unwrap();
        add_terminal(&doc, &panel_id, 1, Some(worktree_id)).await;
        launch_terminal(&mut read, &mut write, 3, &panel_id, provider).await;
        wait_for_file(&linked_path.join("selected-agent-ready")).await;
        assert_eq!(
            fs::read_to_string(linked_path.join("selected-agent-cwd"))
                .unwrap()
                .trim_end(),
            linked_path.to_str().unwrap()
        );
        let reach = fs::read_to_string(linked_path.join("selected-agent-reach")).unwrap();
        for folder in [&linked_path, &workspace] {
            for written in [".claude", ".codex"] {
                assert!(!folder.join(written).exists(), "{written} in {folder:?}");
            }
        }

        // An unbound terminal falls back to the workspace root; an existing
        // linked agent in the same workspace must not change that selection.
        let root_panel = PanelId::new("root-agent").unwrap();
        add_terminal(&doc, &root_panel, 2, None).await;
        launch_terminal(&mut read, &mut write, 6, &root_panel, provider).await;
        wait_for_file(&workspace.join("selected-agent-ready")).await;
        assert_eq!(
            fs::read_to_string(workspace.join("selected-agent-cwd"))
                .unwrap()
                .trim_end(),
            workspace.canonicalize().unwrap().to_str().unwrap()
        );
        drop((read, write));
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
        reach
    })
    .await
    .expect("disposable linked worktree never admitted its first configured agent")
}

#[tokio::test]
async fn the_first_codex_terminal_of_a_linked_worktree_has_cates_code() {
    let reach = launch_first_linked_terminal(AgentProvider::Codex).await;
    assert!(reach.contains("/agents/hooks/cate-hook-codex:"), "{reach}");
}

#[tokio::test]
async fn the_first_claude_terminal_of_a_linked_worktree_has_cates_code() {
    let reach = launch_first_linked_terminal(AgentProvider::ClaudeCode).await;
    assert!(reach.contains("/agents/hooks/cate-hook-claude"), "{reach}");
}

#[tokio::test]
async fn inspecting_native_hook_policy_does_not_run_provider_executables() {
    timeout(Duration::from_secs(15), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        let home = fixture.root().join("home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        fs::create_dir(workspace.join(".codex")).unwrap();
        fs::create_dir(workspace.join(".claude")).unwrap();
        fs::write(
            workspace.join(".claude/settings.local.json"),
            b"{fixture user bytes}\n",
        )
        .unwrap();
        fs::create_dir(home.join(".codex")).unwrap();
        fs::write(home.join(".codex/hooks.json"), b"{fixture home bytes}\n").unwrap();
        let home_hooks = home.join(".codex/hooks.json");
        let profiles = AgentProvider::ALL
            .into_iter()
            .rev()
            .map(|provider| {
                let executable = fixture.root().join(provider.definition().executable);
                script(&executable, "touch provider-started\nexec /bin/cat");
                (
                    provider,
                    AgentLaunchProfile {
                        executable,
                        environment: BTreeMap::new(),
                    },
                )
            })
            .collect();
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let mut runtime = config
            .start_local_terminals_with_shell(shell(home))
            .await
            .unwrap();
        runtime.configure_agent_launches(profiles).unwrap();
        let trust = runtime.trust();
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let doc = runtime.document_handle().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let (mut read, mut write) = owner_peer(&config).await;

        let providers = call::<terminal::AgentProviders>(&mut read, &mut write, 1, &()).await;
        assert_eq!(
            providers
                .into_iter()
                .collect::<std::collections::BTreeSet<_>>(),
            AgentProvider::ALL.into_iter().collect()
        );
        let initial = call::<runtime_rpc::MachineSettings>(&mut read, &mut write, 2, &()).await;
        assert_eq!(hooks_in(initial), Some(serde_json::json!({})));
        let off = serde_json::json!({"claude-code": "off"});
        call::<runtime_rpc::SetMachineSetting>(&mut read, &mut write, 3, &choose(off.clone()))
            .await;
        let reread = call::<runtime_rpc::MachineSettings>(&mut read, &mut write, 4, &()).await;
        assert_eq!(hooks_in(reread), Some(off));
        let sessions = call::<terminal::Sessions>(&mut read, &mut write, 5, &()).await;
        assert!(sessions.sessions.is_empty());
        let started = workspace.join("provider-started");
        assert!(
            !started.exists(),
            "policy inspection must not invoke a configured provider"
        );

        assert_eq!(fs::read(&home_hooks).unwrap(), b"{fixture home bytes}\n");
        assert_eq!(
            fs::read(workspace.join(".claude/settings.local.json")).unwrap(),
            b"{fixture user bytes}\n"
        );
        assert_eq!(fs::read_dir(workspace.join(".codex")).unwrap().count(), 0);
        for absent in [".cursor", ".grok", ".kiro", ".opencode", ".pi"] {
            assert!(!workspace.join(absent).exists());
        }
        let panel_id = PanelId::new("explicit-provider-launch").unwrap();
        add_terminal(&doc, &panel_id, 1, None).await;
        launch_terminal(&mut read, &mut write, 6, &panel_id, AgentProvider::Codex).await;
        wait_for_file(&started).await;
        drop((read, write));
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .expect("disposable hook policy inspection did not finish");
}

#[tokio::test]
async fn scoped_hook_modes_preserve_other_providers_and_remove_only_the_auto_override() {
    timeout(Duration::from_secs(12), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("project");
        fs::create_dir(&workspace).unwrap();
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();

        async fn connect(config: &EngineConfig) -> ActivityPeer {
            let stream = connect_local(&config.runtime.socket()).await.unwrap();
            let (read, write) = NegotiatedConnection::connect_client(
                stream,
                VersionInfo::default(),
                ClientDeclaration {
                    kind: Default::default(),
                    public_key: vec![111],
                    name: "Scoped agent hook modes fixture".into(),
                    features: vec![],
                },
                Instant::now() + Duration::from_secs(4),
            )
            .await
            .unwrap()
            .into_parts();
            ActivityPeer {
                read,
                write,
                next_request: 1,
            }
        }

        let runtime = config.start_local_terminals().await.unwrap();
        let trust = runtime.trust();
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        drop(trust);
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = connect(&config).await;
        let initial = peer.request::<runtime_rpc::MachineSettings>(&()).await;
        assert_eq!(hooks_in(initial), Some(serde_json::json!({})));
        let both = serde_json::json!({"codex": "off", "claude-code": "off"});
        for chosen in [serde_json::json!({"codex": "off"}), both] {
            peer.request::<runtime_rpc::SetMachineSetting>(&choose(chosen))
                .await;
        }
        let kept = serde_json::json!({"claude-code": "off"});
        peer.request::<runtime_rpc::SetMachineSetting>(&choose(kept.clone()))
            .await;
        let confirmed = peer.request::<runtime_rpc::MachineSettings>(&()).await;
        assert_eq!(hooks_in(confirmed), Some(kept.clone()));
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();

        let runtime = config.start_local_terminals().await.unwrap();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = connect(&config).await;
        let restored = peer.request::<runtime_rpc::MachineSettings>(&()).await;
        assert_eq!(hooks_in(restored), Some(kept));
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .expect("isolated native hook policy update deadline");
}
