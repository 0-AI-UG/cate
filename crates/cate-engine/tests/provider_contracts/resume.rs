use super::*;
use cate_model::WorktreeId;
use cate_protocol::{
    RpcErrorCode,
    agent_rpc::{self as agent, PromptAction},
    external_api::TerminalResource,
    file_rpc::FilePath,
    repository_rpc as repo, terminal_rpc as rpc,
    terminal_screen::Cursor,
};

#[path = "claude_resume.rs"]
mod claude;
#[path = "undo_resume.rs"]
mod undo;

const TRANSCRIPT: &str = "sessions/rollout-cate-fixture-session.jsonl";

pub(super) fn prepare_codex_fixture(
    root: &Path,
    workspace: &Path,
    bridge: &Path,
) -> AgentLaunchProfile {
    let sessions = root.join("home/sessions");
    fs::create_dir_all(sessions).unwrap();
    let root = root.canonicalize().unwrap();
    let home = root.join("home");
    let transcript = home.join(TRANSCRIPT);
    let executable = root.join("codex");
    fs::write(
        &executable,
        include_str!("../../../../fixtures/agents/codex-resume-fixture.sh"),
    )
    .unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    write_codex_header(&root, workspace);
    fs::write(
        root.join("payload"),
        serde_json::to_vec(&serde_json::json!({
            "hook_event_name": "SessionStart",
            "source": "startup",
            "session_id": "fixture-session",
            "transcript_path": transcript
        }))
        .unwrap(),
    )
    .unwrap();
    let environment = [
        ("CATE_PROVIDER_FIXTURE", root.as_path()),
        ("CATE_PROVIDER_BRIDGE", bridge),
        ("CATE_PROVIDER_TRANSCRIPT", transcript.as_path()),
        ("CODEX_HOME", home.as_path()),
        ("HOME", home.as_path()),
    ]
    .into_iter()
    .map(|(key, path)| (key.into(), path.to_str().unwrap().to_owned()))
    .collect();
    AgentLaunchProfile {
        executable,
        environment,
        hook_bridge: Some(bridge.to_owned()),
    }
}

fn write_codex_header(root: &Path, workspace: &Path) {
    let mut header = serde_json::to_vec(&serde_json::json!({
        "type": "session_meta",
        "payload": { "id": "fixture-session", "cwd": workspace.canonicalize().unwrap() }
    }))
    .unwrap();
    header.push(b'\n');
    fs::write(root.join("header"), header).unwrap();
}

#[test]
fn codex_resume_uses_the_verified_exited_terminal_and_a_shared_receipt() {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            timeout(Duration::from_secs(30), async {
                check_resume(CodexResumeCase::Unverified).await;
                check_resume(CodexResumeCase::Resume).await;
            })
            .await
            .expect("Codex resume fixture deadline");
        });
}

#[test]
fn codex_hook_trust_reads_hooks_list_for_the_agent_checkout() {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            timeout(Duration::from_secs(30), check_hook_trust())
                .await
                .expect("Codex hook trust fixture deadline");
        });
}

#[test]
fn codex_permission_check_waits_only_for_a_manual_reviewer() {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            timeout(Duration::from_secs(30), async {
                let _ = check_permission(None, AgentStatus::AwaitingApproval, Some("printf ready"))
                    .await;
                let _ = check_permission(
                    Some("user"),
                    AgentStatus::AwaitingApproval,
                    Some("printf ready"),
                )
                .await;
                let _ = check_permission(
                    Some("auto_review"),
                    AgentStatus::Running,
                    Some("printf ready"),
                )
                .await;
                let _ = check_permission(
                    Some("new-reviewer"),
                    AgentStatus::Running,
                    Some("printf ready"),
                )
                .await;
            })
            .await
            .expect("Codex approval fixture deadline");
        });
}

#[tokio::test]
async fn codex_permissions_forward_command_and_tool_name_to_notification_body() {
    timeout(Duration::from_secs(30), async {
        let command = check_permission(
            Some("user"),
            AgentStatus::AwaitingApproval,
            Some(" printf ready "),
        )
        .await;
        let tool = check_permission(Some("user"), AgentStatus::AwaitingApproval, None).await;
        assert_eq!(
            [command.as_deref(), tool.as_deref()],
            [Some("printf ready"), Some("Bash")],
            "native Codex approval notices did not forward command and tool detail"
        );
    })
    .await
    .expect("isolated Codex permission detail fixture deadline");
}

