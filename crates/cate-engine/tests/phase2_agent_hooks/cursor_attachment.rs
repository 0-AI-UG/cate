use super::*;
use cate_model::AgentStatus;
use std::io::{Read, Write};

#[tokio::test]
#[ignore = "spawned only inside a disposable Cursor fixture PTY"]
async fn cursor_prompt_attachment_child() {
    if !hook_fixture_child_requested() {
        return;
    }
    timeout(Duration::from_secs(12), async {
        let cwd = std::env::current_dir().unwrap();
        let report = |event, prompt| {
            let payload = serde_json::json!({
                "hook_event_name": event,
                "session_id": "sess-1",
                "cwd": cwd,
                "prompt": prompt,
            });
            api::AgentHookReport {
                payload: payload.as_object().unwrap().clone(),
            }
        };
        let (mut read, mut write) = hook_peer().await;
        call::<api::ReportAgentHook>(&mut read, &mut write, 1, &report("sessionStart", "")).await;
        print!("\x1b[?2004hReady\n");
        std::io::stdout().flush().unwrap();
        fs::write("cursor-ready", b"").unwrap();
        let attachment = cwd.join("photo.txt");
        let text = format!("what is this\r\r{}", attachment.display());
        for (index, prompt) in ["plain control", text.as_str()].into_iter().enumerate() {
            let expected = format!("\x1b[200~{prompt}\x1b[201~");
            let mut input = vec![0; expected.len()];
            let mut offset = 0;
            while offset < input.len() {
                offset += std::io::stdin().read(&mut input[offset..]).unwrap();
                tokio::task::yield_now().await;
            }
            assert_eq!(input, expected.as_bytes());
            print!("{prompt}");
            std::io::stdout().flush().unwrap();
            let mut enter = [0];
            while std::io::stdin().read(&mut enter).unwrap() == 0 {
                tokio::task::yield_now().await;
            }
            assert_eq!(enter, [b'\r']);
            call::<api::ReportAgentHook>(
                &mut read,
                &mut write,
                (index * 2 + 2) as u64,
                &report("beforeSubmitPrompt", prompt),
            )
            .await;
            call::<api::ReportAgentHook>(
                &mut read,
                &mut write,
                (index * 2 + 3) as u64,
                &report("stop", ""),
            )
            .await;
            fs::write(format!("cursor-prompt-{index}"), b"").unwrap();
        }
        wait_for_file(Path::new("retire-cursor-prompt")).await;
    })
    .await
    .expect("isolated Cursor fixture deadline");
}

#[tokio::test]
#[ignore = "gap: cursor-native-prompt-cannot-fall-back-to-typing-attachment-paths"]
async fn cursor_without_attachment_context_receives_the_file_path_after_the_prompt() {
    timeout(Duration::from_secs(18), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let workspace = root.join("p");
        let home = root.join("home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        fs::write(workspace.join("photo.txt"), b"private fixture content").unwrap();
        let provider = AgentProvider::Cursor;
        let executable = root.join(provider.definition().executable);
        script(&executable, r#"
stty -icanon -isig -echo -icrnl -inlcr min 0 time 2 || exit 1
CATE_TEST_PTY_CHILD=1 exec "$CATE_AGENT_FIXTURE" --ignored --exact cursor_attachment::cursor_prompt_attachment_child --nocapture
"#);
        let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
        let mut runtime = config.start_local_terminals_with_shell(shell(home)).await.unwrap();
        runtime.configure_agent_launches(BTreeMap::from([(provider, AgentLaunchProfile {
            executable,
            environment: BTreeMap::from([("CATE_AGENT_FIXTURE".into(),
                std::env::current_exe().unwrap().to_str().unwrap().into())]),
            hook_bridge: None,
        })])).unwrap();
        let trust = runtime.trust();
        trust.change(TrustChange { expected: trust.current().cursor, trusted: true }).await.unwrap();
        let panel_id = PanelId::new("cursor-prompt").unwrap();
        add_terminal(runtime.document_handle(), &panel_id, 1, None).await;
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let (mut read, mut write) = owner_peer(&config).await;
        let target = launch_terminal(&mut read, &mut write, 1, &panel_id, provider).await;
        let mut peer = ActivityPeer { read, write, next_request: 3 };
        wait_for_file(&workspace.join("cursor-ready")).await;

        let plain = peer.request::<agent::TerminalPrompts>(&target).await;
        peer.request::<agent::ChangeTerminalPrompt>(&agent::TerminalPromptChange {
            terminal: target.clone(), expected_revision: plain.revision,
            action: agent::PromptAction::Enqueue { text: "plain control".into() },
        }).await;
        wait_for_file(&workspace.join("cursor-prompt-0")).await;
        assert_eq!(peer.request::<agent::Activity>(&()).await.entries[0].status, AgentStatus::Idle);
        let queue = peer.request::<agent::TerminalPrompts>(&target).await;
        assert!(queue.prompts.is_empty());

        let reply = rpc_reply::<agent::ChangeTerminalPrompt>(&mut peer.read, &mut peer.write,
            peer.next_request, &agent::TerminalPromptChange {
                terminal: target, expected_revision: queue.revision,
                action: agent::PromptAction::EnqueueWithFiles {
                    text: "what is this".into(), files: vec!["photo.txt".into()],
                },
            }).await;
        if matches!(reply, Reply::Ok(_)) {
            wait_for_file(&workspace.join("cursor-prompt-1")).await;
            fs::write(workspace.join("retire-cursor-prompt"), b"").unwrap();
        }
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
        assert!(matches!(reply, Reply::Ok(_)),
            "Cursor should receive a valid workspace attachment as a literal path when it cannot receive hook context: {reply:?}");
    }).await.expect("private Cursor attachment fallback deadline");
}
