use super::*;
use cate_model::{Relation, RelationId, RelationKind};

#[tokio::test]
#[ignore = "spawned only inside a disposable Codex relation PTY"]
async fn report_prompts_with_a_related_panel() {
    if !hook_fixture_child_requested() {
        return;
    }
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
    let (first, second, mode) = codex_relation_replies(CodexRoute::Once).await;
    assert!(
        first
            .as_deref()
            .is_some_and(|text| text.contains("Checkout investigation Browser")),
        "the generated prompt hook omitted the related Browser from its first reply: {first:?}"
    );
    assert!(
        !second
            .as_deref()
            .is_some_and(|text| text.contains("Checkout investigation Browser"))
    );
    assert_eq!(mode.as_deref(), Some("off"));
}

#[tokio::test]
#[ignore = "gap: native-prompt-relation-context-missing"]
async fn generated_native_prompt_renders_the_exact_compact_labeled_browser_route() {
    let (first, _, _) = codex_relation_replies(CodexRoute::Compact).await;
    assert_eq!(
        first.as_deref(),
        Some(concat!(
            "<cate-connected-panels>\nRouting context:\n",
            "1. Browser 8ba53edf — Write frontend summary in here. Use it through Cate browser automation; don't open another browser.\n",
            "</cate-connected-panels>"
        ))
    );
}

#[tokio::test]
#[ignore = "gap: native-prompt-relation-context-missing"]
async fn generated_native_prompt_sends_context_without_crossing_the_next_terminal() {
    let (first, _, _) = codex_relation_replies(CodexRoute::TerminalBoundary).await;
    let text = first.expect("generated hook omitted the route through Browser to Frontend Agent");
    assert!(text.contains("App Browser"));
    assert!(text.contains("Frontend Agent"));
    assert!(text.contains("Send relevant context by running cate agent send --panel frontend"));
    assert!(!text.contains("terminal When ready"));
    assert!(!text.contains("App.tsx"));
}

#[tokio::test]
#[ignore = "gap: native-prompt-relation-context-missing"]
async fn generated_native_prompt_shortens_browser_and_terminal_references() {
    let (first, _, _) = codex_relation_replies(CodexRoute::ShortReferences).await;
    let text =
        first.expect("the prompt hook returned no context for the Browser-to-Terminal route");
    assert!(text.contains("browser 22222222"));
    assert!(text.contains("cate agent send --panel 33333333"));
    for id in [
        "11111111-source-panel-full-id",
        "22222222-browser-panel-full-id",
        "33333333-agent-panel-full-id",
    ] {
        assert!(!text.contains(id), "prompt leaked full panel ID {id}");
    }
}

#[tokio::test]
#[ignore = "gap: native-prompt-relation-context-missing"]
async fn generated_native_prompt_includes_the_custom_connection_wording() {
    let (first, _, _) = codex_relation_replies(CodexRoute::CustomWording).await;
    let text = first.expect("the prompt hook returned no context for the custom Use relation");
    assert!(text.contains(
        "Browser browser — summarizes findings from. Use it through Cate browser automation"
    ));
    assert!(!text.contains("Agent agent"));
}

#[tokio::test]
#[ignore = "gap: native-prompt-receiver-context-mode-missing"]
async fn generated_native_prompt_leaves_the_receiver_off_for_both_turns() {
    let (first, second, mode) = codex_relation_replies(CodexRoute::ContextMode("off")).await;
    assert_eq!(mode.as_deref(), Some("off"));
    assert_eq!((first, second), (None, None));
}

#[tokio::test]
async fn generated_native_prompt_does_not_consume_context_with_workspace_relations_off() {
    let (first, second, mode) = codex_relation_replies(CodexRoute::WorkspaceDisabled).await;
    assert_eq!(mode, None);
    assert_eq!((first, second), (None, None));
}

#[tokio::test]
#[ignore = "gap: native-prompt-receiver-context-mode-missing"]
async fn generated_native_prompt_preserves_always_on_context_through_two_turns() {
    let (first, second, mode) = codex_relation_replies(CodexRoute::ContextMode("always")).await;
    assert_eq!(mode.as_deref(), Some("always"));
    for (index, reply) in [first, second].into_iter().enumerate() {
        assert!(
            reply
                .as_deref()
                .is_some_and(|text| text.contains("Checkout investigation Browser")),
            "always-on turn {} omitted its related Browser: {reply:?}",
            index + 1
        );
    }
}