/// The Codex process reports a turn and a `PermissionRequest`; Cate reads
/// its approval config and waits for a person only for the user reviewer.
async fn check_permission(
    reviewer: Option<&str>,
    expected: AgentStatus,
    command: Option<&str>,
) -> Option<String> {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let workspace = fixture.root().join("p");
    fs::create_dir(&workspace).unwrap();
    let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
    let bridge = PathBuf::from(std::env::var_os("CATE_TEST_CLI").expect("injected CLI artifact"));
    let provider_root = fixture.root().join("codex-fixture");
    let profile = prepare_codex_fixture(&provider_root, config.runtime.workspace(), &bridge);
    if let Some(reviewer) = reviewer {
        fs::write(provider_root.join("home/approvals-reviewer"), reviewer).unwrap();
    }
    let mut runtime = config
        .start_local_terminals_with_shell(cate_engine::TerminalShellProfile {
            preferred: Some(cate_engine::ShellCandidate {
                program: "/bin/sh".into(),
                args: Vec::new(),
            }),
            fallbacks: Vec::new(),
            home: provider_root.join("home"),
            terminal_type: "xterm-256color".into(),
            environment: BTreeMap::new(),
        })
        .await
        .unwrap();
    runtime
        .configure_agent_launches(BTreeMap::from([(AgentProvider::Codex, profile)]))
        .unwrap();
    let trust = runtime.trust();
    trust
        .change(TrustChange {
            expected: trust.current().cursor,
            trusted: true,
        })
        .await
        .unwrap();
    let epoch = runtime.endpoint().epoch().clone();
    let (stop, stopped) = oneshot::channel();
    let serving = tokio::spawn(runtime.serve(async {
        let _ = stopped.await;
    }));
    let mut peer = Peer::open(&config).await;
    let contract = contracts()
        .into_iter()
        .find(|c| c.provider == AgentProvider::Codex)
        .unwrap();
    create_panels(&mut peer, epoch, &[contract]).await;
    let session = peer.call::<rpc::Sessions>(&()).await.sessions.remove(0).id;
    let started = peer
        .call::<rpc::LaunchAgent>(&launch(AgentProvider::Codex, session.clone()))
        .await;
    let rpc::LaunchOutcome::Started { terminal } = started.outcome else {
        panic!("Codex launch: {started:?}");
    };
    wait_file(&provider_root.join("ready")).await;
    let entry = |status| agent::ActivityEntry {
        background: false,
        context_pending: false,
        context_sent_at: None,
        session: session.clone(),
        terminal,
        provider: AgentProvider::Codex,
        status,
    };
    expect_activity(
        &mut peer,
        &session,
        terminal,
        AgentProvider::Codex,
        AgentStatus::Idle,
    )
    .await;
    let input = |sequence, bytes: &[u8]| rpc::TerminalCommand {
        epoch: session.epoch.clone(),
        sequence,
        terminal,
        action: rpc::TerminalAction::Input {
            bytes: bytes.to_vec(),
        },
    };
    let idle_input = b"private input\r";
    let idle = peer.call::<agent::Activity>(&()).await;
    assert_eq!(
        peer.call::<rpc::Control>(&input(1, idle_input))
            .await
            .outcome,
        rpc::TerminalOutcome::Input {
            accepted: u32::try_from(idle_input.len()).unwrap()
        }
    );
    assert_eq!(peer.call::<agent::Activity>(&()).await, idle);

    let hook = |payload: serde_json::Value| {
        let pending = provider_root.join("hook.pending");
        fs::write(&pending, serde_json::to_vec(&payload).unwrap()).unwrap();
        fs::rename(&pending, provider_root.join("hook.json")).unwrap();
    };
    hook(serde_json::json!({
        "hook_event_name": "UserPromptSubmit", "session_id": "fixture-session",
        "turn_id": "fixture-turn", "prompt": "Run the fixture command.",
    }));
    expect_activity(
        &mut peer,
        &session,
        terminal,
        AgentProvider::Codex,
        AgentStatus::Running,
    )
    .await;
    wait_file(&provider_root.join("hook-sent.json")).await;
    fs::remove_file(provider_root.join("hook-sent.json")).unwrap();
    let mut observer = cate_client::AgentNotificationActivity::new(session.epoch.clone());
    let mut gate = cate_client::NotificationGate::default();
    observer.observe(
        &peer.call::<agent::Activity>(&()).await,
        &peer.call::<rpc::Sessions>(&()).await,
        &mut gate,
        &(),
        Duration::ZERO,
    );
    hook(serde_json::json!({
        "hook_event_name": "PermissionRequest", "session_id": "fixture-session",
        "turn_id": "fixture-turn", "tool_name": "Bash",
        "tool_input": command.map(|command| serde_json::json!({"command": command})),
    }));
    wait_file(&provider_root.join("hook-sent.json")).await;
    // The hook reply waits for the config read, so the status is settled.
    let pending = peer.call::<agent::Activity>(&()).await;
    assert!(
        pending.entries.contains(&entry(expected)),
        "reviewer {reviewer:?}: {:?}",
        pending.entries
    );
    observer.observe(
        &pending,
        &peer.call::<rpc::Sessions>(&()).await,
        &mut gate,
        &(),
        Duration::from_secs(1),
    );
    let alerts = gate.take_due(
        Duration::from_secs(3),
        cate_client::NotificationSettings::default(),
        false,
    );
    let body = if expected == AgentStatus::AwaitingApproval {
        let [(_, cate_client::NotificationEvent::AgentNeedsPermission { panel, title, body })] =
            alerts.as_slice()
        else {
            panic!("expected one real native Codex permission alert: {alerts:?}");
        };
        assert_eq!(panel, &session.panel);
        assert_eq!(title, "Codex needs permission");
        Some(body.clone())
    } else {
        assert!(alerts.is_empty());
        None
    };
    for (sequence, bytes) in [(2, b"some text".as_slice()), (3, b"\x1b[B".as_slice())] {
        assert_eq!(
            peer.call::<rpc::Control>(&input(sequence, bytes))
                .await
                .outcome,
            rpc::TerminalOutcome::Input {
                accepted: u32::try_from(bytes.len()).unwrap()
            }
        );
        assert_eq!(peer.call::<agent::Activity>(&()).await, pending);
    }
    fs::remove_file(provider_root.join("hook-sent.json")).unwrap();
    hook(serde_json::json!({
        "hook_event_name": "PreToolUse", "session_id": "fixture-session", "turn_id": "fixture-turn",
        "tool_name": "Bash", "tool_input": {"command": "printf approved"},
    }));
    wait_file(&provider_root.join("hook-sent.json")).await;
    expect_activity(
        &mut peer,
        &session,
        terminal,
        AgentProvider::Codex,
        AgentStatus::Running,
    )
    .await;
    if reviewer == Some("user") {
        sleep(Duration::from_millis(1100)).await;
        expect_activity(
            &mut peer,
            &session,
            terminal,
            AgentProvider::Codex,
            AgentStatus::Running,
        )
        .await;
    }
    // One without an end would run on beside the prompt.
    fs::remove_file(provider_root.join("hook-sent.json")).unwrap();
    hook(serde_json::json!({
        "hook_event_name": "PostToolUse", "session_id": "fixture-session",
        "turn_id": "fixture-turn", "tool_name": "Bash",
        "tool_input": {"command": "printf approved"},
    }));
    wait_file(&provider_root.join("hook-sent.json")).await;
    fs::remove_file(provider_root.join("hook-sent.json")).unwrap();
    hook(serde_json::json!({
        "hook_event_name": "Stop", "session_id": "fixture-session", "turn_id": "fixture-turn",
    }));
    wait_file(&provider_root.join("hook-sent.json")).await;
    expect_activity(
        &mut peer,
        &session,
        terminal,
        AgentProvider::Codex,
        AgentStatus::Idle,
    )
    .await;

    // Once the runtime saw that nothing it started works on.
    let completed = loop {
        let state = peer.call::<agent::Activity>(&()).await;
        if !state.turn_completions.is_empty() {
            break state;
        }
        sleep(Duration::from_millis(10)).await;
    };
    fs::remove_file(provider_root.join("hook-sent.json")).unwrap();
    hook(serde_json::json!({
        "hook_event_name": "PermissionRequest", "session_id": "fixture-session",
        "turn_id": "fixture-turn", "tool_name": "Bash", "tool_input": {"command": "printf late"},
    }));
    wait_file(&provider_root.join("hook-sent.json")).await;
    assert_eq!(peer.call::<agent::Activity>(&()).await, completed);
    // A tool that starts in the ended turn says the agent was sent on.
    for (event, status) in [
        ("PreToolUse", AgentStatus::Running),
        ("PostToolUse", AgentStatus::Running),
        ("Stop", AgentStatus::Idle),
    ] {
        fs::remove_file(provider_root.join("hook-sent.json")).unwrap();
        hook(serde_json::json!({
            "hook_event_name": event, "session_id": "fixture-session", "turn_id": "fixture-turn",
            "tool_name": "Bash", "tool_input": {"command": "printf on"},
        }));
        wait_file(&provider_root.join("hook-sent.json")).await;
        expect_activity(&mut peer, &session, terminal, AgentProvider::Codex, status).await;
    }

    fs::write(provider_root.join("exit"), []).unwrap();
    wait_session(&mut peer, rpc::SessionState::Exited).await;
    drop(peer);
    stop.send(()).unwrap();
    serving.await.unwrap().unwrap();
    body
}

