use super::*;
use cate_protocol::{
    agent_rpc::{EditDiffRequest, EditHistory, EditHistoryRequest, ReadEditDiff},
    file_rpc::FilePath,
    repository_rpc::{ChangeKind, DiffSide},
};

/// What a CLI's hooks send before and after it writes a file.
fn edit_hooks(provider: AgentProvider, cwd: &Path, session: &str) -> [Vec<Value>; 2] {
    let claude = |event: &str, tool: &str| {
        json!({"hook_event_name": event, "session_id": session, "cwd": cwd,
            "tool_name": tool, "tool_use_id": "edit", "tool_input": {"file_path": "bridge.ts"}})
    };
    let start = json!({"hook_event_name": "SessionStart", "session_id": session, "cwd": cwd});
    let opencode = |status: &str| json!({"type": "session.status", "sessionID": session, "directory": cwd, "status": {"type": status}});
    match provider {
        AgentProvider::ClaudeCode => [
            vec![start, claude("PreToolUse", "Edit")],
            vec![claude("PostToolUse", "Edit")],
        ],
        AgentProvider::Codex => [
            vec![start, claude("PreToolUse", "apply_patch")],
            vec![claude("PostToolUse", "apply_patch")],
        ],
        AgentProvider::OpenCode => [
            vec![
                json!({"type": "session.created", "sessionID": session, "directory": cwd}),
                opencode("busy"),
            ],
            vec![
                json!({"type": "message.part.updated", "sessionID": session, "directory": cwd, "part": {
                    "type": "tool", "tool": "edit", "callID": "edit", "sessionID": session,
                    "state": {"status": "completed", "input": {}}}}),
                opencode("idle"),
            ],
        ],
        AgentProvider::Pi => unreachable!("Pi reports its edits through its extension"),
    }
}

#[tokio::test]
#[ignore = "spawned only inside a disposable edit source PTY"]
async fn publish_provider_edit_from_its_own_terminal() {
    if !hook_fixture_child_requested() {
        return;
    }
    let provider: AgentProvider =
        serde_json::from_str(&std::env::var("CATE_FIXTURE_EDIT_PROVIDER").unwrap()).unwrap();
    let cwd = std::env::current_dir().unwrap();
    let file = fs::read_to_string(cwd.join("fixture-edit-input")).unwrap();
    let file = file.as_str();
    let conversation = match file {
        "own.ts" => "ses_one",
        "other.ts" => "ses_two",
        _ => panic!("unexpected fixture file {file:?}"),
    };
    let socket = PathBuf::from(std::env::var_os("CATE_SOCKET").unwrap());
    let token = cate_protocol::CallerToken::parse(std::env::var("CATE_TOKEN").unwrap()).unwrap();
    let (read, write) = NegotiatedConnection::connect_caller(
        connect_local(&socket).await.unwrap(),
        VersionInfo::default(),
        token,
        Instant::now() + Duration::from_secs(3),
    )
    .await
    .unwrap()
    .into_parts();
    let mut peer = Peer {
        read,
        write,
        next: 1,
    };
    let [before, after] = edit_hooks(provider, &cwd, conversation);
    let report = |payload: Value| api::AgentHookReport {
        payload: payload.as_object().unwrap().clone(),
    };
    for payload in before {
        peer.call::<api::ReportAgentHook>(&report(payload)).await;
    }
    assert_eq!(fs::read_to_string(cwd.join(file)).unwrap(), "before\n");
    fs::write(cwd.join(file), b"after\n").unwrap();
    for payload in after {
        let report = report(payload);
        peer.call::<api::ReportAgentHook>(&report).await;
        peer.call::<api::ReportAgentHook>(&report).await;
    }
    fs::write(cwd.join(format!("{file}.complete")), b"").unwrap();
    wait_for_file(&cwd.join("close-fixture-terminals")).await;
}

