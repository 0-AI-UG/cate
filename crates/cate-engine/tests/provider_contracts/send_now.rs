use super::*;
use serde_json::json;

/// Keeps everything typed into the terminal, and posts the hooks it is given.
const RECORDER: &str = r#"#!/bin/sh
set -eu
fixture=$CATE_PROVIDER_FIXTURE
/bin/stty raw -echo
exec 3<&0
cate_commands "$CATE_PROVIDER_NAME" "$fixture/commands" >/dev/null 2>&1 &
/bin/cat <&3 > "$fixture/input" &
: > "$fixture/ready"
for index in 0 1 2 3; do
    while [ ! -f "$fixture/send-$index" ]; do
        /bin/sleep 0.01
    done
    cate_hook "$CATE_PROVIDER_NAME" < "$fixture/payload-$index"
    : > "$fixture/accepted-$index"
done
while [ ! -f "$fixture/exit" ]; do
    /bin/sleep 0.01
done
"#;

fn question(provider: AgentProvider) -> Vec<Value> {
    let asked = match provider {
        AgentProvider::ClaudeCode | AgentProvider::Codex => json!({
            "hook_event_name": "Ask", "session_id": "fixture-session", "turn_id": "fixture-turn",
            "ask_id": "ask", "tool_name": "Bash", "tool_input": {"command": "touch allowed"},
        }),
        AgentProvider::OpenCode => json!({
            "type": "permission.asked", "sessionID": "fixture-session", "permission": "bash",
            "requestID": "ask",
        }),
        AgentProvider::Pi => json!({
            "type": "ui_prompt_start", "sessionId": "fixture-session",
            "turnId": "fixture-turn", "title": "Allow it?",
        }),
    };
    vec![asked.clone(), asked]
}

#[tokio::test]
async fn a_prompt_sent_now_while_a_permission_question_is_open_does_not_answer_it() {
    timeout(Duration::from_secs(60), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let workspace = root.join("p");
        fs::create_dir(&workspace).unwrap();
        let contracts = contracts();
        let profiles = contracts
            .iter()
            .map(|contract| {
                let profile = profile(&root, contract);
                fs::write(
                    &profile.executable,
                    cate_test_support::hook_script(RECORDER),
                )
                .unwrap();
                (contract.provider, profile)
            })
            .collect();
        let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
        let mut runtime = config.start_local_terminals().await.unwrap();
        runtime.use_cli("/usr/bin/true".into());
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

            let post = async |index: usize, payload: Value| {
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

            // Claude Code gets its own key first; the others are told by
            // Cate's code in them. Nothing else reaches the question.
            let keys = provider.definition().interrupt_keys;
            let typed = || fs::read(provider_root.join("input")).unwrap_or_default();
            let commands =
                || fs::read_to_string(provider_root.join("commands")).unwrap_or_default();
            let claude = provider == AgentProvider::ClaudeCode;
            timeout(WAIT, async {
                while if claude {
                    typed().is_empty()
                } else {
                    commands().is_empty()
                } {
                    sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap_or_else(|_| panic!("{provider:?} was not interrupted"));
            sleep(Duration::from_millis(1500)).await;
            assert!(
                typed().iter().all(|byte| claude && keys.contains(byte)),
                "{provider:?} got more than interrupt keys at its question: {:?}",
                String::from_utf8_lossy(&typed())
            );
            assert!(
                commands()
                    .lines()
                    .all(|line| line.starts_with(r#"{"kind":"interrupt""#)),
                "{provider:?}: {}",
                commands()
            );

            // The question gone and the turn ended, the prompt goes next.
            post(3, Value::Object(contract.events[2].payload.clone())).await;
            timeout(WAIT, async {
                while !(String::from_utf8_lossy(&typed()).contains("Do this instead\r")
                    || commands().contains(r#""text":"Do this instead""#))
                {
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
