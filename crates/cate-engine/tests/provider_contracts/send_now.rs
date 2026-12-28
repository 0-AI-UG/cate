use super::*;
use serde_json::json;

/// Keeps everything typed into the terminal, and posts the hooks it is given.
const RECORDER: &str = r#"#!/bin/sh
set -eu
fixture=$CATE_PROVIDER_FIXTURE
/bin/stty raw -echo
exec 3<&0
/bin/cat <&3 > "$fixture/input" &
: > "$fixture/ready"
for index in 0 1 2 3; do
    while [ ! -f "$fixture/send-$index" ]; do
        /bin/sleep 0.01
    done
    if [ -f "$fixture/command-$index" ]; then
        /bin/sh "$fixture/command-$index" < "$fixture/payload-$index"
    else
        CATE_HOOK_PROVIDER="$CATE_AGENT_PROVIDER" "$CATE_PROVIDER_BRIDGE" agent-hook < "$fixture/payload-$index"
    fi
    : > "$fixture/accepted-$index"
done
while [ ! -f "$fixture/exit" ]; do
    /bin/sleep 0.01
done
"#;

fn question(provider: AgentProvider) -> Vec<Value> {
    let claude = |name: &str| {
        json!({
            "hook_event_name": name, "session_id": "fixture-session", "turn_id": "fixture-turn",
            "notification_type": "permission_prompt", "message": "Allow it?",
            "tool_name": "Bash", "tool_input": {"command": "touch allowed"},
        })
    };
    match provider {
        AgentProvider::ClaudeCode => vec![claude("PermissionRequest"), claude("Notification")],
        AgentProvider::Codex => vec![claude("PermissionRequest"), claude("PermissionRequest")],
        AgentProvider::OpenCode => {
            let asked = json!({
                "type": "permission.asked", "sessionID": "fixture-session", "permission": "bash",
            });
            vec![asked.clone(), asked]
        }
        AgentProvider::Pi => {
            let asked = json!({
                "type": "ui_prompt_start", "sessionId": "fixture-session",
                "turnId": "fixture-turn", "title": "Allow it?",
            });
            vec![asked.clone(), asked]
        }
    }
}

#[tokio::test]
async fn a_prompt_sent_now_while_a_permission_question_is_open_does_not_answer_it() {
    timeout(Duration::from_secs(60), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let workspace = root.join("p");
        fs::create_dir(&workspace).unwrap();
        let bridge = PathBuf::from(std::env::var_os("CATE_TEST_CLI").expect("pinned CLI fixture"));
        let contracts = contracts();
        let profiles = contracts
            .iter()
            .map(|contract| {
                let profile = profile(&root, &bridge, contract);
                fs::write(&profile.executable, RECORDER).unwrap();
                (contract.provider, profile)
            })
            .collect();
        let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
        let mut runtime = config.start_local_terminals().await.unwrap();
        runtime.configure_agent_launches(profiles).unwrap();
        let trust = runtime.trust();
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = Peer::open(&config).await;
        create_panels(&mut peer, epoch, &contracts).await;
        let catalog = peer.call::<terminal_rpc::Sessions>(&()).await;

        for contract in contracts {
            let provider = contract.provider;
            let provider_root = root.join(provider.as_str());
            let session = catalog
                .sessions
                .iter()
                .find(|row| row.id.panel == panel(provider))
                .unwrap()
                .id
                .clone();
            let launched = peer
                .call::<terminal_rpc::LaunchAgent>(&launch(provider, session.clone()))
                .await;
            let terminal_rpc::LaunchOutcome::Started { terminal } = launched.outcome else {
                panic!("{provider:?} did not launch: {:?}", launched.outcome);
            };
            let target = TerminalResource { session, terminal };
            wait_file(&provider_root.join("ready")).await;

            let command = contract.events[1].command.as_ref().map(|pointer| {
                let settings = fs::read(workspace.join(&contract.hook_path)).unwrap();
                let settings: Value = serde_json::from_slice(&settings).unwrap();
                settings
                    .pointer(pointer)
                    .unwrap()
                    .as_str()
                    .unwrap()
                    .to_owned()
            });
            let post = async |index: usize, payload: Value| {
                if let Some(command) = &command {
                    fs::write(provider_root.join(format!("command-{index}")), command).unwrap();
                }
                fs::write(
                    provider_root.join(format!("payload-{index}")),
                    serde_json::to_vec(&payload).unwrap(),
                )
                .unwrap();
                fs::write(provider_root.join(format!("send-{index}")), []).unwrap();
                wait_file(&provider_root.join(format!("accepted-{index}"))).await;
            };
            let mut turn = contract.events[1].payload.clone();
            if provider == AgentProvider::Codex {
                turn.insert(
                    "transcript_path".into(),
                    json!(codex_transcript(&provider_root)),
                );
                fs::write(codex_transcript(&provider_root), "").unwrap();
            }
            post(0, Value::Object(turn)).await;
            for (index, asked) in question(provider).into_iter().enumerate() {
                post(index + 1, asked).await;
            }

            let queue = peer.call::<agent_rpc::TerminalPrompts>(&target).await;
            let sent = peer
                .call::<agent_rpc::ChangeTerminalPrompt>(&agent_rpc::TerminalPromptChange {
                    terminal: target.clone(),
                    expected_revision: queue.revision,
                    action: agent_rpc::PromptAction::Enqueue {
                        text: "Do this instead".into(),
                        now: true,
                    },
                })
                .await;
            assert!(sent.prompts[0].now);

            let keys = provider.definition().interrupt_keys;
            // Codex shows as at work while it only checks, so it is interrupted
            // once; the others ask, and are asked again to stop.
            let expected = match provider {
                AgentProvider::Codex => keys.len(),
                _ => keys.len() * 2,
            };
            let input = provider_root.join("input");
            let typed = || fs::read(&input).unwrap_or_default();
            timeout(WAIT, async {
                while typed().len() < expected {
                    sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap_or_else(|_| panic!("{provider:?} was not interrupted: {:?}", typed()));
            assert!(
                typed().iter().all(|byte| keys.contains(byte)),
                "{provider:?} got more than interrupt keys at its question: {:?}",
                String::from_utf8_lossy(&typed())
            );

            // The question gone and the turn ended, the prompt goes next.
            post(3, Value::Object(contract.events[2].payload.clone())).await;
            timeout(WAIT, async {
                while !String::from_utf8_lossy(&typed()).contains("Do this instead\r") {
                    sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap_or_else(|_| panic!("{provider:?} never got the prompt: {:?}", typed()));
            fs::write(provider_root.join("exit"), []).unwrap();
        }
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .expect("send now at a question deadline");
}
