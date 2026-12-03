use super::*;
use cate_model::AgentStatus;

#[tokio::test]
#[ignore = "spawned only inside a disposable Claude panel PTY"]
async fn panel_activity_hook_child() {
    timeout(Duration::from_secs(10), async {
        let (mut read, mut write) = hook_peer().await;
        let payload = serde_json::json!({
            "hook_event_name": "UserPromptSubmit",
            "session_id": "11111111-2222-4333-8444-555555555555",
            "turn_id": "same-turn",
            "cwd": std::env::current_dir().unwrap(),
        });
        let report = api::AgentHookReport {
            payload: payload.as_object().unwrap().clone(),
        };
        for index in 1..=2 {
            wait_for_file(Path::new(&format!("publish-turn-{index}"))).await;
            call::<api::ReportAgentHook>(&mut read, &mut write, index, &report).await;
            fs::write(format!("turn-{index}-acknowledged"), b"").unwrap();
        }
        wait_for_file(Path::new("retire-claude-panel")).await;
    })
    .await
    .expect("disposable Claude panel fixture did not finish");
}

async fn update_document(document: &DocumentHandle, counter: u64, batch: Batch) {
    let current = document.snapshot().await.unwrap();
    document
        .apply(DocumentMutation {
            epoch: current.epoch.clone(),
            base_sequence: current.sequence,
            key: OperationKey {
                client: ClientId::new("agent-panels-fixture").unwrap(),
                counter,
            },
            batch,
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn live_agent_panels_publish_only_changed_provider_state_and_remove_closed_panels() {
    timeout(Duration::from_secs(20), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let workspace = root.join("p");
        let home = root.join("home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        let codex = root.join(AgentProvider::Codex.definition().executable);
        let claude = root.join(AgentProvider::ClaudeCode.definition().executable);
        script(&codex, "exec /bin/cat");
        script(
            &claude,
            r#"exec "$CATE_AGENT_FIXTURE" --ignored --exact agent_panels::panel_activity_hook_child --nocapture"#,
        );
        let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
        let mut runtime = config.start_local_terminals_with_shell(shell(home)).await.unwrap();
        runtime
            .configure_agent_launches(BTreeMap::from([
                (
                    AgentProvider::Codex,
                    AgentLaunchProfile { executable: codex, environment: BTreeMap::new(), hook_bridge: None },
                ),
                (
                    AgentProvider::ClaudeCode,
                    AgentLaunchProfile {
                        executable: claude,
                        environment: BTreeMap::from([(
                            "CATE_AGENT_FIXTURE".into(),
                            std::env::current_exe().unwrap().to_str().unwrap().into(),
                        )]),
                        hook_bridge: None,
                    },
                ),
            ]))
            .unwrap();
        let trust = runtime.trust();
        trust
            .change(TrustChange { expected: trust.current().cursor, trusted: true })
            .await
            .unwrap();
        drop(trust);
        let codex_panel = PanelId::new("codex-panel").unwrap();
        let claude_panel = PanelId::new("claude-panel").unwrap();
        let editor = PanelId::new("editor").unwrap();
        let document = runtime.document_handle().clone();
        add_terminal(&document, &codex_panel, 1, None).await;
        add_terminal(&document, &claude_panel, 2, None).await;
        update_document(
            &document,
            1,
            Batch {
                operations: vec![Operation::CreatePanel {
                    id: editor.clone(),
                    panel: Panel {
                        kind: PanelKind::Editor,
                        title: "Editor".into(),
                        fields: Default::default(),
                        canvas: None,
                        worktree: None,
                    },
                    target: PlacementTarget::Tab { stack: DockId::new("main").unwrap(), index: 2 },
                }],
                discard: Default::default(),
            },
        )
        .await;
        assert!(document.snapshot().await.unwrap().document.panels.contains_key(&editor));

        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let (mut read, mut write) = owner_peer(&config).await;
        let codex = launch_terminal(&mut read, &mut write, 1, &codex_panel, AgentProvider::Codex).await;
        let claude = launch_terminal(&mut read, &mut write, 3, &claude_panel, AgentProvider::ClaudeCode).await;
        let mut peer = ActivityPeer { read, write, next_request: 5 };
        let idle = peer.request::<agent::Activity>(&()).await;
        assert!(idle.valid());
        assert_eq!(idle.entries.len(), 2);
        for (resource, provider) in [(&codex, AgentProvider::Codex), (&claude, AgentProvider::ClaudeCode)] {
            assert!(idle.entries.iter().any(|entry| {
                entry.session == resource.session && entry.terminal == resource.terminal && entry.provider == provider
            }));
        }
        assert!(!idle.entries.iter().any(|entry| entry.session.panel == editor));
        let unaffected = idle.entries.iter().find(|entry| entry.session == codex.session).unwrap();

        fs::write(workspace.join("publish-turn-1"), b"").unwrap();
        wait_for_file(&workspace.join("turn-1-acknowledged")).await;
        let running = peer.request::<agent::PollActivity>(&idle.cursor).await;
        assert_eq!(running.cursor.revision, idle.cursor.revision + 1);
        assert!(running.entries.iter().any(|entry| {
            entry.session == claude.session && entry.status == AgentStatus::Running
        }));
        assert_eq!(running.entries.iter().find(|entry| entry.session == codex.session), Some(unaffected));

        fs::write(workspace.join("publish-turn-2"), b"").unwrap();
        wait_for_file(&workspace.join("turn-2-acknowledged")).await;
        assert_eq!(peer.request::<agent::Activity>(&()).await, running);
        let (read, write) = owner_peer(&config).await;
        let mut observer = ActivityPeer { read, write, next_request: 1 };
        let observation = observer.request::<agent::PollActivity>(&running.cursor);
        tokio::pin!(observation);
        assert!(timeout(Duration::from_millis(100), &mut observation).await.is_err());

        update_document(
            &document,
            2,
            Batch {
                operations: vec![Operation::RemovePanel { id: claude_panel.clone() }],
                discard: [claude_panel.clone()].into_iter().collect(),
            },
        )
        .await;
        let closed = timeout(Duration::from_secs(3), &mut observation).await.unwrap();
        assert_eq!(closed.cursor.revision, running.cursor.revision + 1);
        assert_eq!(closed.entries.as_slice(), std::slice::from_ref(unaffected));
        assert!(!peer.request::<terminal::Sessions>(&()).await.sessions.iter().any(|entry| entry.id == claude.session));
        add_terminal(&document, &claude_panel, 3, None).await;
        let replacement = launch_terminal(
            &mut peer.read,
            &mut peer.write,
            peer.next_request,
            &claude_panel,
            AgentProvider::Codex,
        ).await;
        peer.next_request += 2;
        assert_eq!(replacement.session.panel, claude.session.panel);
        assert_ne!(replacement.session, claude.session);
        assert_ne!(replacement.terminal, claude.terminal);
        let replaced = peer.request::<agent::Activity>(&()).await;
        assert_eq!(replaced.entries.len(), 2);
        assert!(replaced.entries.contains(unaffected));
        assert!(replaced.entries.iter().any(|entry| entry.session == replacement.session
            && entry.terminal == replacement.terminal && entry.provider == AgentProvider::Codex));
        assert!(replaced.entries.iter().all(|entry| entry.session != claude.session));
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .expect("disposable agent panels fixture did not finish");
}