/// Settings › Providers reads Codex's approval mode for the workspace
/// checkout without an agent terminal, and each read sees a changed config.
#[test]
fn codex_workspace_approval_is_read_fresh_without_an_agent_terminal() {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            timeout(Duration::from_secs(30), async {
                let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
                let workspace = fixture.root().join("p");
                fs::create_dir(&workspace).unwrap();
                let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
                let bridge = PathBuf::from(
                    std::env::var_os("CATE_TEST_CLI").expect("injected CLI artifact"),
                );
                let provider_root = fixture.root().join("codex-fixture");
                let profile =
                    prepare_codex_fixture(&provider_root, config.runtime.workspace(), &bridge);
                let mut runtime = config
                    .start_local_terminals_with_shell(cate_engine::TerminalShellProfile {
                        preferred: Some(cate_engine::ShellCandidate {
                            program: "/bin/sh".into(),
                            args: Vec::new(),
                        }),
                        fallbacks: Vec::new(),
                        home: provider_root.join("home"),
                        terminal_type: "xterm-256color".into(),
                        environment: BTreeMap::new(),
                    })
                    .await
                    .unwrap();
                runtime
                    .configure_agent_launches(BTreeMap::from([(AgentProvider::Codex, profile)]))
                    .unwrap();
                let trust = runtime.trust();
                let (stop, stopped) = oneshot::channel();
                let serving = tokio::spawn(runtime.serve(async {
                    let _ = stopped.await;
                }));
                let mut peer = Peer::open(&config).await;
                // Reading runs the CLI, so an untrusted workspace refuses.
                reject::<rpc::AgentApprovals>(&mut peer, &(), RpcErrorCode::Unauthorized).await;
                trust
                    .change(TrustChange {
                        expected: trust.current().cursor,
                        trusted: true,
                    })
                    .await
                    .unwrap();
                assert_eq!(
                    peer.call::<rpc::AgentApprovals>(&()).await,
                    rpc::AgentApproval {
                        mode: cate_model::AgentApprovalMode::Manual,
                        detail: "Codex default: approvals_reviewer = user".into(),
                    }
                );
                fs::write(provider_root.join("home/approvals-reviewer"), "auto_review").unwrap();
                let read = peer.call::<rpc::AgentApprovals>(&()).await;
                assert_eq!(read.mode, cate_model::AgentApprovalMode::Automatic);
                assert!(read.detail.ends_with("approvals_reviewer = auto_review"));
                drop(peer);
                stop.send(()).unwrap();
                serving.await.unwrap().unwrap();
            })
            .await
            .expect("Codex workspace approval fixture deadline");
        });
}

