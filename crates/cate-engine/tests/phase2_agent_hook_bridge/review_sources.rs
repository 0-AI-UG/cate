use super::*;
use cate_protocol::{
    agent_rpc::{EditDiffRequest, EditHistory, EditHistoryRequest, ReadEditDiff},
    file_rpc::FilePath,
    repository_rpc::{ChangeKind, DiffSide},
};

fn edit_hooks(provider: AgentProvider, cwd: &Path, file: &str, session: &str) -> (Value, Value) {
    let patch =
        format!("*** Begin Patch\n*** Update File: {file}\n@@\n-before\n+after\n*** End Patch\n");
    match provider {
        AgentProvider::ClaudeCode => (
            json!({"hook_event_name": "SessionStart", "session_id": session}),
            json!({"hook_event_name": "PostToolUse", "session_id": session, "cwd": cwd,
                "tool_name": "Edit", "tool_use_id": "edit",
                "tool_input": {"file_path": file, "old_string": "before", "new_string": "after"}}),
        ),
        AgentProvider::Codex => (
            json!({"hook_event_name": "SessionStart", "session_id": session}),
            json!({"hook_event_name": "PostToolUse", "session_id": session, "cwd": cwd,
                "tool_name": "apply_patch", "tool_use_id": "edit",
                "tool_input": {"command": patch},
                "tool_response": "Exit code: 0\nOutput:\nSuccess. Updated the following files:\n"}),
        ),
        AgentProvider::Cursor => (
            json!({"hook_event_name": "sessionStart", "conversation_id": session}),
            json!({"hook_event_name": "afterFileEdit", "conversation_id": session,
                "workspace_roots": [cwd], "file_path": file, "tool_use_id": "edit",
                "edits": [{"old_string": "before", "new_string": "after"}]}),
        ),
        AgentProvider::Grok => (
            json!({"hookEventName": "session_start", "sessionId": session}),
            json!({"hookEventName": "post_tool_use", "sessionId": session, "cwd": cwd,
                "toolName": "search_replace", "toolUseId": "edit", "toolInput": {"file_path": file},
                "toolResult": {"type": "SearchReplace", "EditsApplied": {
                    "absolute_path": cwd.join(file), "old_string": "before", "new_string": "after",
                    "tool_output_for_prompt": format!("The file {file} has been updated successfully.")}}}),
        ),
        AgentProvider::Kiro => (
            json!({"hook_event_name": "SessionStart", "session_id": session}),
            json!({"hook_event_name": "PostToolUse", "session_id": session, "cwd": cwd,
                "tool_name": "str_replace", "tool_use_id": "edit", "tool_response": {"success": true},
                "tool_input": {"path": file, "oldStr": "before", "newStr": "after"}}),
        ),
        AgentProvider::OpenCode => (
            json!({"type": "session.created", "sessionID": session, "directory": cwd}),
            json!({"type": "message.part.updated", "sessionID": session, "directory": cwd, "part": {
                "type": "tool", "tool": "edit", "callID": "edit", "sessionID": session,
                "state": {"status": "completed", "input": {
                    "filePath": file, "oldString": "before", "newString": "after"}}}}),
        ),
        AgentProvider::Pi => unreachable!("the legacy matrix had six providers"),
    }
}

#[tokio::test]
#[ignore = "spawned only inside a disposable edit source PTY"]
async fn publish_provider_edit_from_its_own_terminal() {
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
    let (start, edit) = edit_hooks(provider, &cwd, file, conversation);
    peer.call::<api::ReportAgentHook>(&api::AgentHookReport {
        payload: start.as_object().unwrap().clone(),
    })
    .await;
    assert_eq!(fs::read_to_string(cwd.join(file)).unwrap(), "before\n");
    fs::write(cwd.join(file), b"after\n").unwrap();
    let report = api::AgentHookReport {
        payload: edit.as_object().unwrap().clone(),
    };
    peer.call::<api::ReportAgentHook>(&report).await;
    peer.call::<api::ReportAgentHook>(&report).await;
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
            b"#!/bin/sh\nexec \"$CATE_AGENT_FIXTURE\" --ignored --exact review_sources::publish_provider_edit_from_its_own_terminal --nocapture\n"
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
        fs::write(workspace.join(file), b"before\n").unwrap();
        fs::write(workspace.join("fixture-edit-input"), file).unwrap();
        eprintln!("Running {provider:?} edit fixture for {file}");
        let target = launch_agent(&mut peer, panel, provider).await;
        wait_for_file(&workspace.join(format!("{file}.complete"))).await;
        sources.push(target.session);
    }

    let read = EditHistoryRequest {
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
                source: Some(source.clone()),
                ..read.clone()
            })
            .await;
        assert_eq!(scoped.records.len(), 1);
        let edit = &scoped.records[0];
        assert_eq!(
            (&edit.source, edit.provider, edit.conversation.as_str()),
            (source, provider, conversation)
        );
        assert_eq!(edit.files.len(), 1);
        let changed = &edit.files[0].changed;
        assert_eq!(changed.path, FilePath::Utf8(file.into()));
        assert_eq!(changed.kind, ChangeKind::Modified);
        let diff = peer
            .call::<ReadEditDiff>(&EditDiffRequest {
                record: edit.id,
                path: changed.path.clone(),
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
async fn authenticated_review_history_isolates_all_six_native_agent_sources() {
    for provider in [
        AgentProvider::ClaudeCode,
        AgentProvider::Codex,
        AgentProvider::Cursor,
        AgentProvider::Grok,
        AgentProvider::Kiro,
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
        verify_provider_review_scope([AgentProvider::Codex, AgentProvider::Grok]),
    )
    .await
    .expect("mixed-provider native Review fixture timed out");
}
