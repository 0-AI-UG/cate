use super::*;
use cate_model::{Relation, RelationId, RelationKind};

#[tokio::test]
#[ignore = "spawned only inside a disposable Codex relation PTY"]
async fn report_prompts_with_a_related_panel() {
    timeout(Duration::from_secs(8), async {
        let settings: Value = serde_json::from_slice(&fs::read(".codex/hooks.json").unwrap()).unwrap();
        for (index, turn) in [(1, "first-relation-turn"), (2, "second-relation-turn")] {
            let cwd = std::env::current_dir().unwrap();
            let payload = json!({
                "session_id": SESSION, "turn_id": turn, "cwd": cwd,
                "hook_event_name": "UserPromptSubmit", "prompt": "Inspect this workspace",
            });
            let output = invoke_generated_hook(&settings, "UserPromptSubmit", &payload);
            fs::write(format!("relation-{index}-reply"), output).unwrap();
            let stop = json!({"session_id": SESSION, "turn_id": turn, "cwd": cwd, "hook_event_name": "Stop"});
            generated_hook(&settings, "Stop", &stop);
            fs::write(format!("relation-{index}-finished"), b"").unwrap();
        }
        wait_for_file(Path::new("retire-relation-provider")).await;
    }).await.expect("disposable relation prompt fixture did not finish");
}

#[tokio::test]
#[ignore = "gap: native-prompt-relation-context-missing"]
async fn generated_native_prompt_delivers_the_related_panel_once() {
    timeout(Duration::from_secs(20), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        let home = fixture.root().join("home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        let executable = fixture.root().join(AgentProvider::Codex.definition().executable);
        fs::write(
            &executable,
            b"#!/bin/sh\nexec \"$CATE_AGENT_FIXTURE\" --ignored --exact relation_prompt::report_prompts_with_a_related_panel --nocapture\n",
        ).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let cli = PathBuf::from(std::env::var_os("CATE_TEST_CLI").expect("inject the Cargo-built cate CLI"));
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let mut runtime = config.start_local_terminals_with_shell(TerminalShellProfile {
            preferred: Some(ShellCandidate { program: "/bin/sh".into(), args: vec![] }),
            fallbacks: vec![], home, terminal_type: "xterm-256color".into(),
            environment: BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]),
        }).await.unwrap();
        runtime.configure_agent_launches(BTreeMap::from([(
            AgentProvider::Codex,
            AgentLaunchProfile {
                executable,
                environment: BTreeMap::from([("CATE_AGENT_FIXTURE".into(), std::env::current_exe().unwrap().to_str().unwrap().into())]),
                hook_bridge: Some(cli),
            },
        )])).unwrap();
        let trust = runtime.trust();
        trust.change(TrustChange { expected: trust.current().cursor, trusted: true }).await.unwrap();
        trust.set_agent_hook_mode(agent::HookModeChange {
            expected: trust.agent_hook_policy().await.unwrap().cursor,
            provider: AgentProvider::Codex,
            mode: AgentHookMode::On,
        }).await.unwrap();
        drop(trust);

        let title = "Checkout investigation Browser";
        let terminal_id = PanelId::new("relation-agent").unwrap();
        let browser_id = PanelId::new("relation-browser").unwrap();
        let relation_id = RelationId::new("agent-uses-browser").unwrap();
        let document = runtime.document_handle().clone();
        add_terminal(&document, &terminal_id, 1).await;
        let current = document.snapshot().await.unwrap();
        let relation = Relation {
            from: terminal_id.clone(), to: browser_id.clone(), kind: RelationKind::Use,
            label: None, from_side: None, to_side: None, waypoint: None,
        };
        document.apply(DocumentMutation {
            epoch: current.epoch.clone(), base_sequence: current.sequence,
            key: OperationKey { client: ClientId::new("relation-prompt-fixture").unwrap(), counter: 1 },
            batch: Batch {
                operations: vec![
                    Operation::CreatePanel {
                        id: browser_id,
                        panel: Panel { kind: PanelKind::Browser, title: title.into(), fields: BTreeMap::new(), canvas: None, worktree: None },
                        target: PlacementTarget::Tab { stack: DockId::new("main").unwrap(), index: 1 },
                    },
                    Operation::AddRelation { id: relation_id.clone(), relation: relation.clone() },
                ],
                discard: Default::default(),
            },
        }).await.unwrap();
        assert_eq!(document.snapshot().await.unwrap().document.relations[&relation_id], relation);

        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let mut peer = connect_owner(&config).await;
        let target = launch_agent(&mut peer, &terminal_id, AgentProvider::Codex).await;
        wait_for_file(&workspace.join("relation-2-finished")).await;
        let completed = peer.call::<agent::Activity>(&()).await;
        assert_eq!(completed.turn_completions[0].terminal, target);
        assert_eq!(completed.turn_completions[0].sequence, 2);
        let first = fs::read(workspace.join("relation-1-reply")).unwrap();
        let second = fs::read(workspace.join("relation-2-reply")).unwrap();
        let after = document.snapshot().await.unwrap();
        fs::write(workspace.join("retire-relation-provider"), b"").unwrap();
        drop((peer, document));
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
        let context = |bytes: &[u8]| serde_json::from_slice::<Value>(bytes).ok()
            .and_then(|value| value["hookSpecificOutput"]["additionalContext"].as_str().map(str::to_owned));
        assert!(context(&first).is_some_and(|text| text.contains(title)),
            "the generated prompt hook omitted the related Browser from its first reply ({} bytes)", first.len());
        assert!(!context(&second).is_some_and(|text| text.contains(title)));
        assert_eq!(after.document.panels[&terminal_id].fields["relationContextMode"], "off");
        assert_eq!(after.document.relations[&relation_id], relation);
    }).await.expect("disposable native relation prompt fixture did not finish");
}