async fn check_hook_trust() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let workspace = fixture.root().join("p");
    fs::create_dir(&workspace).unwrap();
    let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
    let bridge = PathBuf::from(std::env::var_os("CATE_TEST_CLI").expect("injected CLI artifact"));
    let provider_root = fixture.root().join("codex-fixture");
    let profile = prepare_codex_fixture(&provider_root, config.runtime.workspace(), &bridge);
    // It reports no hook.
    fs::write(provider_root.join("unverified"), []).unwrap();
    let mut runtime = config
        .start_local_terminals_with_shell(cate_engine::TerminalShellProfile {
            preferred: Some(cate_engine::ShellCandidate {
                program: "/bin/sh".into(),
                args: Vec::new(),
            }),
            fallbacks: Vec::new(),
            home: provider_root.join("home"),
            terminal_type: "xterm-256color".into(),
            environment: BTreeMap::new(),
        })
        .await
        .unwrap();
    runtime
        .configure_agent_launches(BTreeMap::from([(AgentProvider::Codex, profile)]))
        .unwrap();
    let trust = runtime.trust();
    trust
        .change(TrustChange {
            expected: trust.current().cursor,
            trusted: true,
        })
        .await
        .unwrap();
    let epoch = runtime.endpoint().epoch().clone();
    let (stop, stopped) = oneshot::channel();
    let serving = tokio::spawn(runtime.serve(async {
        let _ = stopped.await;
    }));
    let mut peer = Peer::open(&config).await;
    let contract = contracts()
        .into_iter()
        .find(|c| c.provider == AgentProvider::Codex)
        .unwrap();
    create_panels(&mut peer, epoch, &[contract]).await;
    let session = peer.call::<rpc::Sessions>(&()).await.sessions.remove(0).id;
    let mut request = launch(AgentProvider::Codex, session.clone());
    request.prompt = Some("Wait for approval".into());
    let started = peer.call::<rpc::LaunchAgent>(&request).await;
    let rpc::LaunchOutcome::Started { terminal } = started.outcome else {
        panic!("Codex launch: {started:?}");
    };
    wait_file(&provider_root.join("ready")).await;
    // The launch wrote Cate's hooks into the checkout Codex is asked about.
    assert!(
        fs::read_to_string(config.runtime.workspace().join(".codex/hooks.json"))
            .unwrap()
            .contains("CATE_HOOK_PROVIDER=codex ")
    );
    let target = TerminalResource { session, terminal };
    // The runtime asks Codex itself, again while the prompt waits.
    let issues = async |peer: &mut Peer, expected: &[agent::AgentHooksNotice]| {
        timeout(WAIT, async {
            while peer.call::<agent::Activity>(&()).await.hooks_issues != expected {
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("Codex hook trust did not reach the activity")
    };
    let notice = agent::AgentHooksNotice {
        terminal: target,
        issue: agent::AgentHooksIssue::NeedsApproval,
    };
    issues(&mut peer, &[notice]).await;
    fs::write(provider_root.join("home/hooks-trusted"), []).unwrap();
    issues(&mut peer, &[]).await;

    fs::write(provider_root.join("exit"), []).unwrap();
    wait_session(&mut peer, rpc::SessionState::Exited).await;
    drop(peer);
    stop.send(()).unwrap();
    serving.await.unwrap().unwrap();
}

#[tokio::test]
async fn continuing_verified_codex_as_a_shell_discards_the_persisted_resume() {
    timeout(
        Duration::from_secs(30),
        check_resume(CodexResumeCase::Shell),
    )
    .await
    .expect("Codex shell continuation fixture deadline");
}

#[tokio::test]
async fn codex_cwdless_hook_requires_a_session_and_uses_the_bound_checkout() {
    timeout(Duration::from_secs(30), async {
        check_resume(CodexResumeCase::RuntimeCwd).await;
        check_resume(CodexResumeCase::MissingSession).await;
    })
    .await
    .expect("authenticated Codex cwd fallback fixture deadline");
}

#[tokio::test]
async fn codex_explicit_hook_cwd_is_retained_for_a_verified_resume() {
    timeout(
        Duration::from_secs(30),
        check_resume(CodexResumeCase::ExplicitCwd),
    )
    .await
    .expect("authenticated Codex supplied cwd fixture deadline");
}

#[tokio::test]
async fn codex_title_only_report_and_local_input_do_not_create_a_resume_stamp() {
    timeout(
        Duration::from_secs(30),
        check_resume(CodexResumeCase::CosmeticInput),
    )
    .await
    .expect("title and unsubmitted input fixture deadline");
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CodexResumeCase {
    Unverified,
    Resume,
    Shell,
    RuntimeCwd,
    ExplicitCwd,
    MissingSession,
    CosmeticInput,
}

async fn check_resume(case: CodexResumeCase) {
    let can_resume = matches!(
        case,
        CodexResumeCase::Resume
            | CodexResumeCase::Shell
            | CodexResumeCase::RuntimeCwd
            | CodexResumeCase::ExplicitCwd
    );
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let workspace = fixture.root().join("p");
    fs::create_dir(&workspace).unwrap();
    let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
    let bridge = PathBuf::from(std::env::var_os("CATE_TEST_CLI").expect("injected CLI artifact"));
    let provider_root = fixture.root().join("codex-fixture");
    let profile = prepare_codex_fixture(&provider_root, config.runtime.workspace(), &bridge);
    // The resumed Codex takes a prompt, however early its hooks are asked for.
    fs::write(provider_root.join("home/hooks-trusted"), []).unwrap();
    if !matches!(case, CodexResumeCase::Resume | CodexResumeCase::Shell) {
        fs::write(provider_root.join("unverified"), []).unwrap();
    }
    let report_turn = matches!(
        case,
        CodexResumeCase::RuntimeCwd
            | CodexResumeCase::ExplicitCwd
            | CodexResumeCase::MissingSession
    );
    let transcript = provider_root.join("home").join(TRANSCRIPT);
    if report_turn || case == CodexResumeCase::CosmeticInput {
        fs::copy(provider_root.join("header"), &transcript).unwrap();
    }
    let mut runtime = config
        .start_local_terminals_with_shell(cate_engine::TerminalShellProfile {
            preferred: Some(cate_engine::ShellCandidate {
                program: "/bin/sh".into(),
                args: Vec::new(),
            }),
            fallbacks: Vec::new(),
            home: provider_root.join("home"),
            terminal_type: "xterm-256color".into(),
            environment: BTreeMap::new(),
        })
        .await
        .unwrap();
    runtime
        .configure_agent_launches(BTreeMap::from([(AgentProvider::Codex, profile)]))
        .unwrap();
    let trust = runtime.trust();
    trust
        .change(TrustChange {
            expected: trust.current().cursor,
            trusted: true,
        })
        .await
        .unwrap();
    let epoch = runtime.endpoint().epoch().clone();
    let (stop, stopped) = oneshot::channel();
    let serving = tokio::spawn(runtime.serve(async {
        let _ = stopped.await;
    }));
    let mut peer = Peer::open(&config).await;
    let contract = contracts()
        .into_iter()
        .find(|c| c.provider == AgentProvider::Codex)
        .unwrap();
    create_panels(&mut peer, epoch, &[contract]).await;
    let session = peer.call::<rpc::Sessions>(&()).await.sessions.remove(0).id;
    let initial = peer
        .call::<rpc::LaunchAgent>(&launch(AgentProvider::Codex, session.clone()))
        .await;
    let rpc::LaunchOutcome::Started { terminal } = initial.outcome else {
        panic!("initial Codex launch: {initial:?}");
    };
    wait_file(&provider_root.join("ready")).await;
    if report_turn {
        for event in ["UserPromptSubmit", "Stop"] {
            let mut payload = serde_json::json!({
                "hook_event_name": event,
                "session_id": can_resume.then_some("fixture-session"),
                "transcript_path": transcript.canonicalize().unwrap(),
            });
            if case == CodexResumeCase::ExplicitCwd {
                payload["cwd"] = serde_json::json!(config.runtime.workspace());
            }
            let pending = provider_root.join("hook.pending");
            fs::write(&pending, serde_json::to_vec(&payload).unwrap()).unwrap();
            fs::rename(pending, provider_root.join("hook.json")).unwrap();
            let receipt = provider_root.join("hook-sent.json");
            wait_file(&receipt).await;
            fs::remove_file(receipt).unwrap();
        }
        assert_eq!(
            fs::read_to_string(provider_root.join("start-cwd"))
                .unwrap()
                .trim_end(),
            config.runtime.workspace().to_str().unwrap()
        );
    }
    if case == CodexResumeCase::CosmeticInput {
        expect_activity(
            &mut peer,
            &session,
            terminal,
            AgentProvider::Codex,
            AgentStatus::Unknown,
        )
        .await;
        let payload = serde_json::json!({
            "hook_event_name": "SessionTitle",
            "session_id": "fixture-session",
            "cwd": config.runtime.workspace(),
            "title": "Caption only",
            "transcript_path": transcript,
        });
        let pending = provider_root.join("hook.pending");
        fs::write(&pending, serde_json::to_vec(&payload).unwrap()).unwrap();
        fs::rename(pending, provider_root.join("hook.json")).unwrap();
        wait_file(&provider_root.join("hook-sent.json")).await;
        let bytes = b"unsubmitted terminal input";
        assert_eq!(
            peer.call::<rpc::Control>(&rpc::TerminalCommand {
                epoch: session.epoch.clone(),
                sequence: 1,
                terminal,
                action: rpc::TerminalAction::Input {
                    bytes: bytes.to_vec()
                },
            })
            .await
            .outcome,
            rpc::TerminalOutcome::Input {
                accepted: bytes.len().try_into().unwrap()
            }
        );
        expect_activity(
            &mut peer,
            &session,
            terminal,
            AgentProvider::Codex,
            AgentStatus::Unknown,
        )
        .await;
    }
    let live = rpc::ResumeAgentRequest {
        session: session.clone(),
        operation: 1,
        source: cursor(&mut peer, terminal).await,
    };
    reject::<rpc::ResumeAgent>(&mut peer, &live, RpcErrorCode::Gone).await;
    let retired = TerminalResource {
        session: session.clone(),
        terminal,
    };
    let mut queue_peer = Peer::open(&config).await;
    let pending = if can_resume && case != CodexResumeCase::Shell {
        let initial = queue_peer.call::<agent::TerminalPrompts>(&retired).await;
        assert_eq!(initial.terminal, retired);
        assert_eq!(initial.revision, 0);
        assert!(initial.prompts.is_empty());
        Some(start_prompt_poll(&mut queue_peer, &retired).await)
    } else {
        None
    };

    fs::write(provider_root.join("exit"), []).unwrap();
    let exited = wait_session(&mut peer, rpc::SessionState::Exited).await;
    assert_eq!(exited.can_resume_agent, can_resume);
    if report_turn {
        let stamp = config.runtime.directory().join("codex-resume.json");
        if can_resume {
            let store: serde_json::Value =
                serde_json::from_slice(&fs::read(stamp).unwrap()).unwrap();
            let entries = store["entries"].as_array().unwrap();
            assert_eq!(
                entries.len(),
                1,
                "two lifecycle hooks duplicated the Codex stamp"
            );
            assert_eq!(entries[0]["panel"], session.panel.as_str());
            assert_eq!(entries[0]["transcript"]["session"], "fixture-session");
        } else {
            assert!(
                !stamp.exists(),
                "a hook with null session ID saved a resume stamp"
            );
        }
    }
    if case == CodexResumeCase::CosmeticInput {
        assert!(
            !config
                .runtime
                .directory()
                .join("codex-resume.json")
                .exists(),
            "title-only metadata and typed input must not create resume identity"
        );
    }
    assert_eq!(exited.continue_operation, 0);
    let source = cursor(&mut peer, terminal).await;
    let mut resume = rpc::ResumeAgentRequest {
        session,
        operation: 1,
        source,
    };
    if case == CodexResumeCase::Shell {
        let stamps = config.runtime.directory().join("codex-resume.json");
        let entries = || {
            let value: serde_json::Value =
                serde_json::from_slice(&fs::read(&stamps).unwrap()).unwrap();
            value["entries"].as_array().unwrap().clone()
        };
        assert_eq!(
            entries().len(),
            1,
            "verified Codex terminal has a resume stamp"
        );
        let continued = retry_capacity::<rpc::ContinueShell>(
            &mut peer,
            &rpc::ContinueShellRequest {
                session: resume.session.clone(),
                operation: resume.operation,
                source: resume.source.clone(),
            },
        )
        .await;
        let rpc::LaunchOutcome::Started { terminal: shell } = continued.outcome else {
            panic!("shell continuation rejected: {continued:?}");
        };
        assert_ne!(shell, terminal);
        let row = wait_session(&mut peer, rpc::SessionState::Running).await;
        assert_eq!(row.id, resume.session);
        assert_eq!(row.terminal, Some(shell));
        assert!(!row.can_resume_agent);
        assert!(
            entries().is_empty(),
            "plain shell retained an agent resume stamp"
        );
        assert_eq!(
            peer.call::<rpc::Control>(&rpc::TerminalCommand {
                epoch: row.id.epoch.clone(),
                sequence: 1,
                terminal: shell,
                action: rpc::TerminalAction::Input { bytes: vec![b'\r'] },
            })
            .await
            .outcome,
            rpc::TerminalOutcome::Input { accepted: 1 }
        );
        let activity = peer.call::<agent::Activity>(&()).await;
        assert!(activity.entries.iter().all(|entry| entry.terminal != shell));
        assert!(!provider_root.join("resume-argv").exists());
    } else if can_resume {
        let mut stale = resume.clone();
        stale.source.revision += 1;
        assert_eq!(
            retry_capacity::<rpc::ResumeAgent>(&mut peer, &stale)
                .await
                .outcome,
            rpc::LaunchOutcome::Rejected {
                reason: rpc::LaunchRejection::Stale
            }
        );
        reject::<rpc::ResumeAgent>(&mut peer, &resume, RpcErrorCode::Conflict).await;
        resume.operation += 1;

        let transcript = provider_root.join("home").join(TRANSCRIPT);
        let original = provider_root.join("original-rollout");
        fs::rename(&transcript, &original).unwrap();
        fs::copy(&original, &transcript).unwrap();
        let replaced = retry_capacity::<rpc::ResumeAgent>(&mut peer, &resume).await;
        assert_eq!(
            replaced.outcome,
            rpc::LaunchOutcome::Rejected {
                reason: rpc::LaunchRejection::Gone
            }
        );
        assert!(!provider_root.join("resume-argv").exists());
        fs::rename(original, transcript).unwrap();
        assert_eq!(
            retry_capacity::<rpc::ResumeAgent>(&mut peer, &resume).await,
            replaced
        );
        resume.operation += 1;

        let launched = retry_capacity::<rpc::ResumeAgent>(&mut peer, &resume).await;
        let rpc::LaunchOutcome::Started { terminal: resumed } = launched.outcome else {
            panic!("Codex resume: {launched:?}");
        };
        assert!(launched.matches(&resume));
        assert_eq!(
            retry_capacity::<rpc::ResumeAgent>(&mut peer, &resume).await,
            launched
        );
        let (poll, response) = prompt_poll_reply(&mut queue_peer).await;
        assert_eq!(Some(poll), pending);
        assert!(matches!(response, Reply::Error(error) if error.code == RpcErrorCode::Gone));
        verify_prompt_replacement(&mut queue_peer, retired, resumed).await;
        reject::<rpc::ContinueShell>(
            &mut peer,
            &rpc::ContinueShellRequest {
                session: resume.session.clone(),
                operation: resume.operation,
                source: resume.source.clone(),
            },
            RpcErrorCode::Conflict,
        )
        .await;
        wait_file(&provider_root.join("resume-ready")).await;
        assert_eq!(
            fs::read(provider_root.join("resume-argv")).unwrap(),
            b"resume\0fixture-session\0"
        );
        if case == CodexResumeCase::ExplicitCwd {
            assert_eq!(
                fs::read_to_string(provider_root.join("resume-cwd"))
                    .unwrap()
                    .trim_end(),
                config.runtime.workspace().to_str().unwrap()
            );
        }
        let row = wait_session(&mut peer, rpc::SessionState::Running).await;
        assert_eq!(row.terminal, Some(resumed));
        assert_eq!(row.id, resume.session);
        assert_eq!(row.continue_operation, resume.operation);
        assert!(!row.can_resume_agent);
        fs::write(provider_root.join("resume-exit"), []).unwrap();
        wait_session(&mut peer, rpc::SessionState::Exited).await;
    } else {
        reject::<rpc::ResumeAgent>(&mut peer, &resume, RpcErrorCode::Conflict).await;
        assert!(!provider_root.join("resume-argv").exists());
    }

    drop((peer, queue_peer));
    stop.send(()).unwrap();
    serving.await.unwrap().unwrap();
}

async fn prompt_poll_reply(peer: &mut Peer) -> (u64, Reply) {
    let Some(Frame::Control(Message::Response { id, reply })) =
        timeout(WAIT, peer.read.next_frame())
            .await
            .unwrap()
            .unwrap()
    else {
        panic!("missing terminal prompt poll reply");
    };
    (id, reply)
}

async fn start_prompt_poll(peer: &mut Peer, terminal: &TerminalResource) -> u64 {
    let cursor = agent::TerminalPromptCursor {
        terminal: terminal.clone(),
        revision: 0,
    };
    let first = peer.send::<agent::PollTerminalPrompts>(&cursor).await;
    let second = peer.send::<agent::PollTerminalPrompts>(&cursor).await;
    let (rejected, reply) = prompt_poll_reply(peer).await;
    assert!(matches!(reply, Reply::Error(error) if error.code == RpcErrorCode::Conflict));
    assert!(rejected == first || rejected == second);
    if rejected == first { second } else { first }
}

async fn verify_prompt_replacement(peer: &mut Peer, retired: TerminalResource, resumed: u64) {
    let wrong = TerminalResource {
        terminal: 0,
        session: retired.session.clone(),
    };
    reject::<agent::TerminalPrompts>(peer, &wrong, RpcErrorCode::InvalidRequest).await;
    reject::<agent::TerminalPrompts>(peer, &retired, RpcErrorCode::Gone).await;
    reject::<agent::PollTerminalPrompts>(
        peer,
        &agent::TerminalPromptCursor {
            terminal: retired.clone(),
            revision: 0,
        },
        RpcErrorCode::Gone,
    )
    .await;
    let mut change = agent::TerminalPromptChange {
        terminal: retired,
        expected_revision: 0,
        action: PromptAction::Enqueue {
            text: "Prompt for the observed PTY only".into(),
            now: false,
        },
    };
    reject::<agent::ChangeTerminalPrompt>(peer, &change, RpcErrorCode::Gone).await;
    change.terminal.terminal = resumed;
    let replacement = peer.call::<agent::TerminalPrompts>(&change.terminal).await;
    assert_eq!(replacement.revision, 0);
    assert!(replacement.prompts.is_empty());
    assert_eq!(replacement.terminal, change.terminal);
    let receipt = peer.call::<agent::ChangeTerminalPrompt>(&change).await;
    assert_eq!(receipt.revision, 1);
    assert_eq!(receipt.terminal, change.terminal);
    assert_eq!(receipt.prompts.len(), 1);
    assert!(peer.call::<agent::ChangeTerminalPrompt>(&change).await == receipt);
    let poll = peer
        .call::<agent::PollTerminalPrompts>(&agent::TerminalPromptCursor {
            terminal: change.terminal.clone(),
            revision: 0,
        })
        .await;
    assert!(poll == receipt);
    let existing = peer.call::<agent::Prompts>(&change.terminal.session).await;
    assert!(existing.prompts == receipt.prompts);
}

#[test]
fn codex_resume_survives_restart_only_for_the_original_terminal_transcript_and_trust() {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            timeout(Duration::from_secs(45), async {
                for changed in [None, Some("transcript"), Some("terminal"), Some("trust")] {
                    check_restarted_resume(changed, false).await;
                }
            })
            .await
            .expect("Codex restart fixture deadline");
        });
}

#[test]
fn codex_resume_survives_restart_only_for_the_original_worktree() {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            timeout(Duration::from_secs(45), async {
                for changed in [None, Some("worktree"), Some("terminal")] {
                    check_restarted_resume(changed, true).await;
                }
            })
            .await
            .expect("Codex worktree restart fixture deadline");
        });
}