#[tokio::test]
async fn generated_native_prompt_keeps_receiver_unset_without_an_outgoing_relation() {
    let (first, second, mode) = codex_relation_replies(CodexRoute::IncomingOnly).await;
    assert_eq!(mode, None);
    assert_eq!((first, second), (None, None));
}

#[tokio::test]
#[ignore = "gap: native-prompt-codex-execution-guidance-missing"]
async fn generated_native_prompt_returns_execution_guidance_only_for_codex() {
    let claude =
        connected_prompt_context(AgentProvider::ClaudeCode, AgentHookMode::On, false).await;
    assert!(
        !claude
            .as_deref()
            .is_some_and(|text| text.contains("cate-execution-guidance"))
    );

    let (codex, _, _) = codex_relation_replies(CodexRoute::Once).await;
    let codex = codex
        .expect("the admitted Codex prompt reply had no additional context for execution guidance");
    assert!(codex.contains("outside the Codex sandbox"));
    assert!(codex.contains("`CATE_API` control endpoint"));
}

#[derive(Clone, Copy)]
enum CodexRoute {
    Once,
    ContextMode(&'static str),
    WorkspaceDisabled,
    IncomingOnly,
    Compact,
    ShortReferences,
    CustomWording,
    TerminalBoundary,
}

async fn codex_relation_replies(
    route: CodexRoute,
) -> (Option<String>, Option<String>, Option<String>) {
    timeout(Duration::from_secs(20), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        let home = fixture.root().join("home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        let executable = fixture.root().join(AgentProvider::Codex.definition().executable);
        fs::write(
            &executable,
            b"#!/bin/sh\nCATE_TEST_PTY_CHILD=1 exec \"$CATE_AGENT_FIXTURE\" --ignored --exact relation_prompt::report_prompts_with_a_related_panel --nocapture\n",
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

        let (source, browser, title, browser_label) = match route {
            CodexRoute::Once | CodexRoute::ContextMode(_) | CodexRoute::WorkspaceDisabled | CodexRoute::IncomingOnly => ("relation-agent", "relation-browser", "Checkout investigation Browser", None),
            CodexRoute::Compact => ("3d1f44ac-source", "8ba53edf-browser", "Browser", Some("Write frontend summary in here")),
            CodexRoute::ShortReferences => (
                "11111111-source-panel-full-id", "22222222-browser-panel-full-id", "browser", None,
            ),
            CodexRoute::CustomWording => ("agent", "browser", "Browser", Some("summarizes findings from")),
            CodexRoute::TerminalBoundary => ("backend", "browser", "App Browser", None),
        };
        let terminal_id = PanelId::new(source).unwrap();
        let browser_id = PanelId::new(browser).unwrap();
        let document = runtime.document_handle().clone();
        add_terminal(&document, &terminal_id, 1).await;
        let current = document.snapshot().await.unwrap();
        let relation = |from: &PanelId, to: &PanelId, kind, label: Option<&str>| Relation {
            from: from.clone(), to: to.clone(), kind, label: label.map(str::to_owned),
            from_side: None, to_side: None, waypoint: None,
        };
        let place = |id: &PanelId, title: &str, kind, index, fields| Operation::CreatePanel {
            id: id.clone(), panel: Panel { kind, title: title.into(), fields, canvas: None, worktree: None },
            target: PlacementTarget::Tab { stack: DockId::new("main").unwrap(), index },
        };
        let mut operations = vec![place(&browser_id, title, PanelKind::Browser, 1, BTreeMap::new())];
        let mut discard = std::collections::BTreeSet::new();
        if let CodexRoute::ContextMode(mode) = route {
            let mut receiver = current.document.panels[&terminal_id].clone();
            receiver.fields.insert("relationContextMode".into(), json!(mode));
            operations.push(Operation::ReplacePanel { id: terminal_id.clone(), panel: receiver });
            discard.insert(terminal_id.clone());
        }
        let mut edges = if matches!(route, CodexRoute::IncomingOnly) {
            vec![(RelationId::new("browser-informs-agent").unwrap(), relation(&browser_id, &terminal_id, RelationKind::Context, None))]
        } else {
            vec![(RelationId::new("agent-uses-browser").unwrap(), relation(&terminal_id, &browser_id, RelationKind::Use, browser_label))]
        };
        if matches!(route, CodexRoute::TerminalBoundary) {
            let frontend = PanelId::new("frontend").unwrap();
            let editor = PanelId::new("editor").unwrap();
            operations.extend([
                place(&frontend, "Frontend Agent", PanelKind::Terminal, 2, BTreeMap::new()),
                place(&editor, "Frontend Source", PanelKind::Editor, 3, BTreeMap::from([
                    ("filePath".into(), serde_json::to_value(cate_model::FilePath::Utf8("src/App.tsx".into())).unwrap()),
                ])),
            ]);
            edges.extend([
                (RelationId::new("browser-informs-frontend").unwrap(), relation(&browser_id, &frontend, RelationKind::Context, None)),
                (RelationId::new("frontend-uses-editor").unwrap(), relation(&frontend, &editor, RelationKind::Context, None)),
            ]);
        }
        if matches!(route, CodexRoute::ShortReferences) {
            let target = PanelId::new("33333333-agent-panel-full-id").unwrap();
            operations.push(place(&target, "Agent", PanelKind::Terminal, 2, BTreeMap::new()));
            edges.push((
                RelationId::new("browser-triggers-agent").unwrap(),
                relation(&browser_id, &target, RelationKind::Trigger, None),
            ));
        }
        operations.extend(edges.iter().map(|(id, relation)| Operation::AddRelation { id: id.clone(), relation: relation.clone() }));
        let edit = document.apply(DocumentMutation {
            epoch: current.epoch.clone(), base_sequence: current.sequence,
            key: OperationKey { client: ClientId::new("relation-prompt-fixture").unwrap(), counter: 1 },
            batch: Batch { operations, discard },
        }).await;
        if let CodexRoute::ContextMode(mode) = route {
            if edit.is_err() {
                let unchanged = document.snapshot().await.unwrap();
                assert_eq!(unchanged.sequence, current.sequence);
                assert_eq!(unchanged.document, current.document);
            }
            edit.unwrap_or_else(|error| panic!("the native document rejected receiver context mode {mode}: {error:?}"));
        } else {
            edit.unwrap();
        }
        let before = document.snapshot().await.unwrap();
        for (id, edge) in &edges {
            assert_eq!(&before.document.relations[id], edge);
        }

        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let mut peer = connect_owner(&config).await;
        if matches!(route, CodexRoute::WorkspaceDisabled) {
            use cate_protocol::runtime_rpc::{SetWorkspaceSetting, WorkspaceSettings, WorkspaceSettingsFeed, WorkspaceSettingChange};
            peer.call::<SetWorkspaceSetting>(&WorkspaceSettingChange {
                key: "panelRelationsEnabled".into(),
                value: json!(false),
            }).await;
            let WorkspaceSettingsFeed::Snapshot { values, .. } = peer.call::<WorkspaceSettings>(&()).await else {
                panic!("expected native workspace settings snapshot");
            };
            assert_eq!(values["panelRelationsEnabled"], false);
        }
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
        let context = |bytes: &[u8]| {
            if bytes.is_empty() {
                return None;
            }
            let value: Value = serde_json::from_slice(bytes).expect("native Codex prompt reply JSON");
            value["hookSpecificOutput"]["additionalContext"].as_str().map(str::to_owned)
        };
        for (id, edge) in &edges {
            assert_eq!(&after.document.relations[id], edge);
        }
        let mode = after.document.panels[&terminal_id].fields.get("relationContextMode").and_then(Value::as_str).map(str::to_owned);
        (context(&first), context(&second), mode)
    }).await.expect("disposable native relation prompt fixture did not finish")
}

#[tokio::test]
#[ignore = "spawned only inside a disposable Claude relation PTY"]
async fn report_typed_or_sent_claude_prompts() {
    if !hook_fixture_child_requested() {
        return;
    }
    timeout(Duration::from_secs(12), async {
        let cwd = std::env::current_dir().unwrap();
        let hook_settings = Path::new(".claude/settings.local.json");
        let settings: Option<Value> = hook_settings
            .is_file()
            .then(|| serde_json::from_slice(&fs::read(hook_settings).unwrap()).unwrap());
        let transcript = cwd.join("relation-claude-transcript.jsonl");
        fs::write(&transcript, b"").unwrap();
        let report = |event: &str, prompt: Option<&str>| {
            json!({
                "hook_event_name": event,
                "session_id": SESSION,
                "transcript_path": transcript,
                "cwd": cwd,
                "prompt": prompt,
            })
        };
        if let Some(settings) = &settings {
            generated_hook(settings, "SessionStart", &report("SessionStart", None));
        }
        fs::write("claude-relation-ready", b"").unwrap();
        let mut lines = std::io::stdin().lock().lines();
        for index in 1..=2 {
            let prompt = lines.next().expect("native Claude input").unwrap();
            let reply = settings.as_ref().and_then(|settings| {
                let output = invoke_generated_hook(
                    settings,
                    "UserPromptSubmit",
                    &report("UserPromptSubmit", Some(&prompt)),
                );
                generated_hook(settings, "Stop", &report("Stop", None));
                if output.is_empty() {
                    return None;
                }
                Some(serde_json::from_slice::<Value>(&output).unwrap())
            });
            let recorded = json!({
                "prompt": prompt,
                "hasHooks": settings.is_some(),
                "reply": reply,
                "editorDisk": fs::read_to_string("editor-sync-good.txt").ok(),
                "otherEditorDisk": fs::read_to_string("editor-sync-conflict.txt").ok(),
            });
            let staged = format!("claude-relation-{index}.tmp");
            fs::write(&staged, recorded.to_string()).unwrap();
            fs::rename(staged, format!("claude-relation-{index}.json")).unwrap();
        }
        wait_for_file(Path::new("claude-relation-finished")).await;
    })
    .await
    .expect("disposable Claude terminal did not receive its two prompts");
}

async fn send_relation_pty_input(
    peer: &mut Peer,
    target: &api::TerminalResource,
    sequence: u64,
    input: &[u8],
) {
    let reply = peer
        .call::<terminal::Control>(&terminal::TerminalCommand {
            epoch: target.session.epoch.clone(),
            sequence,
            terminal: target.terminal,
            action: terminal::TerminalAction::Input {
                bytes: input.to_vec(),
            },
        })
        .await;
    assert_eq!(
        reply.outcome,
        terminal::TerminalOutcome::Input {
            accepted: input.len().try_into().unwrap()
        }
    );
}

async fn attach_browser_to_agent(
    doc: &cate_engine::DocumentHandle,
    terminal: &PanelId,
    title: &str,
) {
    let browser = PanelId::new("related-browser").unwrap();
    let relation_id = RelationId::new("claude-uses-browser").unwrap();
    let relation = Relation {
        from: terminal.clone(),
        to: browser.clone(),
        kind: RelationKind::Use,
        label: None,
        from_side: None,
        to_side: None,
        waypoint: None,
    };
    let current = doc.snapshot().await.unwrap();
    doc.apply(DocumentMutation {
        epoch: current.epoch.clone(),
        base_sequence: current.sequence,
        key: OperationKey {
            client: ClientId::new("claude-relation-fixture").unwrap(),
            counter: 1,
        },
        batch: Batch {
            operations: vec![
                Operation::CreatePanel {
                    id: browser,
                    panel: Panel {
                        kind: PanelKind::Browser,
                        title: title.into(),
                        fields: BTreeMap::new(),
                        canvas: None,
                        worktree: None,
                    },
                    target: PlacementTarget::Tab {
                        stack: DockId::new("main").unwrap(),
                        index: 1,
                    },
                },
                Operation::AddRelation {
                    id: relation_id.clone(),
                    relation: relation.clone(),
                },
            ],
            discard: Default::default(),
        },
    })
    .await
    .unwrap();
    assert_eq!(
        doc.snapshot().await.unwrap().document.relations[&relation_id],
        relation
    );
}

async fn connected_prompt_context(
    provider: AgentProvider,
    hook_mode: AgentHookMode,
    from_cli: bool,
) -> Option<String> {
    timeout(Duration::from_secs(25), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        let home = fixture.root().join("home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        let cli = PathBuf::from(std::env::var_os("CATE_TEST_CLI").expect("inject Cargo-built cate CLI"));
        let executable = fixture.root().join(provider.definition().executable);
        fs::write(&executable,
            b"#!/bin/sh\nCATE_TEST_PTY_CHILD=1 exec \"$CATE_AGENT_FIXTURE\" --ignored --exact relation_prompt::report_typed_or_sent_claude_prompts --nocapture\n"
        ).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let mut runtime = config.start_local_terminals_with_shell(TerminalShellProfile {
            preferred: Some(ShellCandidate { program: "/bin/sh".into(), args: vec!["-i".into()] }),
            fallbacks: vec![],
            home,
            terminal_type: "xterm-256color".into(),
            environment: BTreeMap::from([
                ("PATH".into(), "/usr/bin:/bin".into()),
                ("CATE_FIXTURE_CLI".into(), cli.to_str().unwrap().into()),
            ]),
        }).await.unwrap();
        runtime.configure_agent_launches(BTreeMap::from([(
            provider,
            AgentLaunchProfile {
                executable,
                environment: BTreeMap::from([(
                    "CATE_AGENT_FIXTURE".into(),
                    std::env::current_exe().unwrap().to_str().unwrap().into(),
                )]),
                hook_bridge: Some(cli),
            },
        )])).unwrap();
        let trust = runtime.trust();
        trust.change(TrustChange { expected: trust.current().cursor, trusted: true }).await.unwrap();
        trust.set_agent_hook_mode(agent::HookModeChange {
            expected: trust.agent_hook_policy().await.unwrap().cursor,
            provider,
            mode: hook_mode,
        }).await.unwrap();
        drop(trust);

        let title = "Connected Browser";
        let agent_id = PanelId::new("claude-agent").unwrap();
        let control_id = PanelId::new("agent-control").unwrap();
        let doc = runtime.document_handle();
        add_terminal(doc, &agent_id, 1).await;
        add_terminal(doc, &control_id, 2).await;
        attach_browser_to_agent(doc, &agent_id, title).await;
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let mut peer = connect_owner(&config).await;
        let agent = launch_agent(&mut peer, &agent_id, provider).await;
        wait_for_file(&workspace.join("claude-relation-ready")).await;
        let hooks_enabled = hook_mode == AgentHookMode::On;
        if !hooks_enabled {
            let policy = peer.call::<agent::HookPolicy>(&()).await;
            assert_eq!(policy.overrides.get(&provider), Some(&AgentHookMode::Off));
            let observed = peer.call::<agent::Activity>(&()).await;
            assert!(observed.entries.iter().all(|entry| {
                entry.session != agent.session || entry.status == AgentStatus::Unknown
            }), "hooks-off provider must not publish hook-derived activity");
        }
        let first = if from_cli {
            use cate_protocol::runtime_rpc::{SetWorkspaceSetting, WorkspaceSettingChange};
            for key in ["cliEnabled", "cliAgentControlEnabled"] {
                peer.call::<SetWorkspaceSetting>(&WorkspaceSettingChange {
                    key: key.into(), value: json!(true),
                }).await;
            }
            let session = peer.call::<terminal::Sessions>(&()).await.sessions.into_iter()
                .find(|row| row.id.panel == control_id).unwrap().id;
            let shell = peer.call::<terminal::Shell>(&terminal::ShellLaunchRequest {
                session: session.clone(),
                operation: 1,
                size: Size { rows: 24, cols: 80, pixel_width: 0, pixel_height: 0 },
                history_lines: 0,
                palette: terminal::LaunchPalette {
                    ansi: [[10, 20, 30]; 16], foreground: [232, 232, 232],
                    background: [23, 23, 23], cursor: [222, 222, 222],
                },
            }).await;
            let terminal::LaunchOutcome::Started { terminal } = shell.launch.outcome else {
                panic!("could not launch private CLI control terminal: {shell:?}");
            };
            let control = api::TerminalResource { session, terminal };
            send_relation_pty_input(&mut peer, &control, 1,
                b"\"$CATE_FIXTURE_CLI\" agent send --panel claude-agent 'sent prompt' > send-output 2>&1; printf '%s' \"$?\" > send-status-tmp; mv send-status-tmp send-status\r"
            ).await;
            wait_for_file(&workspace.join("send-status")).await;
            assert_eq!(fs::read_to_string(workspace.join("send-status")).unwrap(), "0",
                "actual CLI did not accept the prompt: {}",
                fs::read_to_string(workspace.join("send-output")).unwrap());
            "sent prompt"
        } else {
            send_relation_pty_input(&mut peer, &agent, 1, b"hello\r").await;
            "hello"
        };
        wait_for_file(&workspace.join("claude-relation-1.json")).await;
        send_relation_pty_input(&mut peer, &agent, 2, b"second\r").await;
        wait_for_file(&workspace.join("claude-relation-2.json")).await;
        let captured = [1, 2].map(|index| {
            serde_json::from_slice::<Value>(
                &fs::read(workspace.join(format!("claude-relation-{index}.json"))).unwrap(),
            ).unwrap()
        });
        assert_eq!(captured[0]["prompt"], first);
        assert_eq!(captured[1]["prompt"], "second");
        assert!(captured.iter().all(|turn| turn["hasHooks"] == hooks_enabled));
        fs::write(workspace.join("claude-relation-finished"), b"").unwrap();
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
        assert!(captured[1]["reply"]["hookSpecificOutput"]["additionalContext"].is_null(),
            "the second Claude prompt must have no relation context");
        let first_context = &captured[0]["reply"]["hookSpecificOutput"]["additionalContext"];
        if !hooks_enabled {
            assert!(first_context.is_null(), "disabled hooks unexpectedly sent Browser context");
        }
        first_context.as_str().map(str::to_owned)
    }).await.expect("native relation prompt fixture deadline")
}

#[tokio::test]
#[ignore = "gap: native-prompt-relation-context-missing"]
async fn typed_claude_prompt_receives_connected_browser_context_once() {
    let first = connected_prompt_context(AgentProvider::ClaudeCode, AgentHookMode::On, false).await;
    assert!(
        first
            .as_deref()
            .is_some_and(|context| context.contains("Connected Browser")),
        "the first real Claude prompt arrived without its related Browser context"
    );
}

#[tokio::test]
#[ignore = "gap: native-prompt-relation-context-missing"]
async fn cli_sent_claude_prompt_receives_connected_browser_context_once() {
    let first = connected_prompt_context(AgentProvider::ClaudeCode, AgentHookMode::On, true).await;
    assert!(
        first
            .as_deref()
            .is_some_and(|context| context.contains("Connected Browser")),
        "the first real Claude prompt arrived without its related Browser context"
    );
}

#[tokio::test]
async fn a_connected_claude_terminal_with_hooks_off_receives_plain_prompts() {
    connected_prompt_context(AgentProvider::ClaudeCode, AgentHookMode::Off, false).await;
}

#[tokio::test]
async fn connected_cursor_receives_the_exact_typed_prompt_without_workspace_context() {
    connected_prompt_context(AgentProvider::Cursor, AgentHookMode::Off, false).await;
}

#[tokio::test]
#[ignore = "gap: connected-editor-prompt-preflight"]
async fn a_native_prompt_flushes_connected_editors_and_stops_on_a_conflict() {
    use cate_model::TextEdit;
    use cate_protocol::file_rpc::{EditText, FilePath, OpenText, RefreshText, text};

    timeout(Duration::from_secs(22), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        let home = fixture.root().join("home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        let good = "editor-sync-good.txt";
        let conflict = "editor-sync-conflict.txt";
        fs::write(workspace.join(good), "saved").unwrap();
        fs::write(workspace.join(conflict), "saved").unwrap();

        let executable = fixture.root().join("claude");
        fs::write(
            &executable,
            b"#!/bin/sh\nCATE_TEST_PTY_CHILD=1 exec \"$CATE_AGENT_FIXTURE\" --ignored --exact relation_prompt::report_typed_or_sent_claude_prompts --nocapture\n",
        )
        .unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let cli = PathBuf::from(std::env::var_os("CATE_TEST_CLI").expect("inject Cargo-built cate CLI"));
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let mut runtime = config.start_local_terminals_with_shell(TerminalShellProfile {
            preferred: Some(ShellCandidate { program: "/bin/sh".into(), args: vec![] }),
            fallbacks: vec![],
            home,
            terminal_type: "xterm-256color".into(),
            environment: BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]),
        }).await.unwrap();
        runtime.configure_agent_launches(BTreeMap::from([(
            AgentProvider::ClaudeCode,
            AgentLaunchProfile {
                executable,
                environment: BTreeMap::from([(
                    "CATE_AGENT_FIXTURE".into(),
                    std::env::current_exe().unwrap().to_str().unwrap().into(),
                )]),
                hook_bridge: Some(cli),
            },
        )])).unwrap();
        let trust = runtime.trust();
        trust.change(TrustChange { expected: trust.current().cursor, trusted: true }).await.unwrap();
        trust.set_agent_hook_mode(agent::HookModeChange {
            expected: trust.agent_hook_policy().await.unwrap().cursor,
            provider: AgentProvider::ClaudeCode,
            mode: AgentHookMode::On,
        }).await.unwrap();
        drop(trust);

        let agent_id = PanelId::new("editor-sync-agent").unwrap();
        let doc = runtime.document_handle().clone();
        add_terminal(&doc, &agent_id, 1).await;
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let mut peer = connect_owner(&config).await;
        let target = launch_agent(&mut peer, &agent_id, AgentProvider::ClaudeCode).await;
        wait_for_file(&workspace.join("claude-relation-ready")).await;

        async fn attach_editor(
            doc: &cate_engine::DocumentHandle,
            terminal: &PanelId,
            file: &str,
            counter: u64,
        ) {
            let editor = PanelId::new(format!("editor-{counter}")).unwrap();
            let id = RelationId::new(format!("agent-uses-editor-{counter}")).unwrap();
            let relation = Relation {
                from: terminal.clone(),
                to: editor.clone(),
                kind: RelationKind::Use,
                label: None,
                from_side: None,
                to_side: None,
                waypoint: None,
            };
            let current = doc.snapshot().await.unwrap();
            doc.apply(DocumentMutation {
                epoch: current.epoch.clone(),
                base_sequence: current.sequence,
                key: OperationKey {
                    client: ClientId::new("connected-editor-fixture").unwrap(),
                    counter,
                },
                batch: Batch {
                    operations: vec![
                        Operation::CreatePanel {
                            id: editor,
                            panel: Panel {
                                kind: PanelKind::Editor,
                                title: file.into(),
                                fields: BTreeMap::from([("filePath".into(), json!(FilePath::Utf8(file.into())))]),
                                canvas: None,
                                worktree: None,
                            },
                            target: PlacementTarget::Tab { stack: DockId::new("main").unwrap(), index: 1 },
                        },
                        Operation::AddRelation { id: id.clone(), relation: relation.clone() },
                    ],
                    discard: Default::default(),
                },
            }).await.unwrap();
            assert_eq!(doc.snapshot().await.unwrap().document.relations[&id], relation);
        }

        async fn edit(peer: &mut Peer, file: &str) -> text::Head {
            let head = peer.call::<OpenText>(&text::Open { path: FilePath::Utf8(file.into()) }).await;
            let head = peer.call::<EditText>(&text::Edit {
                buffer: head.buffer,
                edit: TextEdit {
                    expected: head.version,
                    start: 0,
                    delete_bytes: 5,
                    insert: "unsaved editor revision".into(),
                },
            }).await;
            assert!(head.dirty);
            head
        }

        attach_editor(&doc, &agent_id, good, 1).await;
        edit(&mut peer, good).await;
        send_relation_pty_input(&mut peer, &target, 1, b"inspect the first editor\r").await;
        wait_for_file(&workspace.join("claude-relation-1.json")).await;
        let observed = |index| serde_json::from_slice::<Value>(
            &fs::read(workspace.join(format!("claude-relation-{index}.json"))).unwrap(),
        ).unwrap();
        let first = observed(1);
        assert_eq!(first["prompt"], "inspect the first editor");
        assert_eq!(first["hasHooks"], true);

        attach_editor(&doc, &agent_id, conflict, 2).await;
        let conflicted = edit(&mut peer, conflict).await;
        fs::write(workspace.join(conflict), "external rewrite").unwrap();
        let refreshed = peer.call::<RefreshText>(&text::Buffer { buffer: conflicted.buffer }).await;
        assert!(refreshed.dirty);
        assert!(refreshed.external.is_some(), "text owner did not register the competing disk revision");
        send_relation_pty_input(&mut peer, &target, 2, b"inspect using both editors\r").await;
        let second_path = workspace.join("claude-relation-2.json");
        let second = if timeout(Duration::from_secs(3), wait_for_file(&second_path)).await.is_ok() {
            Some(observed(2))
        } else {
            None
        };
        fs::write(workspace.join("claude-relation-finished"), b"").unwrap();
        drop((peer, doc));
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();

        let let_model_proceed = second.as_ref().is_some_and(|output| {
            output["reply"]["decision"] != "block"
        });
        if let Some(output) = second.as_ref() {
            assert_eq!(output["prompt"], "inspect using both editors");
            assert_eq!(output["otherEditorDisk"], "external rewrite");
        }
        let flushed = first["editorDisk"] == "unsaved editor revision";
        println!("first prompt read {:?}; conflicted prompt bypassed its block: {let_model_proceed}", first["editorDisk"]);
        assert_eq!((flushed, let_model_proceed), (true, false),
            "connected editors must flush before a native prompt and block it when a related disk revision conflicts");
    }).await.expect("connected-editor prompt preflight fixture deadline");
}

