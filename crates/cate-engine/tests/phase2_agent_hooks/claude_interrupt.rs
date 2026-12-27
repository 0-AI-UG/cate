use super::*;
use cate_model::AgentStatus;
use std::io::{Read, Write};

const SESSION: &str = "11111111-2222-4333-8444-555555555555";

fn transcript(provider_home: &Path) -> std::path::PathBuf {
    provider_home
        .join("projects/project")
        .join(format!("{SESSION}.jsonl"))
}

fn interrupt_record() -> serde_json::Value {
    serde_json::json!({
        "type": "user",
        "sessionId": SESSION,
        "message": {
            "role": "user",
            "content": [{"type": "text", "text": "[Request interrupted by user]"}],
        },
    })
}

fn append(path: &Path, record: serde_json::Value) {
    let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
    writeln!(file, "{record}").unwrap();
}

#[tokio::test]
#[ignore = "spawned only inside a disposable Claude fixture PTY"]
async fn claude_hook_fixture() {
    if !hook_fixture_child_requested() {
        return;
    }
    timeout(Duration::from_secs(12), async {
        let home = std::path::PathBuf::from(std::env::var_os("CLAUDE_CONFIG_DIR").unwrap());
        let (mut read, mut write) = hook_peer().await;
        for (request, (gate, ack, event, turn)) in [
            (
                "begin-first-turn",
                "first-turn-replied",
                "UserPromptSubmit",
                "first",
            ),
            (
                "begin-second-turn",
                "second-turn-replied",
                "UserPromptSubmit",
                "second",
            ),
            ("end-second-turn", "stop-replied", "Stop", "second"),
        ]
        .into_iter()
        .enumerate()
        {
            wait_for_file(Path::new(gate)).await;
            let payload = serde_json::json!({
                "hook_event_name": event,
                "session_id": SESSION,
                "turn_id": turn,
                "cwd": std::env::current_dir().unwrap(),
                "transcript_path": transcript(&home),
            });
            call::<api::ReportAgentHook>(
                &mut read,
                &mut write,
                request as u64 + 1,
                &api::AgentHookReport {
                    provider: None,
                    payload: payload.as_object().unwrap().clone(),
                },
            )
            .await;
            fs::write(ack, b"").unwrap();
            if event == "UserPromptSubmit" && turn == "first" {
                let mut key = [0];
                std::io::stdin().read_exact(&mut key).unwrap();
                assert_eq!(key, [3]);
                fs::write("claude-read-ctrl-c", b"").unwrap();
            }
        }
        wait_for_file(Path::new("retire-claude")).await;
    })
    .await
    .expect("disposable Claude fixture did not finish");
}

fn status(snapshot: &agent::ActivitySnapshot, target: &api::TerminalResource) -> AgentStatus {
    let entry = snapshot
        .entries
        .iter()
        .find(|entry| entry.session == target.session && entry.terminal == target.terminal)
        .unwrap();
    assert_eq!(entry.provider, AgentProvider::ClaudeCode);
    entry.status
}

#[tokio::test]
async fn claude_interrupts_only_on_new_matching_transcript_markers_during_a_turn() {
    timeout(Duration::from_secs(20), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let workspace = root.join("p");
        let home = root.join("home");
        let claude_home = root.join("claude-data");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        let path = transcript(&claude_home);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, format!("{}\n", interrupt_record())).unwrap();
        let executable = root.join(AgentProvider::ClaudeCode.definition().executable);
        script(
            &executable,
            r#"
stty -icanon -isig -echo min 1 time 0 || exit 1
CATE_TEST_PTY_CHILD=1 exec "$CATE_AGENT_FIXTURE" --ignored --exact claude_interrupt::claude_hook_fixture --nocapture
"#,
        );
        let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
        let mut runtime = config.start_local_terminals_with_shell(shell(home)).await.unwrap();
        runtime
            .configure_agent_launches(BTreeMap::from([(
                AgentProvider::ClaudeCode,
                AgentLaunchProfile {
                    executable,
                    environment: BTreeMap::from([
                        (
                            "CLAUDE_CONFIG_DIR".into(),
                            claude_home.to_str().unwrap().into(),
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
        let panel_id = PanelId::new("claude-interrupt").unwrap();
        add_terminal(runtime.document_handle(), &panel_id, 1, None).await;

        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let (mut read, mut write) = owner_peer(&config).await;
        let target = launch_terminal(&mut read, &mut write, 1, &panel_id, AgentProvider::ClaudeCode).await;
        let mut peer = ActivityPeer {
            read,
            write,
            next_request: 3,
        };

        fs::write(workspace.join("begin-first-turn"), b"").unwrap();
        wait_for_file(&workspace.join("first-turn-replied")).await;
        let running = peer.request::<agent::Activity>(&()).await;
        assert_eq!(status(&running, &target), AgentStatus::Running);
        assert_eq!(
            peer.ctrl_c(1, &target).await,
            terminal::TerminalOutcome::Input { accepted: 1 }
        );
        wait_for_file(&workspace.join("claude-read-ctrl-c")).await;
        append(
            &path,
            serde_json::json!({
                "type": "assistant", "sessionId": SESSION,
                "message": {"role": "assistant", "content": [{"type": "text", "text": "ordinary streamed output"}]},
            }),
        );
        // Allow multiple native transcript checks after the physical input.
        // Claude relies on a new marker, so neither the key, the old marker,
        // nor ordinary new output can finish this turn.
        sleep(Duration::from_millis(650)).await;
        assert_eq!(peer.request::<agent::Activity>(&()).await, running);

        append(&path, interrupt_record());
        let interrupted = timeout(
            Duration::from_secs(3),
            peer.request::<agent::PollActivity>(&running.cursor),
        )
        .await
        .expect("the matching native transcript marker did not end the running Claude turn");
        assert_eq!(status(&interrupted, &target), AgentStatus::Idle);
        assert!(interrupted.turn_completions.is_empty());

        fs::write(workspace.join("begin-second-turn"), b"").unwrap();
        wait_for_file(&workspace.join("second-turn-replied")).await;
        let next = peer.request::<agent::Activity>(&()).await;
        assert_eq!(status(&next, &target), AgentStatus::Running);
        fs::write(workspace.join("end-second-turn"), b"").unwrap();
        wait_for_file(&workspace.join("stop-replied")).await;
        let stopped = peer.request::<agent::Activity>(&()).await;
        assert_eq!(status(&stopped, &target), AgentStatus::Idle);
        assert_eq!(stopped.turn_completions.len(), 1);
        assert_eq!(stopped.turn_completions[0].terminal, target);
        append(&path, interrupt_record());
        sleep(Duration::from_millis(650)).await;
        assert_eq!(peer.request::<agent::Activity>(&()).await, stopped);

        fs::write(workspace.join("retire-claude"), b"").unwrap();
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .expect("disposable Claude runtime did not complete its transcript checks");
}