async fn verify_provider_review_scope(providers: [AgentProvider; 2]) {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let workspace = fixture.root().join("p");
    let home = fixture.root().join("home");
    fs::create_dir(&workspace).unwrap();
    fs::create_dir(&home).unwrap();
    fs::write(
        workspace.join("unrelated.ts"),
        b"unreported workspace edit\n",
    )
    .unwrap();
    for file in ["own.ts", "other.ts"] {
        fs::write(workspace.join(file), b"before\n").unwrap();
    }
    commit_all(&workspace, &["fixture-*", "*.complete", "close-*"]);
    let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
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
    let mut profiles = BTreeMap::new();
    for provider in providers {
        if profiles.contains_key(&provider) {
            continue;
        }
        let executable = fixture.root().join(provider.definition().executable);
        fs::write(&executable,
            b"#!/bin/sh\nCATE_TEST_PTY_CHILD=1 exec \"$CATE_AGENT_FIXTURE\" --ignored --exact review_sources::publish_provider_edit_from_its_own_terminal --nocapture\n"
        ).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        profiles.insert(
            provider,
            AgentLaunchProfile {
                executable,
                environment: BTreeMap::from([
                    (
                        "CATE_AGENT_FIXTURE".into(),
                        std::env::current_exe().unwrap().to_str().unwrap().into(),
                    ),
                    (
                        "CATE_FIXTURE_EDIT_PROVIDER".into(),
                        serde_json::to_string(&provider).unwrap(),
                    ),
                ]),
                hook_bridge: None,
            },
        );
    }
    runtime.configure_agent_launches(profiles).unwrap();
    let trust = runtime.trust();
    trust
        .change(TrustChange {
            expected: trust.current().cursor,
            trusted: true,
        })
        .await
        .unwrap();
    drop(trust);
    let primary = PanelId::new("primary-edit-terminal").unwrap();
    let other = PanelId::new("other-edit-terminal").unwrap();
    let doc = runtime.document_handle();
    add_terminal(doc, &primary, 1).await;
    add_terminal(doc, &other, 2).await;
    let (shutdown, stopped) = tokio::sync::oneshot::channel();
    let serving = tokio::spawn(runtime.serve(async {
        let _ = stopped.await;
    }));
    let mut peer = connect_owner(&config).await;
    let mut sources = Vec::new();
    for ((panel, file), provider) in [(&primary, "own.ts"), (&other, "other.ts")]
        .into_iter()
        .zip(providers)
    {
        fs::write(workspace.join("fixture-edit-input"), file).unwrap();
        eprintln!("Running {provider:?} edit fixture for {file}");
        let target = launch_agent(&mut peer, panel, provider).await;
        wait_for_file(&workspace.join(format!("{file}.complete"))).await;
        sources.push(target.session);
    }

    let read = EditHistoryRequest {
        checkout: None,
        source: None,
        before: None,
        limit: 8,
    };
    let all = peer.call::<EditHistory>(&read).await;
    assert_eq!(all.records.len(), 2, "{providers:?} edit history: {all:?}");
    for ((source, conversation, file), provider) in [
        (&sources[0], "ses_one", "own.ts"),
        (&sources[1], "ses_two", "other.ts"),
    ]
    .into_iter()
    .zip(providers)
    {
        let scoped = peer
            .call::<EditHistory>(&EditHistoryRequest {
                source: Some(source.panel.clone()),
                ..read.clone()
            })
            .await;
        assert_eq!(scoped.records.len(), 1);
        let edit = &scoped.records[0];
        assert_eq!(
            (
                &edit.source,
                edit.provider.clone(),
                edit.conversation.as_str()
            ),
            (source, provider.into(), conversation)
        );
        assert_eq!(edit.files.len(), 1);
        let changed = &edit.files[0].changed;
        assert_eq!(changed.path, FilePath::Utf8(file.into()));
        assert_eq!(changed.kind, ChangeKind::Modified);
        let diff = peer
            .call::<ReadEditDiff>(&EditDiffRequest {
                record: edit.id,
                path: changed.path.clone(),
                page: 0,
            })
            .await
            .fragment
            .unwrap();
        let (DiffSide::Text { text: before }, DiffSide::Text { text: after }) =
            (diff.old, diff.new)
        else {
            panic!("{provider:?} edit must retain both text sides");
        };
        assert_eq!(before.lines().collect::<Vec<_>>(), ["before"]);
        assert_eq!(after.lines().collect::<Vec<_>>(), ["after"]);
    }
    let reopened = peer.call::<EditHistory>(&read).await;
    assert_eq!(reopened.records, all.records);
    fs::write(workspace.join("close-fixture-terminals"), b"").unwrap();
    drop(peer);
    shutdown.send(()).unwrap();
    serving.await.unwrap().unwrap();
    eprintln!("Verified exact terminal-scoped native captures for {providers:?}");
}