async fn confirmed_relation_workspace()
-> (TestRun, EngineConfig, cate_engine::LocalRuntime, PanelId) {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let workspace = fixture.root().join("p");
    fs::create_dir(&workspace).unwrap();
    let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
    let runtime = config.start_local_terminals().await.unwrap();
    let trust = runtime.trust();
    trust
        .change(TrustChange {
            expected: trust.current().cursor,
            trusted: true,
        })
        .await
        .unwrap();
    let panel = PanelId::new("relation-context-terminal").unwrap();
    add_terminal(runtime.document_handle(), &panel, 1).await;
    attach_browser_to_agent(runtime.document_handle(), &panel, "Docs").await;
    (fixture, config, runtime, panel)
}

async fn relation_reply(peer: &mut Peer, request: Message) -> Reply {
    let id = peer.next;
    peer.next += 1;
    peer.write.enqueue(&Frame::Control(request)).unwrap();
    peer.write.flush().await.unwrap();
    let Some(Frame::Control(Message::Response {
        id: observed,
        reply,
    })) = timeout(Duration::from_secs(8), peer.read.next_frame())
        .await
        .unwrap()
        .unwrap()
    else {
        panic!("the runtime did not return a relation fixture response");
    };
    assert_eq!(observed, id);
    reply
}

