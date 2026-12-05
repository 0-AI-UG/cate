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
#[path = "phase2_agent_hooks/cursor_attachment.rs"]
mod cursor_attachment;
#[path = "phase2_agent_hooks/edit_cursor.rs"]
mod edit_cursor;
#[path = "phase2_agent_hooks/edit_store.rs"]
mod edit_store;
#[path = "phase2_agent_hooks/edit_turn.rs"]
mod edit_turn;
#[path = "phase2_agent_hooks/hook_receipts.rs"]
mod hook_receipts;
#[path = "phase2_agent_hooks/kiro_interrupt.rs"]
mod kiro_interrupt;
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
#[path = "phase2_agent_hooks/stamp_kiro.rs"]
mod stamp_kiro;
#[path = "phase2_agent_hooks/stamp_pi.rs"]
mod stamp_pi;
#[path = "phase2_agent_hooks/status_integration.rs"]
mod status_integration;
#[path = "phase2_agent_hooks/terminal_lifecycle.rs"]
mod terminal_lifecycle;
#[path = "phase2_agent_hooks/terminal_steps.rs"]
mod terminal_steps;

use cate_engine::{
    AgentLaunchProfile, DocumentHandle, EngineConfig, ShellCandidate, TerminalShellProfile,
};
use cate_model::{
    AgentHookMode, AgentProvider, Batch, ClientId, DockId, Operation, Panel, PanelId, PanelKind,
    PlacementTarget, WindowId, WorktreeId,
};
use cate_protocol::{
    CallerToken, ClientDeclaration, DocumentMutation, Message, OperationKey, Reply, RpcErrorCode,
    RpcMethod, VersionInfo,
    agent_rpc::{self as agent, HookModeChange},
    external_api as api,
    file_rpc::FilePath,
    repository_rpc as repo,
    terminal_rpc::{
        self as terminal, AgentLaunchRequest, LaunchOutcome, LaunchPalette, ShellLaunchRequest,
    },
    terminal_screen::Size,
    trust_rpc::TrustChange,
};
use cate_test_support::TestRun;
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
fn hook_fixture_child_requested() -> bool {
    std::env::var_os("CATE_TEST_PTY_CHILD").as_deref() == Some(std::ffi::OsStr::new("1"))
        && std::env::args_os().any(|arg| arg == "--exact")
}

fn script(path: &Path, body: &str) {
    fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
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
    let stack = DockId::new("main").unwrap();
    let target = if initial.document.panels.is_empty() {
        PlacementTarget::Window {
            window: WindowId::main(),
            stack,
        }
    } else {
        PlacementTarget::Tab { stack, index: 1 }
    };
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
    configured_before_launch: bool,
    hook_file: Option<String>,
    provider: String,
    executor_url: String,
}

enum HookWorkspace {
    Project,
    ProjectWithProviderFolder,
    ProjectInHome,
    TerminalHome,
}

async fn launch_codex(mode: AgentHookMode, user_url: Option<&str>) -> HookLaunch {
    launch_hook_fixture(AgentProvider::Codex, HookWorkspace::Project, mode, user_url).await
}