#[tokio::test]
async fn authenticated_review_history_isolates_each_native_agent_source() {
    for provider in [
        AgentProvider::ClaudeCode,
        AgentProvider::Codex,
        AgentProvider::OpenCode,
    ] {
        timeout(
            Duration::from_secs(12),
            verify_provider_review_scope([provider; 2]),
        )
        .await
        .unwrap_or_else(|_| panic!("native {provider:?} edit scope timed out"));
    }
}

#[tokio::test]
async fn filtering_native_review_preserves_two_different_provider_sources() {
    timeout(
        Duration::from_secs(12),
        verify_provider_review_scope([AgentProvider::Codex, AgentProvider::ClaudeCode]),
    )
    .await
    .expect("mixed-provider native Review fixture timed out");
}

#[tokio::test]
#[ignore = "spawned only inside a disposable Claude edit bridge PTY"]
async fn publish_edit_through_generated_claude_stdin_bridge() {
    if !hook_fixture_child_requested() {
        return;
    }
    let cwd = std::env::current_dir().unwrap();
    let settings =
        serde_json::from_slice(&fs::read(".claude/settings.local.json").unwrap()).unwrap();
    let [mut before, mut after] = edit_hooks(AgentProvider::ClaudeCode, &cwd, SESSION);
    let transcript = PathBuf::from(std::env::var_os("CATE_FIXTURE_TRANSCRIPT").unwrap());
    for hook in before.iter_mut().chain(&mut after) {
        hook["transcript_path"] = json!(transcript);
    }
    let send = |hook: &Value| {
        generated_hook(&settings, hook["hook_event_name"].as_str().unwrap(), hook);
    };
    before.iter().for_each(send);
    assert_eq!(fs::read_to_string("bridge.ts").unwrap(), "before\n");
    fs::write("bridge.ts", "after\n").unwrap();
    after.iter().for_each(send);
    fs::write("generated-edit-reported", b"").unwrap();
    wait_for_file(Path::new("retire-generated-edit")).await;
}