#[tokio::test]
async fn a_connected_browser_is_not_an_agent_prompt_target() {
    let (_fixture, config, runtime, terminal_panel) = confirmed_relation_workspace().await;
    let browser_panel = PanelId::new("related-browser").unwrap();
    let editor = PanelId::new("editor").unwrap();
    let edge_id = RelationId::new("browser-context-editor").unwrap();
    let edge = Relation {
        from: browser_panel.clone(),
        to: editor.clone(),
        kind: RelationKind::Context,
        label: None,
        from_side: None,
        to_side: None,
        waypoint: None,
    };
    let document = runtime.document_handle();
    let current = document.snapshot().await.unwrap();
    document
        .apply(DocumentMutation {
            epoch: current.epoch.clone(),
            base_sequence: current.sequence,
            key: OperationKey {
                client: ClientId::new("related-browser-editor").unwrap(),
                counter: 1,
            },
            batch: Batch {
                operations: vec![
                    Operation::CreatePanel {
                        id: editor,
                        panel: Panel {
                            kind: PanelKind::Editor,
                            title: "test.txt".into(),
                            fields: BTreeMap::from([(
                                "filePath".into(),
                                json!(cate_model::FilePath::Utf8("test.txt".into())),
                            )]),
                            canvas: None,
                            worktree: None,
                        },
                        target: PlacementTarget::Tab {
                            stack: DockId::new("main").unwrap(),
                            index: 2,
                        },
                    },
                    Operation::AddRelation {
                        id: edge_id.clone(),
                        relation: edge.clone(),
                    },
                ],
                discard: Default::default(),
            },
        })
        .await
        .unwrap();
    assert_eq!(
        document.snapshot().await.unwrap().document.relations[&edge_id],
        edge
    );
    let unchanged = document.snapshot().await.unwrap();
    let document = document.clone();
    let (shutdown, stopped) = tokio::sync::oneshot::channel();
    let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));
    let mut peer = connect_owner(&config).await;
    let sessions = peer.call::<terminal::Sessions>(&()).await;
    assert_eq!(sessions.sessions.len(), 1);
    let source = &sessions.sessions[0].id;
    assert_eq!(source.panel, terminal_panel);
    let browser = terminal::SessionId {
        panel: browser_panel,
        ..source.clone()
    };
    let request = agent::ChangePrompt::request(
        peer.next,
        &agent::PromptChange {
            session: browser,
            expected_revision: 0,
            action: agent::PromptAction::Enqueue {
                text: "Fixture prompt".into(),
            },
        },
    )
    .unwrap();
    let reply = relation_reply(&mut peer, request).await;
    assert!(matches!(reply, Reply::Error(error)
        if error.code == RpcErrorCode::Gone && error.message == "agent prompt queue request rejected"));
    assert_eq!(peer.call::<terminal::Sessions>(&()).await, sessions);
    assert_eq!(document.snapshot().await.unwrap(), unchanged);
    drop((peer, document));
    shutdown.send(()).unwrap();
    serving.await.unwrap().unwrap();
}

#[tokio::test]
#[ignore = "gap: desktop-relation-context-preview"]
async fn a_connected_terminal_can_request_the_runtime_context_preview() {
    let (_fixture, config, runtime, terminal) = confirmed_relation_workspace().await;
    let (shutdown, stopped) = tokio::sync::oneshot::channel();
    let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));
    let mut peer = connect_owner(&config).await;
    let before = peer
        .call::<cate_protocol::document_rpc::Snapshot>(&())
        .await;
    let request = Message::Request {
        id: peer.next,
        method: "agents.previewContext".into(),
        params: json!({ "panelId": terminal }),
    };
    let reply = relation_reply(&mut peer, request).await;
    let after = peer
        .call::<cate_protocol::document_rpc::Snapshot>(&())
        .await;
    assert_eq!(after, before, "preview must not edit the document");
    drop(peer);
    shutdown.send(()).unwrap();
    serving.await.unwrap().unwrap();
    assert!(
        matches!(&reply, Reply::Ok(Value::String(text)) if text.contains("Docs")),
        "the runtime did not preview the confirmed related Browser: {reply:?}"
    );
}