#[tokio::test]
async fn a_failed_codex_resume_spawn_keeps_the_exited_terminal_available_for_retry() {
    timeout(
        Duration::from_secs(30),
        check_restarted_resume(Some("resume-spawn"), false),
    )
    .await
    .expect("disposable Codex resume failure fixture timed out");
}

#[test]
fn undo_of_a_closed_codex_terminal_continues_its_session() {
    check_undone_closes(&[(None, false), (None, true)]);
}

#[test]
fn undo_leaves_an_idle_terminal_when_the_codex_session_cannot_continue() {
    check_undone_closes(&[
        (Some("quit"), false),
        (Some("transcript"), false),
        (Some("trust"), false),
        (Some("worktree"), true),
    ]);
}

fn check_undone_closes(cases: &[(Option<&str>, bool)]) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            for (changed, use_worktree) in cases {
                timeout(
                    Duration::from_secs(30),
                    check_undone_close(*changed, *use_worktree),
                )
                .await
                .unwrap_or_else(|_| panic!("Codex undo fixture deadline: {changed:?}"));
            }
        });
}

/// Closes a running Codex terminal, changes one thing and undoes the close.
async fn check_undone_close(changed: Option<&str>, use_worktree: bool) {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let workspace = fixture.root().join("p");
    fs::create_dir(&workspace).unwrap();
    let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
    let workspace = config.runtime.workspace();
    if use_worktree {
        fixture_git(workspace, &["init", "-q", "-b", "fixture"]);
        fs::write(workspace.join("tracked.txt"), b"fixture\n").unwrap();
        fixture_git(workspace, &["add", "tracked.txt"]);
        fixture_git(workspace, &["commit", "-q", "-m", "Fixture"]);
    }
    let bridge = PathBuf::from(std::env::var_os("CATE_TEST_CLI").expect("injected CLI artifact"));
    let provider_root = fixture.root().join("codex-fixture");
    let profile = prepare_codex_fixture(&provider_root, workspace, &bridge);
    let mut runtime = config.start_local_terminals().await.unwrap();
    runtime
        .configure_agent_launches(BTreeMap::from([(AgentProvider::Codex, profile)]))
        .unwrap();
    let trust = runtime.trust();
    let trusted = async |trusted| {
        let expected = trust.current().cursor;
        let change = TrustChange { expected, trusted };
        trust.change(change).await.unwrap();
    };
    trusted(true).await;
    let (stop, stopped) = oneshot::channel();
    let serving = tokio::spawn(runtime.serve(async {
        let _ = stopped.await;
    }));
    let mut peer = Peer::open(&config).await;
    let worktree = if use_worktree {
        let worktree = prepare_managed_worktree(&mut peer).await;
        write_codex_header(&provider_root, &worktree.path);
        Some(worktree)
    } else {
        let contract = contracts()
            .into_iter()
            .find(|contract| contract.provider == AgentProvider::Codex)
            .unwrap();
        let epoch = snapshot(&mut peer).await.epoch;
        create_panels(&mut peer, epoch, &[contract]).await;
        None
    };
    let session = peer.call::<rpc::Sessions>(&()).await.sessions.remove(0).id;
    let launched = peer
        .call::<rpc::LaunchAgent>(&launch(AgentProvider::Codex, session.clone()))
        .await;
    assert!(
        matches!(launched.outcome, rpc::LaunchOutcome::Started { .. }),
        "{launched:?}"
    );
    wait_file(&provider_root.join("ready")).await;
    if changed == Some("quit") {
        fs::write(provider_root.join("exit"), []).unwrap();
        wait_session(&mut peer, rpc::SessionState::Exited).await;
    }

    let open = snapshot(&mut peer).await;
    let remove = Operation::RemovePanel {
        id: session.panel.clone(),
    };
    apply(&mut peer, 2, Some(&session.panel), remove).await;
    let closed = snapshot(&mut peer).await;
    match changed {
        Some("transcript") => {
            fs::remove_file(provider_root.join("home").join(TRANSCRIPT)).unwrap();
        }
        Some("trust") => {
            trusted(false).await;
            trusted(true).await;
        }
        Some("worktree") => {
            replace_managed_worktree(&mut peer, workspace, worktree.as_ref().unwrap()).await;
        }
        _ => {}
    }
    let undo = Operation::CompareStatelessClosure {
        closure: Box::new(open.document.stateless_closure(&closed.document).unwrap()),
        reopen: true,
    };
    apply(&mut peer, 3, None, undo).await;

    if changed.is_none() {
        wait_file(&provider_root.join("resume-ready")).await;
        let running = wait_session(&mut peer, rpc::SessionState::Running).await;
        assert_eq!(running.id.panel, session.panel);
        assert_ne!(running.id, session);
        assert_eq!(
            fs::read(provider_root.join("resume-argv")).unwrap(),
            b"resume\0fixture-session\0"
        );
        let folder = worktree
            .as_ref()
            .map_or(workspace, |worktree| worktree.path.as_path());
        assert_eq!(
            fs::read_to_string(provider_root.join("resume-cwd")).unwrap(),
            format!("{}\n", folder.canonicalize().unwrap().display()),
        );
    } else {
        let idle = wait_session(&mut peer, rpc::SessionState::Idle).await;
        assert_eq!(idle.terminal, None, "{changed:?}");
        assert!(!idle.can_resume_agent);
        assert!(!provider_root.join("resume-argv").exists());
    }
    drop((peer, trust));
    stop.send(()).unwrap();
    serving.await.unwrap().unwrap();
}

