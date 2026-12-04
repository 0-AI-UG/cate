use super::*;
use cate_model::AgentStatus;
use serde_json::{Value, json};

const SESSION: &str = "pi-resume-stamp";
const LEAF: &str = "selected";

#[tokio::test]
#[ignore = "gap: pi-resume-stamp-persists-live-tree-leaf"]
async fn native_pi_leaf_is_live_only_and_omitted_from_the_resume_stamp() {
    timeout(Duration::from_secs(20), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let private = fixture.root().canonicalize().unwrap();
        let workspace = private.join("p");
        let home = private.join("home");
        let pi_home = private.join("pi-home");
        let transcript = pi_home.join("sessions/project/date_pi-resume-stamp.jsonl");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        fs::create_dir_all(transcript.parent().unwrap()).unwrap();
        let header = json!({"type":"session", "version":3, "id":SESSION, "cwd":workspace});
        let entry = |id, prompt| {
            json!({"type":"message", "id":id, "parentId":null,
            "message":{"role":"user", "content":prompt}})
        };
        fs::write(
            &transcript,
            format!(
                "{header}\n{}\n{}\n",
                entry("other", "Other Pi conversation branch"),
                entry(LEAF, "Selected Pi conversation branch")
            ),
        )
        .unwrap();

        for (file, event) in [
            ("start", "session_start"),
            ("turn", "before_agent_start"),
            ("end", "agent_settled"),
        ] {
            let mut payload = json!({"type":event, "sessionId":SESSION, "cwd":workspace,
                "transcriptPath":transcript, "turnId":"fixture-turn"});
            if event == "agent_settled" {
                payload["leafId"] = LEAF.into();
            }
            fs::write(
                workspace.join(format!("{file}.json")),
                serde_json::to_vec(&payload).unwrap(),
            )
            .unwrap();
        }
        let executable = private.join("pi");
        script(
            &executable,
            r#"
set -eu
test -t 0 && test -t 1 && test -t 2
for event in start turn end; do
  CATE_HOOK_PROVIDER=pi "$CATE_FIXTURE_CLI" agent-hook < "$event.json"
done
touch tree-settled
while [ ! -f retire-pi ]; do /bin/sleep 0.01; done
"#,
        );
        let config = EngineConfig::new(&workspace, &private.join("d")).unwrap();
        let mut runtime = config
            .start_local_terminals_with_shell(shell(home))
            .await
            .unwrap();
        runtime
            .configure_agent_launches(BTreeMap::from([(
                AgentProvider::Pi,
                AgentLaunchProfile {
                    executable,
                    hook_bridge: None,
                    environment: BTreeMap::from([
                        (
                            "PI_CODING_AGENT_DIR".into(),
                            pi_home.to_str().unwrap().into(),
                        ),
                        (
                            "CATE_FIXTURE_CLI".into(),
                            std::env::var("CATE_TEST_CLI").expect("pinned CLI fixture"),
                        ),
                    ]),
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
        let panel_id = PanelId::new("pi-stamp").unwrap();
        add_terminal(runtime.document_handle(), &panel_id, 1, None).await;
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let (mut read, mut write) = owner_peer(&config).await;
        let target = launch_terminal(&mut read, &mut write, 1, &panel_id, AgentProvider::Pi).await;
        let mut peer = ActivityPeer {
            read,
            write,
            next_request: 3,
        };
        timeout(
            Duration::from_secs(5),
            wait_for_file(&workspace.join("tree-settled")),
        )
        .await
        .expect("native Pi CLI bridge did not settle the selected leaf");
        let activity = peer.request::<agent::Activity>(&()).await;
        assert_eq!(activity.entries[0].status, AgentStatus::Idle);
        let conversation = peer
            .request::<agent::Conversation>(&agent::ConversationRequest {
                terminal: target.clone(),
                older_than: None,
            })
            .await;
        assert_eq!(conversation.provider_session, SESSION);
        assert_eq!(conversation.messages.len(), 1);
        assert_eq!(
            conversation.messages[0].text,
            "Selected Pi conversation branch"
        );

        fs::write(workspace.join("retire-pi"), b"").unwrap();
        loop {
            let row = peer
                .request::<terminal::Sessions>(&())
                .await
                .sessions
                .remove(0);
            if row.state == terminal::SessionState::Exited {
                assert!(row.can_resume_agent);
                break;
            }
            sleep(Duration::from_millis(50)).await;
        }
        let store = config.runtime.directory().join("pi-resume.json");
        timeout(Duration::from_secs(3), wait_for_file(&store))
            .await
            .expect("verified Pi leaf did not make a durable stamp");
        let durable: Value = serde_json::from_slice(&fs::read(store).unwrap()).unwrap();
        let entries = durable["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["panel"], panel_id.as_str());
        assert_eq!(entries[0]["transcript"]["session"], SESSION);
        let persisted_leaf = entries[0]["transcript"].get("pi_leaf").cloned();
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
        assert_eq!(
            persisted_leaf, None,
            "Pi's live-only tree locator leaked into the durable shell resume stamp"
        );
    })
    .await
    .expect("scoped Pi resume locator test did not finish");
}