#[tokio::test]
async fn generated_claude_stdin_edit_bridge_retains_review_and_names_the_conversation_step() {
    timeout(Duration::from_secs(20), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let workspace = root.join("p");
        let home = root.join("home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        fs::write(workspace.join("bridge.ts"), "before\n").unwrap();
        commit_all(&workspace, &["*generated-edit*", ".claude/"]);
        let claude = root.join("claude-home");
        let project_slug: String = workspace
            .to_str().unwrap().chars()
            .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
            .collect();
        let transcripts = claude.join("projects").join(project_slug);
        fs::create_dir_all(&transcripts).unwrap();
        let transcript = transcripts.join(format!("{SESSION}.jsonl"));
        let user = json!({
            "type": "user", "sessionId": SESSION, "cwd": workspace,
            "uuid": "1a7d46a4-4cc0-4d64-a0d8-e341d229ac29", "parentUuid": null,
            "message": {"role": "user", "content": "Make the fixture edit"}
        });
        fs::write(&transcript, format!("{user}\n")).unwrap();
        let profile = || TerminalShellProfile {
            preferred: Some(ShellCandidate {
                program: "/bin/sh".into(),
                args: vec![],
            }),
            fallbacks: vec![],
            home: home.clone(),
            terminal_type: "xterm-256color".into(),
            environment: BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]),
        };
        let executable = root.join("claude");
        fs::write(
            &executable,
            b"#!/bin/sh\nCATE_TEST_PTY_CHILD=1 exec \"$CATE_AGENT_FIXTURE\" --ignored --exact review_sources::publish_edit_through_generated_claude_stdin_bridge --nocapture\n",
        )
        .unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let bridge = root.join("private edit bridge");
        symlink(
            std::env::var_os("CATE_TEST_CLI").expect("inject the Cargo-built cate CLI"),
            &bridge,
        )
        .unwrap();

        let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
        let mut runtime = config.start_local_terminals_with_shell(profile()).await.unwrap();
        runtime
            .configure_agent_launches(BTreeMap::from([(
                AgentProvider::ClaudeCode,
                AgentLaunchProfile {
                    executable,
                    environment: BTreeMap::from([
                        (
                            "CATE_AGENT_FIXTURE".into(),
                            std::env::current_exe().unwrap().to_str().unwrap().into(),
                        ),
                        ("CLAUDE_CONFIG_DIR".into(), claude.to_str().unwrap().into()),
                        ("CATE_FIXTURE_TRANSCRIPT".into(), transcript.to_str().unwrap().into()),
                    ]),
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
        trust
            .set_agent_hook_mode(agent::HookModeChange {
                expected: trust.agent_hook_policy().await.unwrap().cursor,
                provider: AgentProvider::ClaudeCode,
                mode: AgentHookMode::On,
            })
            .await
            .unwrap();
        drop(trust);

        let panel = PanelId::new("generated-edit-source").unwrap();
        add_terminal(runtime.document_handle(), &panel, 1).await;
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let mut peer = connect_owner(&config).await;
        let target = launch_agent(&mut peer, &panel, AgentProvider::ClaudeCode).await;
        wait_for_file(&workspace.join("generated-edit-reported")).await;
        let request = EditHistoryRequest { checkout: None, source: Some(target.session.panel.clone()), before: None, limit: 8 };
        let history = peer.call::<EditHistory>(&request).await;
        let [record] = history.records.as_slice() else {
            panic!("generated bridge must retain exactly one authenticated edit");
        };
        assert_eq!(record.provider, AgentProvider::ClaudeCode.into());
        assert_eq!(record.source, target.session);
        assert_eq!(record.conversation, SESSION);
        assert_eq!(record.files.len(), 1);
        assert_eq!(record.files[0].changed.path, FilePath::Utf8("bridge.ts".into()));
        let selected = EditDiffRequest { record: record.id, path: record.files[0].changed.path.clone(), page: 0 };
        let diff = peer.call::<ReadEditDiff>(&selected).await;
        let fragment = diff.fragment.as_ref().unwrap();
        assert_eq!(fragment.old, DiffSide::Text { text: "before\n".into() });
        assert_eq!(fragment.new, DiffSide::Text { text: "after\n".into() });

        let mut conversation = cate_client::AgentConversationFeed::new(target);
        conversation.apply(peer.call::<agent::PollConversation>(&conversation.request()).await).unwrap();
        let [step] = conversation.snapshot().unwrap().steps.as_slice() else {
            panic!("the generated bridge must also retain exactly one Conversation step");
        };
        assert_eq!(step.tool, "Edit");
        assert_eq!(step.subject.as_deref(), Some("bridge.ts"));

        fs::write(workspace.join("retire-generated-edit"), b"").unwrap();
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();

        let runtime = config.start_local_terminals_with_shell(profile()).await.unwrap();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let mut peer = connect_owner(&config).await;
        assert_eq!(peer.call::<EditHistory>(&request).await.records, history.records);
        assert_eq!(peer.call::<ReadEditDiff>(&selected).await, diff);
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .expect("disposable generated Claude edit bridge fixture timed out");
}