async fn snapshot(peer: &mut Peer) -> cate_protocol::DocumentSnapshot {
    match peer.call::<document_rpc::Snapshot>(&()).await {
        DocumentRpcResult::Value(snapshot) => snapshot,
        reply => panic!("expected a document snapshot: {reply:?}"),
    }
}

async fn apply(peer: &mut Peer, counter: u64, closes: Option<&PanelId>, operation: Operation) {
    let now = snapshot(peer).await;
    let applied = peer
        .call::<document_rpc::Apply>(&DocumentMutation {
            epoch: now.epoch,
            base_sequence: now.sequence,
            key: OperationKey {
                client: ClientId::new("provider-contracts").unwrap(),
                counter,
            },
            batch: Batch {
                operations: vec![operation],
                discard: closes
                    .map(|panel| (panel.clone(), cate_model::Discard::Anything))
                    .into_iter()
                    .collect(),
            },
        })
        .await;
    assert!(
        matches!(applied, DocumentRpcResult::Value(_)),
        "{applied:?}"
    );
}

async fn check_restarted_resume(changed: Option<&str>, use_worktree: bool) {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let workspace = fixture.root().join("p");
    fs::create_dir(&workspace).unwrap();
    let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
    let workspace = config.runtime.workspace();
    if use_worktree {
        fixture_git(workspace, &["init", "-q", "-b", "fixture"]);
        fs::write(workspace.join("tracked.txt"), b"fixture\n").unwrap();
        fixture_git(workspace, &["add", "tracked.txt"]);
        fixture_git(workspace, &["commit", "-q", "-m", "Fixture"]);
    }
    let bridge = PathBuf::from(std::env::var_os("CATE_TEST_CLI").expect("injected CLI artifact"));
    let provider_root = fixture.root().join("codex-fixture");
    let profile = prepare_codex_fixture(&provider_root, config.runtime.workspace(), &bridge);
    let mut runtime = config.start_local_terminals().await.unwrap();
    runtime
        .configure_agent_launches(BTreeMap::from([(AgentProvider::Codex, profile.clone())]))
        .unwrap();
    let trust = runtime.trust();
    trust
        .change(TrustChange {
            expected: trust.current().cursor,
            trusted: true,
        })
        .await
        .unwrap();
    let epoch = runtime.endpoint().epoch().clone();
    let (stop, stopped) = oneshot::channel();
    let serving = tokio::spawn(runtime.serve(async {
        let _ = stopped.await;
    }));
    let mut peer = Peer::open(&config).await;
    let worktree = if use_worktree {
        let worktree = prepare_managed_worktree(&mut peer).await;
        write_codex_header(&provider_root, &worktree.path);
        Some(worktree)
    } else {
        let contract = contracts()
            .into_iter()
            .find(|contract| contract.provider == AgentProvider::Codex)
            .unwrap();
        create_panels(&mut peer, epoch.clone(), &[contract]).await;
        None
    };
    let session = peer.call::<rpc::Sessions>(&()).await.sessions.remove(0).id;
    let launched = peer
        .call::<rpc::LaunchAgent>(&launch(AgentProvider::Codex, session.clone()))
        .await;
    let rpc::LaunchOutcome::Started { terminal } = launched.outcome else {
        panic!("initial Codex launch: {launched:?}");
    };
    wait_file(&provider_root.join("ready")).await;
    let expected_cwd = worktree
        .as_ref()
        .map_or(workspace, |worktree| worktree.path.as_path());
    assert_eq!(
        fs::read_to_string(provider_root.join("start-cwd")).unwrap(),
        format!("{}\n", expected_cwd.display()),
    );
    fs::write(provider_root.join("exit"), []).unwrap();
    let exited = wait_session(&mut peer, rpc::SessionState::Exited).await;
    assert!(exited.can_resume_agent);
    let old_source = cursor(&mut peer, terminal).await;
    assert!(
        config
            .runtime
            .directory()
            .join("codex-resume.json")
            .exists()
    );

    if changed == Some("terminal") {
        let DocumentRpcResult::Value(snapshot) = peer.call::<document_rpc::Snapshot>(&()).await
        else {
            panic!("expected a terminal document snapshot");
        };
        let replaced = peer
            .call::<document_rpc::Apply>(&DocumentMutation {
                epoch,
                base_sequence: snapshot.sequence,
                key: OperationKey {
                    client: ClientId::new("provider-contracts").unwrap(),
                    counter: 2,
                },
                batch: Batch {
                    operations: vec![Operation::ReplacePanel {
                        id: session.panel.clone(),
                        panel: Panel {
                            kind: PanelKind::Terminal,
                            title: "Codex".into(),
                            canvas: None,
                            worktree: worktree.as_ref().map(|worktree| worktree.id.clone()),
                            fields: BTreeMap::new(),
                        },
                    }],
                    discard: [(session.panel.clone(), cate_model::Discard::Anything)]
                        .into_iter()
                        .collect(),
                },
            })
            .await;
        assert!(
            matches!(replaced, DocumentRpcResult::Value(_)),
            "{replaced:?}"
        );
    }
    if changed == Some("trust") {
        for trusted in [false, true] {
            trust
                .change(TrustChange {
                    expected: trust.current().cursor,
                    trusted,
                })
                .await
                .unwrap();
        }
    }
    if changed == Some("worktree") {
        replace_managed_worktree(&mut peer, workspace, worktree.as_ref().unwrap()).await;
    }
    drop((peer, trust));
    stop.send(()).unwrap();
    serving.await.unwrap().unwrap();

    if changed == Some("transcript") {
        let transcript = provider_root.join("home").join(TRANSCRIPT);
        let original = provider_root.join("original-rollout");
        fs::rename(&transcript, &original).unwrap();
        fs::copy(original, transcript).unwrap();
    }
    let executable = profile.executable.clone();
    let mut runtime = config.start_local_terminals().await.unwrap();
    runtime
        .configure_agent_launches(BTreeMap::from([(AgentProvider::Codex, profile)]))
        .unwrap();
    let (stop, stopped) = oneshot::channel();
    let serving = tokio::spawn(runtime.serve(async {
        let _ = stopped.await;
    }));
    let mut peer = Peer::open(&config).await;
    let restored = peer.call::<rpc::Sessions>(&()).await.sessions.remove(0);
    assert_ne!(restored.id.epoch, session.epoch);
    assert_eq!(restored.id.panel, session.panel);
    if changed.is_some_and(|change| change != "resume-spawn") {
        assert_eq!(restored.state, rpc::SessionState::Idle, "{changed:?}");
        assert!(!restored.can_resume_agent);
        if use_worktree {
            reject::<rpc::ResumeAgent>(
                &mut peer,
                &rpc::ResumeAgentRequest {
                    session: restored.id.clone(),
                    source: Cursor {
                        epoch: restored.id.epoch.clone(),
                        ..old_source
                    },
                    operation: 1,
                },
                RpcErrorCode::Gone,
            )
            .await;
        }
        assert!(!provider_root.join("resume-argv").exists());
        assert!(!provider_root.join("resume-cwd").exists());
    } else {
        assert_eq!(restored.state, rpc::SessionState::Exited);
        assert!(restored.can_resume_agent);
        assert!(!restored.can_continue);
        assert!(!provider_root.join("resume-argv").exists());
        let stale = rpc::ResumeAgentRequest {
            session,
            source: old_source,
            operation: 1,
        };
        reject::<rpc::ResumeAgent>(&mut peer, &stale, RpcErrorCode::Gone).await;
        let source = cursor(&mut peer, restored.terminal.unwrap()).await;
        let mut request = rpc::ResumeAgentRequest {
            session: restored.id,
            source,
            operation: 1,
        };
        if changed == Some("resume-spawn") {
            let original = fs::read(&executable).unwrap();
            fs::write(
                &executable,
                format!(
                    "#!{}\n",
                    provider_root.join("missing-interpreter").display()
                ),
            )
            .unwrap();
            let failed = retry_capacity::<rpc::ResumeAgent>(&mut peer, &request).await;
            assert_eq!(
                failed.outcome,
                rpc::LaunchOutcome::Rejected {
                    reason: rpc::LaunchRejection::Internal
                }
            );
            let catalog = peer.call::<rpc::Sessions>(&()).await;
            let [still_exited] = catalog.sessions.as_slice() else {
                panic!("failed resume must leave exactly the original terminal session");
            };
            assert_eq!(still_exited.id, request.session);
            assert_eq!(still_exited.terminal, Some(request.source.terminal));
            assert_eq!(still_exited.state, rpc::SessionState::Exited);
            assert!(still_exited.can_resume_agent);
            assert!(!provider_root.join("resume-argv").exists());
            assert_eq!(
                retry_capacity::<rpc::ResumeAgent>(&mut peer, &request).await,
                failed
            );
            fs::write(&executable, original).unwrap();
            request.operation += 1;
            request.source = cursor(&mut peer, request.source.terminal).await;
        }
        let started = peer.call::<rpc::ResumeAgent>(&request).await;
        assert!(
            matches!(started.outcome, rpc::LaunchOutcome::Started { .. }),
            "{started:?}"
        );
        assert_eq!(peer.call::<rpc::ResumeAgent>(&request).await, started);
        wait_file(&provider_root.join("resume-ready")).await;
        assert_eq!(
            fs::read(provider_root.join("resume-argv")).unwrap(),
            b"resume\0fixture-session\0"
        );
        assert_eq!(
            fs::read_to_string(provider_root.join("resume-cwd")).unwrap(),
            format!("{}\n", expected_cwd.display()),
        );
        fs::write(provider_root.join("resume-exit"), []).unwrap();
        wait_session(&mut peer, rpc::SessionState::Exited).await;
    }
    drop(peer);
    stop.send(()).unwrap();
    serving.await.unwrap().unwrap();
}

