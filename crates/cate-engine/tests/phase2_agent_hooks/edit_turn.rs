use super::*;

#[tokio::test]
#[ignore = "spawned only inside a disposable Claude edit PTY"]
async fn reused_edit_id_child() {
    if !hook_fixture_child_requested() {
        return;
    }
    timeout(Duration::from_secs(10), async {
        let (mut read, mut write) = hook_peer().await;
        let mut request = 1;
        for (index, before, after) in [(1, "old", "first"), (2, "first", "second")] {
            wait_for_file(Path::new(&format!("run-edit-{index}"))).await;
            for event in ["UserPromptSubmit", "PreToolUse", "PostToolUse", "Stop"] {
                let mut payload = serde_json::json!({
                    "hook_event_name": event,
                    "session_id": "11111111-2222-4333-8444-555555555555",
                    "cwd": std::env::current_dir().unwrap(),
                });
                if event == "PostToolUse" {
                    fs::write("same.txt", after).unwrap();
                }
                if event.ends_with("ToolUse") {
                    payload["tool_name"] = serde_json::json!("Edit");
                    payload["tool_use_id"] = serde_json::json!("same-call-id");
                    payload["tool_input"] = serde_json::json!({
                        "file_path": "same.txt",
                        "old_string": before,
                        "new_string": after,
                    });
                }
                call::<api::ReportAgentHook>(
                    &mut read,
                    &mut write,
                    request,
                    &api::AgentHookReport {
                        provider: None,
                        payload: payload.as_object().unwrap().clone(),
                    },
                )
                .await;
                request += 1;
            }
            fs::write(format!("edit-{index}-settled"), b"").unwrap();
        }
        wait_for_file(Path::new("retire-claude-edit")).await;
    })
    .await
    .expect("disposable Claude edit fixture did not finish");
}

#[tokio::test]
async fn claude_edits_without_explicit_turn_ids_keep_reused_call_ids_in_separate_turns() {
    timeout(Duration::from_secs(20), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let workspace = root.join("p");
        let home = root.join("home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        fs::write(workspace.join("same.txt"), b"old").unwrap();
        commit_all(&workspace, &["*-edit*"]);
        let executable = root.join(AgentProvider::ClaudeCode.definition().executable);
        script(
            &executable,
            r#"CATE_TEST_PTY_CHILD=1 exec "$CATE_AGENT_FIXTURE" --ignored --exact edit_turn::reused_edit_id_child --nocapture"#,
        );
        let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
        let mut runtime = config.start_local_terminals_with_shell(shell(home)).await.unwrap();
        runtime
            .configure_agent_launches(BTreeMap::from([(
                AgentProvider::ClaudeCode,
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
            .change(TrustChange { expected: trust.current().cursor, trusted: true })
            .await
            .unwrap();
        drop(trust);
        let panel_id = PanelId::new("reused-edit-call-id").unwrap();
        add_terminal(runtime.document_handle(), &panel_id, 1, None).await;
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let (mut read, mut write) = owner_peer(&config).await;
        let target = launch_terminal(&mut read, &mut write, 1, &panel_id, AgentProvider::ClaudeCode).await;
        let mut peer = ActivityPeer { read, write, next_request: 3 };
        let request = agent::EditHistoryRequest { checkout: None, source: Some(target.session.panel), before: None, limit: 2 };

        fs::write(workspace.join("run-edit-1"), b"").unwrap();
        wait_for_file(&workspace.join("edit-1-settled")).await;
        let first_turn = peer.request::<agent::Activity>(&()).await;
        assert_eq!(first_turn.turn_completions[0].terminal.terminal, target.terminal);
        assert_eq!(first_turn.turn_completions[0].sequence, 1);
        let first = peer.request::<agent::EditHistory>(&request).await;
        assert_eq!(first.records.len(), 1, "the first turn must capture its edit");
        assert_eq!(fs::read(workspace.join("same.txt")).unwrap(), b"first");
        fs::write(workspace.join("run-edit-2"), b"").unwrap();
        wait_for_file(&workspace.join("edit-2-settled")).await;
        let second_turn = peer.request::<agent::Activity>(&()).await;
        assert_eq!(second_turn.turn_completions[0].terminal.terminal, target.terminal);
        assert_eq!(second_turn.turn_completions[0].sequence, 2);
        let second = peer.request::<agent::EditHistory>(&request).await;
        assert_eq!(fs::read(workspace.join("same.txt")).unwrap(), b"second");

        fs::write(workspace.join("retire-claude-edit"), b"").unwrap();
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();

        assert_eq!(
            second.records.len(),
            2,
            "two distinct Claude turns acknowledged their edits, but one reused tool call ID collapsed them"
        );
        let previous = second.records[1].turn.as_deref().expect("first turn identity");
        let current = second.records[0].turn.as_deref().expect("second turn identity");
        assert_ne!(previous, current);
    })
    .await
    .expect("disposable Claude edit archive fixture did not finish");
}