async fn launch_hook_fixture(
    provider: AgentProvider,
    location: HookWorkspace,
    mode: AgentHookMode,
    user_url: Option<&str>,
) -> HookLaunch {
    timeout(Duration::from_secs(20), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let home = fixture.root().join("home");
        let workspace = match location {
            HookWorkspace::Project | HookWorkspace::ProjectWithProviderFolder => {
                fixture.root().join("p")
            }
            HookWorkspace::ProjectInHome => home.join("code/project"),
            HookWorkspace::TerminalHome => home.clone(),
        };
        fs::create_dir(&home).unwrap();
        fs::create_dir_all(&workspace).unwrap();
        let hook_path = workspace.join(match provider {
            AgentProvider::Codex => ".codex/hooks.json",
            AgentProvider::OpenCode => ".opencode/plugin/cate-hook.js",
            _ => unreachable!("this fixture launches Codex and OpenCode"),
        });
        let custom_plugin = hook_path.with_file_name("user.js");
        if matches!(location, HookWorkspace::ProjectWithProviderFolder) {
            fs::create_dir_all(hook_path.parent().unwrap()).unwrap();
            fs::write(&custom_plugin, b"// user plugin\n").unwrap();
        }
        let agent = fixture.root().join(provider.definition().executable);
        let bridge = fixture.root().join("fixture cate");
        script(
            &agent,
            r#"
printf '%s' "${CATE_AGENT_PROVIDER-unset}" > current-provider
printf '%s' "${CODEX_EXEC_SERVER_URL-unset}" > executor-url
touch ready
exec /bin/cat
"#,
        );
        script(&bridge, "exit 0");
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let shell = shell(home);
        let mut runtime = config
            .start_local_terminals_with_shell(shell)
            .await
            .unwrap();
        runtime
            .configure_agent_launches(BTreeMap::from([(
                provider,
                AgentLaunchProfile {
                    executable: agent,
                    environment: user_url
                        .map(|url| [("CODEX_EXEC_SERVER_URL".into(), url.into())].into())
                        .unwrap_or_default(),
                    hook_bridge: Some(bridge),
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
        let expected = trust.agent_hook_policy().await.unwrap().cursor;
        let policy = trust
            .set_agent_hook_mode(HookModeChange {
                expected,
                provider,
                mode,
            })
            .await
            .unwrap();
        let configured_before_launch = policy.overrides.get(&provider) == Some(&mode);
        assert!(!hook_path.exists());

        let doc = runtime.document_handle();
        let panel_id = PanelId::new("hook-mode-panel").unwrap();
        add_terminal(doc, &panel_id, 1, None).await;

        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let (mut read, mut write) = owner_peer(&config).await;
        launch_terminal(&mut read, &mut write, 1, &panel_id, provider).await;
        while !workspace.join("ready").is_file() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let observation = HookLaunch {
            configured_before_launch,
            hook_file: match fs::read_to_string(hook_path) {
                Ok(content) => Some(content),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => panic!("read installed workspace hook file: {error}"),
            },
            provider: fs::read_to_string(workspace.join("current-provider")).unwrap(),
            executor_url: fs::read_to_string(workspace.join("executor-url")).unwrap(),
        };
        if matches!(location, HookWorkspace::ProjectWithProviderFolder) {
            assert_eq!(fs::read(custom_plugin).unwrap(), b"// user plugin\n");
        }
        drop((read, write));
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
        observation
    })
    .await
    .expect("disposable agent launch exceeded its deadline")
}

#[tokio::test]
async fn an_on_override_is_present_before_launch_and_installs_hooks_in_a_fresh_workspace() {
    let launched = launch_codex(AgentHookMode::On, None).await;
    assert!(launched.configured_before_launch);
    assert_eq!(launched.provider, "codex");
    assert_eq!(launched.executor_url, "");
    let hooks = launched.hook_file.unwrap();
    assert!(hooks.contains("SessionStart"));
    assert!(hooks.contains("fixture cate"));
}

#[tokio::test]
#[ignore = "gap: legacy-auto-hooks-without-folder"]
async fn auto_mode_skips_hook_publication_when_the_provider_config_folder_is_absent() {
    let launched = launch_codex(AgentHookMode::Auto, None).await;
    assert!(!launched.configured_before_launch);
    assert!(
        launched.hook_file.is_none(),
        "Auto may launch Codex without installing hooks into an unused workspace"
    );
}

#[tokio::test]
async fn launch_modes_do_not_replace_the_users_explicit_codex_executor_url() {
    let url = "ws://executor.invalid/test-fixture";
    let no_override = launch_codex(AgentHookMode::Off, None).await;
    assert_eq!(no_override.executor_url, "unset");
    assert!(no_override.hook_file.is_none());
    for mode in [AgentHookMode::Auto, AgentHookMode::On, AgentHookMode::Off] {
        let launched = launch_codex(mode, Some(url)).await;
        assert_eq!(launched.executor_url, url);
        if mode == AgentHookMode::Off {
            assert!(launched.hook_file.is_none());
            assert_eq!(launched.provider, "unset");
        }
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

async fn hook_peer() -> (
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

fn codex_hook_report(home: &Path, session: &str, event: &str) -> api::AgentHookReport {
    let payload = serde_json::json!({
        "hook_event_name": event,
        "session_id": session,
        "transcript_path": rollout(home, session),
    });
    api::AgentHookReport {
        payload: payload.as_object().unwrap().clone(),
    }
}

async fn assert_hook_is_refused(
    connection: NegotiatedConnection<UnixStream>,
    request: &api::AgentHookReport,
) {
    let (mut read, mut write) = connection.into_parts();
    write
        .enqueue(&Frame::Control(
            api::ReportAgentHook::request(1, request).unwrap(),
        ))
        .unwrap();
    if let Err(error) = write.flush().await {
        assert!(matches!(
            error.kind(),
            std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::ConnectionReset
        ));
        return;
    }
    match read.next_frame().await {
        Ok(None) => {}
        Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => {}
        Ok(Some(Frame::Control(Message::Response {
            id: 1,
            reply: Reply::Error(error),
        }))) => {
            assert!(matches!(
                error.code,
                RpcErrorCode::Unauthorized | RpcErrorCode::MethodNotFound
            ));
        }
        other => panic!("a request without an admitted hook caller was not refused: {other:?}"),
    }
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
        let (mut read, mut write) = hook_peer().await;
        let mut request_id = 1;
        if session == RETIRED_TITLE_SESSION {
            call::<api::ReportAgentHook>(
                &mut read,
                &mut write,
                request_id,
                &codex_hook_report(&home, session, "PreCompact"),
            )
            .await;
            fs::write("unsupported-hook-acknowledged", b"").unwrap();
            wait_for_file(Path::new("admit-session-start")).await;
            request_id += 1;
        }
        call::<api::ReportAgentHook>(
            &mut read,
            &mut write,
            request_id,
            &codex_hook_report(&home, session, "SessionStart"),
        )
        .await;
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
        let hook = codex_hook_report(&codex_home, RETIRED_TITLE_SESSION, "SessionStart");
        let socket = config.runtime.socket();
        let without_token = NegotiatedConnection::connect(
            connect_local(&socket).await.unwrap(),
            VersionInfo::default(),
            Instant::now() + Duration::from_secs(5),
        )
        .await
        .unwrap();
        assert_hook_is_refused(without_token, &hook).await;
        let unknown_token = NegotiatedConnection::connect_caller(
            connect_local(&socket).await.unwrap(),
            VersionInfo::default(),
            CallerToken::from_bytes([0; 32]),
            Instant::now() + Duration::from_secs(5),
        )
        .await
        .unwrap();
        assert_hook_is_refused(unknown_token, &hook).await;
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

const CURSOR_TITLE_SESSION: &str = "12345678-1234-4123-8123-123456789abc";
const CURSOR_NATIVE_TITLE: &str = "A native Cursor project";

fn cursor_transcript(cursor_home: &Path) -> std::path::PathBuf {
    cursor_home
        .join("projects/project/agent-transcripts")
        .join(CURSOR_TITLE_SESSION)
        .join(format!("{CURSOR_TITLE_SESSION}.jsonl"))
}

#[tokio::test]
#[ignore = "spawned only inside a disposable Cursor fixture PTY"]
async fn cursor_title_hook_fixture() {
    if !hook_fixture_child_requested() {
        return;
    }
    timeout(Duration::from_secs(8), async {
        let home = std::path::PathBuf::from(std::env::var_os("CURSOR_DATA_DIR").unwrap());
        let (mut read, mut write) = hook_peer().await;
        let payload = serde_json::json!({
            "hook_event_name": "beforeSubmitPrompt",
            "conversation_id": CURSOR_TITLE_SESSION,
            "workspace_roots": [std::env::current_dir().unwrap()],
            "transcript_path": cursor_transcript(&home),
        });
        call::<api::ReportAgentHook>(
            &mut read,
            &mut write,
            1,
            &api::AgentHookReport {
                payload: payload.as_object().unwrap().clone(),
            },
        )
        .await;
        fs::write("cursor-title-hook-acknowledged", b"").unwrap();
        wait_for_file(Path::new("cursor-title-fixture-done")).await;
    })
    .await
    .expect("disposable Cursor fixture did not finish");
}

enum CursorObservation {
    NativeTitle,
    IgnoredInterruptMarker,
}

async fn observe_cursor_hook(observation: CursorObservation) -> bool {
    timeout(Duration::from_secs(15), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let workspace = root.join("p");
        let home = root.join("home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        let cursor_home = home.join(".cursor");
        let transcript = cursor_transcript(&cursor_home);
        fs::create_dir_all(transcript.parent().unwrap()).unwrap();
        let message = serde_json::json!({
            "role": "user",
            "message": { "content": "Cursor title fixture prompt" },
        });
        fs::write(&transcript, format!("{message}\n")).unwrap();
        let metadata = cursor_home
            .join("chats/0123456789abcdef0123456789abcdef")
            .join(CURSOR_TITLE_SESSION)
            .join("meta.json");
        fs::create_dir_all(metadata.parent().unwrap()).unwrap();
        fs::write(
            metadata,
            serde_json::json!({
                "schemaVersion": 1,
                "hasConversation": true,
                "title": CURSOR_NATIVE_TITLE,
                "cwd": workspace,
            })
            .to_string(),
        )
        .unwrap();

        let executable = root.join("cursor-agent");
        script(
            &executable,
            r#"CATE_TEST_PTY_CHILD=1 exec "$CATE_AGENT_FIXTURE" --ignored --exact cursor_title_hook_fixture --nocapture"#,
        );
        let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
        let mut runtime = config
            .start_local_terminals_with_shell(shell(home))
            .await
            .unwrap();
        runtime
            .configure_agent_launches(BTreeMap::from([(
                AgentProvider::Cursor,
                AgentLaunchProfile {
                    executable,
                    environment: BTreeMap::from([
                        (
                            "CURSOR_DATA_DIR".into(),
                            cursor_home.to_str().unwrap().into(),
                        ),
                        (
                            "CATE_AGENT_FIXTURE".into(),
                            std::env::current_exe().unwrap().to_str().unwrap().into(),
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
        let doc = runtime.document_handle().clone();
        let panel_id = PanelId::new("cursor-title").unwrap();
        add_terminal(&doc, &panel_id, 1, None).await;

        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let (mut read, mut write) = owner_peer(&config).await;
        let target =
            launch_terminal(&mut read, &mut write, 1, &panel_id, AgentProvider::Cursor).await;
        wait_for_file(&workspace.join("cursor-title-hook-acknowledged")).await;
        let mut conversation = cate_client::AgentConversationFeed::new(target.clone());
        let update =
            call::<agent::PollConversation>(&mut read, &mut write, 3, &conversation.request())
                .await;
        conversation.apply(update).unwrap();
        let page = conversation.snapshot().unwrap().page.as_ref().unwrap();
        assert_eq!(page.provider, AgentProvider::Cursor);
        assert_eq!(page.provider_session, CURSOR_TITLE_SESSION);
        assert_eq!(page.messages[0].text, "Cursor title fixture prompt");

        let mut peer = ActivityPeer {
            read,
            write,
            next_request: 4,
        };
        let observed = match observation {
            CursorObservation::NativeTitle => timeout(Duration::from_secs(3), async {
                loop {
                    let snapshot = doc.snapshot().await.unwrap();
                    if snapshot.document.panels[&panel_id].title == CURSOR_NATIVE_TITLE
                        && snapshot.sequence == snapshot.durable_through
                    {
                        break;
                    }
                    sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .is_ok(),
            CursorObservation::IgnoredInterruptMarker => {
                use std::io::Write;
                let running = peer.request::<agent::Activity>(&()).await;
                let entry = running.entries.iter().find(|entry| entry.terminal == target.terminal).unwrap();
                assert_eq!(entry.provider, AgentProvider::Cursor);
                assert_eq!(entry.status, cate_model::AgentStatus::Running);
                let mut file = fs::OpenOptions::new().append(true).open(transcript).unwrap();
                writeln!(file, "{}", serde_json::json!({
                    "type": "user",
                    "sessionId": CURSOR_TITLE_SESSION,
                    "message": {"content": [{"type": "text", "text": "[Request interrupted by user]"}]},
                })).unwrap();
                drop(file);
                sleep(Duration::from_millis(650)).await;
                peer.request::<agent::Activity>(&()).await == running
            }
        };
        fs::write(workspace.join("cursor-title-fixture-done"), b"").unwrap();
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
        observed
    })
    .await
    .expect("disposable Cursor runtime did not finish its hook observation")
}

#[tokio::test]
async fn the_cursor_submit_hook_does_not_watch_for_claude_transcript_interrupts() {
    assert!(
        observe_cursor_hook(CursorObservation::IgnoredInterruptMarker).await,
        "an ordinary Cursor transcript append must not finish the running Cursor turn"
    );
}

#[tokio::test]
#[ignore = "gap: legacy-cursor-native-title-not-projected"]
async fn the_cursor_submit_hook_publishes_the_native_chat_title() {
    assert!(
        observe_cursor_hook(CursorObservation::NativeTitle).await,
        "an authenticated Cursor prompt admitted the matching transcript but did not project its native chat title"
    );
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
printf '%s\n%s\n' "${CATE_AGENT_PROVIDER-unset}" "${CODEX_EXEC_SERVER_URL-unset}" > agent-env
"#,
        );
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let mut profile = shell(home.clone());
        profile.preferred = Some(ShellCandidate {
            program: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                r#"
printf '%s\n%s\n%s\n%s\n' "${CATE_AGENT_PROVIDER-unset}" "${CODEX_EXEC_SERVER_URL-unset}" "$PATH" "$HOME" > shell-env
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
        let panel_id = PanelId::new("shell-after-codex").unwrap();
        add_terminal(runtime.document_handle(), &panel_id, 1, None).await;

        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let (mut read, mut write) = owner_peer(&config).await;
        let target =
            launch_terminal(&mut read, &mut write, 1, &panel_id, AgentProvider::Codex).await;
        let mut request_id = 3;
        loop {
            let catalog = call::<terminal::Sessions>(&mut read, &mut write, request_id, &()).await;
            request_id += 1;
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
        assert_eq!(agent_env, format!("codex\n{}\n", user_url.unwrap_or("")));
        let catalog = call::<terminal::List>(&mut read, &mut write, request_id, &()).await;
        let source = catalog
            .terminals
            .into_iter()
            .find(|terminal| terminal.cursor.terminal == target.terminal)
            .unwrap();
        assert!(source.exit.is_some());
        let launched = call::<terminal::ContinueShell>(
            &mut read,
            &mut write,
            request_id + 1,
            &terminal::ContinueShellRequest {
                session: target.session,
                operation: 1,
                source: source.cursor,
            },
        )
        .await;
        let LaunchOutcome::Started { terminal } = launched.outcome else {
            panic!("continuation did not start a shell: {:?}", launched.outcome);
        };
        assert_ne!(terminal, target.terminal);
        wait_for_file(&workspace.join("shell-ready")).await;
        assert_eq!(
            fs::read_to_string(workspace.join("shell-env")).unwrap(),
            format!(
                "unset\n{}\n/usr/bin:/bin\n{}\n",
                user_url.unwrap_or("unset"),
                home.display()
            )
        );
        drop((read, write));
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

#[tokio::test]
#[ignore = "gap: legacy-native-hooks-write-at-terminal-home-root"]
async fn forcing_codex_hooks_leaves_the_injected_terminal_home_untouched() {
    let project = launch_hook_fixture(
        AgentProvider::Codex,
        HookWorkspace::ProjectInHome,
        AgentHookMode::On,
        None,
    )
    .await;
    assert!(project.hook_file.unwrap().contains("SessionStart"));
    let home = launch_hook_fixture(
        AgentProvider::Codex,
        HookWorkspace::TerminalHome,
        AgentHookMode::On,
        None,
    )
    .await;
    assert!(
        home.hook_file.is_none(),
        "forcing workspace hooks must not write a global Codex hook file when the workspace is the injected terminal home"
    );
}

#[tokio::test]
#[ignore = "gap: legacy-auto-hooks-without-folder"]
async fn opencode_auto_mode_only_installs_the_plugin_for_a_used_workspace() {
    let provider = AgentProvider::OpenCode;
    let on = launch_hook_fixture(provider, HookWorkspace::Project, AgentHookMode::On, None).await;
    assert!(
        on.hook_file
            .unwrap()
            .starts_with("// cate-hook generated by Cate for opencode")
    );
    let off = launch_hook_fixture(
        provider,
        HookWorkspace::ProjectWithProviderFolder,
        AgentHookMode::Off,
        None,
    )
    .await;
    assert!(off.hook_file.is_none());
    let present = launch_hook_fixture(
        provider,
        HookWorkspace::ProjectWithProviderFolder,
        AgentHookMode::Auto,
        None,
    )
    .await;
    assert!(
        present
            .hook_file
            .unwrap()
            .starts_with("// cate-hook generated by Cate for opencode")
    );
    let absent =
        launch_hook_fixture(provider, HookWorkspace::Project, AgentHookMode::Auto, None).await;
    assert_eq!(absent.provider, "opencode");
    assert!(
        absent.hook_file.is_none(),
        "OpenCode Auto installed a workspace plugin despite no existing .opencode folder"
    );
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

async fn launch_first_linked_terminal(
    provider: AgentProvider,
    mode: AgentHookMode,
    base_has_provider_folder: bool,
) -> Option<String> {
    timeout(Duration::from_secs(30), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        let home = fixture.root().join("home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        init_worktree_repository(&workspace);
        let hook_relative = match provider {
            AgentProvider::ClaudeCode => Path::new(".claude/settings.local.json"),
            AgentProvider::Codex => Path::new(".codex/hooks.json"),
            _ => unreachable!("linked fixture runs Claude Code and Codex"),
        };
        let base_hook = workspace.join(hook_relative);
        if base_has_provider_folder {
            fs::create_dir(base_hook.parent().unwrap()).unwrap();
        }
        let executable = fixture.root().join(provider.definition().executable);
        script(
            &executable,
            &format!(
                r#"
pwd -P > selected-agent-cwd
if test -f '{}'; then
    printf present > selected-agent-hook
else
    printf absent > selected-agent-hook
fi
touch selected-agent-ready
exec /bin/cat
"#,
                hook_relative.display()
            ),
        );
        let bridge = fixture.root().join("fixture cate");
        script(&bridge, "exit 0");

        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let mut runtime = config
            .start_local_terminals_with_shell(shell(home))
            .await
            .unwrap();
        runtime
            .configure_agent_launches(BTreeMap::from([(
                provider,
                AgentLaunchProfile {
                    executable,
                    environment: BTreeMap::new(),
                    hook_bridge: Some(bridge),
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
        let expected = trust.agent_hook_policy().await.unwrap().cursor;
        let policy = trust
            .set_agent_hook_mode(HookModeChange {
                expected,
                provider,
                mode,
            })
            .await
            .unwrap();
        assert_eq!(
            policy.overrides.get(&provider).copied(),
            (mode != AgentHookMode::Auto).then_some(mode)
        );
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
        let linked_hook = linked_path.join(hook_relative);
        assert!(!linked_hook.parent().unwrap().exists());
        assert!(!linked_hook.exists() && !base_hook.exists());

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
        let installed = match fs::read_to_string(linked_hook) {
            Ok(content) => Some(content),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => panic!("read installed linked-worktree hooks: {error}"),
        };
        let observed_at_launch =
            fs::read_to_string(linked_path.join("selected-agent-hook")).unwrap();
        assert_eq!(
            observed_at_launch,
            if installed.is_some() {
                "present"
            } else {
                "absent"
            }
        );
        for unrelated in [".claude", ".codex", ".cursor", ".kiro"] {
            if hook_relative.parent() != Some(Path::new(unrelated)) {
                assert!(!linked_path.join(unrelated).exists());
            }
        }
        assert!(!base_hook.exists());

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
        installed
    })
    .await
    .expect("disposable linked worktree never admitted its first configured agent")
}

#[tokio::test]
async fn codex_hooks_set_to_on_are_available_for_the_first_terminal_in_a_linked_worktree() {
    let installed =
        launch_first_linked_terminal(AgentProvider::Codex, AgentHookMode::On, false).await;
    assert!(installed.unwrap().contains("SessionStart"));
}

#[tokio::test]
async fn a_base_provider_folder_supplies_auto_hooks_to_the_first_linked_claude_terminal() {
    let hooks =
        launch_first_linked_terminal(AgentProvider::ClaudeCode, AgentHookMode::Auto, true).await;
    assert!(
        hooks
            .expect("the private linked terminal must start with prepared hooks")
            .contains("SessionStart")
    );
}

#[tokio::test]
#[ignore = "gap: legacy-auto-hooks-without-folder"]
async fn linked_claude_auto_mode_requires_a_provider_folder_in_at_least_one_checkout() {
    let provider = AgentProvider::ClaudeCode;
    let inherited = launch_first_linked_terminal(provider, AgentHookMode::Auto, true).await;
    assert!(inherited.unwrap().contains("SessionStart"));
    let absent = launch_first_linked_terminal(provider, AgentHookMode::Auto, false).await;
    assert!(
        absent.is_none(),
        "native Claude Auto injected into the linked worktree even though neither checkout had a .claude folder"
    );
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
                        hook_bridge: None,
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
        let policy = call::<agent::HookPolicy>(&mut read, &mut write, 2, &()).await;
        assert!(policy.overrides.is_empty());
        let changed = call::<agent::SetHookMode>(
            &mut read,
            &mut write,
            3,
            &HookModeChange {
                expected: policy.cursor,
                provider: AgentProvider::ClaudeCode,
                mode: AgentHookMode::Off,
            },
        )
        .await;
        let reread = call::<agent::HookPolicy>(&mut read, &mut write, 4, &()).await;
        assert_eq!(reread, changed);
        assert_eq!(
            reread.overrides,
            BTreeMap::from([(AgentProvider::ClaudeCode, AgentHookMode::Off)])
        );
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
async fn choosing_codex_without_its_required_hooks_never_falls_back_to_claude() {
    timeout(Duration::from_secs(15), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        let home = fixture.root().join("home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        let bridge = fixture.root().join("fixture cate");
        script(&bridge, "exit 0");
        let profiles = [AgentProvider::Codex, AgentProvider::ClaudeCode]
            .into_iter()
            .map(|provider| {
                let executable = fixture.root().join(provider.definition().executable);
                script(
                    &executable,
                    &format!("touch {}-started\nexec /bin/cat", provider.as_str()),
                );
                (
                    provider,
                    AgentLaunchProfile {
                        executable,
                        environment: BTreeMap::new(),
                        hook_bridge: (provider == AgentProvider::ClaudeCode)
                            .then(|| bridge.clone()),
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
        for provider in [AgentProvider::Codex, AgentProvider::ClaudeCode] {
            let expected = trust.agent_hook_policy().await.unwrap().cursor;
            trust
                .set_agent_hook_mode(HookModeChange {
                    expected,
                    provider,
                    mode: AgentHookMode::On,
                })
                .await
                .unwrap();
        }
        let doc = runtime.document_handle().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let (mut read, mut write) = owner_peer(&config).await;
        assert_eq!(
            call::<terminal::AgentProviders>(&mut read, &mut write, 1, &()).await,
            [AgentProvider::ClaudeCode, AgentProvider::Codex]
        );

        let refused = PanelId::new("preferred-codex").unwrap();
        add_terminal(&doc, &refused, 1, None).await;
        let reply =
            request_terminal_launch(&mut read, &mut write, 2, &refused, AgentProvider::Codex).await;
        assert!(
            matches!(reply.outcome, LaunchOutcome::Rejected { .. }),
            "{reply:?}"
        );
        let terminals = call::<terminal::List>(&mut read, &mut write, 4, &()).await;
        assert!(terminals.terminals.is_empty());
        assert!(!workspace.join("codex-started").exists());
        assert!(!workspace.join("claude-code-started").exists());

        let alternative = PanelId::new("chosen-claude").unwrap();
        add_terminal(&doc, &alternative, 2, None).await;
        launch_terminal(
            &mut read,
            &mut write,
            5,
            &alternative,
            AgentProvider::ClaudeCode,
        )
        .await;
        wait_for_file(&workspace.join("claude-code-started")).await;
        assert!(workspace.join(".claude/settings.local.json").is_file());
        assert!(!workspace.join("codex-started").exists());
        drop((read, write));
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .expect("disposable named agent recommendation did not finish");
}

#[tokio::test]
async fn restarting_a_native_runtime_keeps_the_same_published_hook_command() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let workspace = fixture.root().join("p");
    let home = fixture.root().join("home");
    fs::create_dir(&workspace).unwrap();
    fs::create_dir(&home).unwrap();
    let bridge = fixture.root().join("installed cate bridge");
    script(&bridge, "exit 0");
    let path = workspace.join(".codex/hooks.json");
    let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();

    let runtime = config
        .start_local_terminals_with_shell(shell(home.clone()))
        .await
        .unwrap();
    let old_epoch = runtime.endpoint().epoch().clone();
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
            .configure_agent_hooks(AgentProvider::Codex, Some(bridge.clone()))
            .await
            .unwrap()
    );
    let original = fs::read(&path).unwrap();
    let settings: serde_json::Value = serde_json::from_slice(&original).unwrap();
    let command = settings["hooks"]["SessionStart"][0]["hooks"][0]["command"]
        .as_str()
        .unwrap();
    assert!(command.contains(bridge.to_str().unwrap()));
    drop(trust);
    runtime.serve(async {}).await.unwrap();
    assert!(bridge.is_file());
    assert_eq!(fs::read(&path).unwrap(), original);

    let reopened = config
        .start_local_terminals_with_shell(shell(home))
        .await
        .unwrap();
    assert_ne!(reopened.endpoint().epoch(), &old_epoch);
    let trust = reopened.trust();
    assert!(trust.current().trusted);
    assert!(
        !trust
            .configure_agent_hooks(AgentProvider::Codex, Some(bridge))
            .await
            .unwrap()
    );
    assert_eq!(fs::read(path).unwrap(), original);
    drop(trust);
    reopened.serve(async {}).await.unwrap();
}

#[tokio::test]
async fn a_failed_native_hook_setup_leaves_a_plain_shell_and_allows_a_retry_in_the_same_workspace()
{
    timeout(Duration::from_secs(20), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        let home = fixture.root().join("home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        let obstructed = workspace.join(".codex");
        fs::write(&obstructed, b"fixture file obstructing the native config directory").unwrap();
        let executable = fixture.root().join("codex");
        script(
            &executable,
            r#"
test -f .codex/hooks.json || exit 1
touch successful-codex-launch
exec /bin/cat
"#,
        );
        let bridge = fixture.root().join("fixture cate");
        script(&bridge, "exit 0");
        let mut profile = shell(home);
        profile.preferred = Some(ShellCandidate {
            program: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                r#"printf '%s' "${CATE_AGENT_PROVIDER-unset}" > plain-shell-provider; touch plain-shell-ready; exec /bin/cat"#.into(),
            ],
        });
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let mut runtime = config.start_local_terminals_with_shell(profile).await.unwrap();
        runtime
            .configure_agent_launches(BTreeMap::from([(
                AgentProvider::Codex,
                AgentLaunchProfile {
                    executable,
                    environment: BTreeMap::new(),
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
            .set_agent_hook_mode(HookModeChange {
                expected,
                provider: AgentProvider::Codex,
                mode: AgentHookMode::On,
            })
            .await
            .unwrap();
        let doc = runtime.document_handle().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let (mut read, mut write) = owner_peer(&config).await;

        let failed = PanelId::new("failed-hook-launch").unwrap();
        add_terminal(&doc, &failed, 1, None).await;
        let reply = request_terminal_launch(&mut read, &mut write, 1, &failed, AgentProvider::Codex).await;
        assert!(matches!(reply.outcome, LaunchOutcome::Rejected { .. }), "{reply:?}");
        assert!(!workspace.join("successful-codex-launch").exists());
        assert_eq!(
            fs::read(&obstructed).unwrap(),
            b"fixture file obstructing the native config directory"
        );

        let shell_panel = PanelId::new("plain-shell").unwrap();
        add_terminal(&doc, &shell_panel, 2, None).await;
        let session = call::<terminal::Sessions>(&mut read, &mut write, 3, &())
            .await
            .sessions
            .into_iter()
            .find(|info| info.id.panel == shell_panel)
            .unwrap()
            .id;
        let opened = call::<terminal::Shell>(&mut read, &mut write, 4, &shell_request(session)).await;
        assert!(matches!(opened.launch.outcome, LaunchOutcome::Started { .. }), "{opened:?}");
        wait_for_file(&workspace.join("plain-shell-ready")).await;
        assert_eq!(fs::read_to_string(workspace.join("plain-shell-provider")).unwrap(), "unset");

        fs::remove_file(obstructed).unwrap();
        let retried = PanelId::new("retried-agent").unwrap();
        add_terminal(&doc, &retried, 3, None).await;
        launch_terminal(&mut read, &mut write, 5, &retried, AgentProvider::Codex).await;
        wait_for_file(&workspace.join("successful-codex-launch")).await;
        assert!(workspace.join(".codex/hooks.json").is_file());
        drop((read, write));
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .expect("disposable hook setup and retry did not finish");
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
        let initial = peer.request::<agent::HookPolicy>(&()).await;
        assert!(initial.overrides.is_empty());

        let codex = peer
            .request::<agent::SetHookMode>(&HookModeChange {
                expected: initial.cursor,
                provider: AgentProvider::Codex,
                mode: AgentHookMode::Off,
            })
            .await;
        assert_eq!(
            codex.overrides,
            BTreeMap::from([(AgentProvider::Codex, AgentHookMode::Off)])
        );
        let both = peer
            .request::<agent::SetHookMode>(&HookModeChange {
                expected: codex.cursor.clone(),
                provider: AgentProvider::ClaudeCode,
                mode: AgentHookMode::On,
            })
            .await;
        assert_eq!(
            both.overrides,
            BTreeMap::from([
                (AgentProvider::Codex, AgentHookMode::Off),
                (AgentProvider::ClaudeCode, AgentHookMode::On),
            ])
        );
        let remove = HookModeChange {
            expected: both.cursor.clone(),
            provider: AgentProvider::Codex,
            mode: AgentHookMode::Auto,
        };
        let stale = HookModeChange {
            expected: codex.cursor,
            ..remove.clone()
        };
        let stale_reply = rpc_reply::<agent::SetHookMode>(
            &mut peer.read,
            &mut peer.write,
            peer.next_request,
            &stale,
        )
        .await;
        peer.next_request += 1;
        assert!(matches!(stale_reply, Reply::Error(error) if error.code == RpcErrorCode::Conflict));
        assert_eq!(peer.request::<agent::HookPolicy>(&()).await, both);

        let confirmed = peer.request::<agent::SetHookMode>(&remove).await;
        assert_eq!(
            confirmed.overrides,
            BTreeMap::from([(AgentProvider::ClaudeCode, AgentHookMode::On)])
        );
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();

        let runtime = config.start_local_terminals().await.unwrap();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = connect(&config).await;
        let restored = peer.request::<agent::HookPolicy>(&()).await;
        assert_ne!(restored.cursor.epoch, confirmed.cursor.epoch);
        assert_eq!(restored.overrides, confirmed.overrides);
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .expect("isolated native hook policy update deadline");
}