struct ManagedResumeWorktree {
    id: WorktreeId,
    path: PathBuf,
    registration: FilePath,
    locked: bool,
    commit: String,
}

async fn prepare_managed_worktree(peer: &mut Peer) -> ManagedResumeWorktree {
    let commit = peer.call::<repo::Status>(&()).await.head.unwrap();
    let created = peer
        .call::<repo::CreateWorktree>(&repo::CreateWorktreeRequest {
            name: "codex-resume-fixture".into(),
            commit: commit.clone(),
        })
        .await;
    let repo::LinkedCheckout::Ready {
        path: FilePath::Utf8(path),
    } = created.checkout
    else {
        panic!("expected a verified native Codex fixture checkout");
    };
    let DocumentRpcResult::Value(snapshot) = peer.call::<document_rpc::Snapshot>(&()).await else {
        panic!("expected a worktree document snapshot");
    };
    let (id, record) = snapshot.document.worktrees.iter().next().unwrap();
    assert_eq!(snapshot.document.worktrees.len(), 1);
    assert_eq!(record.path, path);
    assert_eq!(record.status, cate_model::WorktreeStatus::Ready);
    assert_eq!(snapshot.sequence, snapshot.durable_through);
    let opened = peer
        .call::<document_rpc::Apply>(&DocumentMutation {
            epoch: snapshot.epoch,
            base_sequence: snapshot.sequence,
            key: OperationKey {
                client: ClientId::new("provider-contracts").unwrap(),
                counter: 1,
            },
            batch: Batch {
                operations: vec![Operation::CreatePanel {
                    id: panel(AgentProvider::Codex),
                    panel: Panel {
                        kind: PanelKind::Terminal,
                        title: "codex".into(),
                        canvas: None,
                        worktree: Some(id.clone()),
                        fields: BTreeMap::new(),
                    },
                    target: PlacementTarget::window(WindowId::main()),
                }],
                discard: Default::default(),
            },
        })
        .await;
    assert!(matches!(opened, DocumentRpcResult::Value(_)), "{opened:?}");
    ManagedResumeWorktree {
        id: id.clone(),
        path: path.into(),
        registration: created.registration,
        locked: created.locked,
        commit,
    }
}

async fn replace_managed_worktree(
    peer: &mut Peer,
    workspace: &Path,
    worktree: &ManagedResumeWorktree,
) {
    let current = worktree.path.to_str().unwrap();
    let original = worktree.path.with_file_name("original-codex-checkout");
    if worktree.locked {
        fixture_git(workspace, &["worktree", "unlock", current]);
    }
    fixture_git(
        workspace,
        &["worktree", "move", current, original.to_str().unwrap()],
    );
    fixture_git(
        workspace,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            current,
            &worktree.commit,
        ],
    );
    let replacement = peer
        .call::<repo::Worktrees>(&())
        .await
        .linked
        .into_iter()
        .find(|entry| {
            matches!(&entry.checkout, repo::LinkedCheckout::Ready { path: FilePath::Utf8(path) }
                if Path::new(path) == worktree.path)
        })
        .expect("native Git registered the same-path replacement");
    assert_ne!(replacement.registration, worktree.registration);
    let adopted = peer
        .call::<repo::AdoptWorktree>(&repo::AdoptWorktreeRequest {
            registration: replacement.registration.clone(),
            observation: replacement.observation.unwrap(),
        })
        .await;
    assert_eq!(adopted.registration, replacement.registration);
}

fn fixture_git(root: &Path, args: &[&str]) {
    let output = std::process::Command::new("/usr/bin/git")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .current_dir(root)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "user.name=Cate Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgSign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

pub(super) async fn reply<M: RpcMethod>(peer: &mut Peer, args: &M::Params) -> Reply {
    let expected = peer.send::<M>(args).await;
    let Some(Frame::Control(Message::Response { id, reply })) =
        peer.read.next_frame().await.unwrap()
    else {
        panic!("missing resume fixture response");
    };
    assert_eq!(id, expected);
    reply
}

/// The trust worker answers ResourceExhausted while hook or reaper work holds
/// it, before the request ran; like every client, retry until it decides.
async fn reject<M: RpcMethod>(peer: &mut Peer, args: &M::Params, expected: RpcErrorCode) {
    let actual = timeout(WAIT, async {
        loop {
            match reply::<M>(peer, args).await {
                Reply::Error(error) if error.code == RpcErrorCode::ResourceExhausted => {
                    sleep(Duration::from_millis(10)).await;
                }
                reply => return reply,
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{} fixture request remained busy", M::SPEC.name));
    assert!(
        matches!(&actual, Reply::Error(error) if error.code == expected),
        "{actual:?}"
    );
}

async fn cursor(peer: &mut Peer, terminal: u64) -> Cursor {
    retry_capacity::<rpc::List>(peer, &())
        .await
        .terminals
        .into_iter()
        .find(|row| row.cursor.terminal == terminal)
        .unwrap()
        .cursor
}

async fn retry_capacity<M: RpcMethod>(peer: &mut Peer, args: &M::Params) -> M::Output {
    timeout(WAIT, async {
        loop {
            match reply::<M>(peer, args).await {
                Reply::Ok(value) => return M::decode_output(value).unwrap(),
                Reply::Error(error) if error.code == RpcErrorCode::ResourceExhausted => {}
                reply => panic!("{} fixture request failed: {reply:?}", M::SPEC.name),
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{} fixture request remained busy", M::SPEC.name))
}

async fn wait_session(peer: &mut Peer, state: rpc::SessionState) -> rpc::SessionInfo {
    timeout(WAIT, async {
        loop {
            match reply::<rpc::Sessions>(peer, &()).await {
                Reply::Ok(value) => {
                    let row = rpc::Sessions::decode_output(value)
                        .unwrap()
                        .sessions
                        .remove(0);
                    if row.state == state {
                        return row;
                    }
                }
                Reply::Error(error) if error.code == RpcErrorCode::ResourceExhausted => {}
                reply => panic!("resume fixture session lookup: {reply:?}"),
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("terminal never reached {state:?}"))
}
