use super::*;
use cate_model::AgentStatus;
use serde_json::{Value, json};

const SESSION: &str = "sess_12345678-1234-4123-8123-123456789abc";

#[tokio::test]
#[ignore = "gap: kiro-resume-stamp-waits-for-completion"]
async fn kiro_saves_the_verified_session_when_its_first_prompt_starts() {
    timeout(Duration::from_secs(30), async {
        let before_turn = stamp_after(&["SessionStart"], AgentStatus::Idle).await;
        assert_eq!(before_turn, None);
        let first_turn =
            stamp_after(&["SessionStart", "UserPromptSubmit"], AgentStatus::Running).await;
        let completed = stamp_after(
            &["SessionStart", "UserPromptSubmit", "Stop"],
            AgentStatus::Idle,
        )
        .await;
        assert_eq!(
            completed.as_deref(),
            Some(SESSION),
            "the completed-turn control did not persist its verified Kiro session"
        );
        assert_eq!(
            first_turn.as_deref(),
            Some(SESSION),
            "the Kiro resume stamp is absent after the verified first prompt"
        );
    })
    .await
    .expect("isolated Kiro stamp test did not finish");
}

async fn stamp_after(events: &[&str], expected: AgentStatus) -> Option<String> {
    let run = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = run.root().canonicalize().unwrap();
    let workspace = root.join("p");
    let home = root.join("home");
    let kiro_home = root.join("kiro-home");
    fs::create_dir(&workspace).unwrap();
    fs::create_dir(&home).unwrap();
    let workspace_key = cate_foundation::sha256_hex(workspace.as_os_str().as_encoded_bytes());
    let session_dir = kiro_home
        .join("sessions")
        .join(&workspace_key[..16])
        .join(SESSION);
    fs::create_dir_all(&session_dir).unwrap();
    let metadata = json!({"schemaVersion":"1.0.0", "dataModelVersion":1,
        "id":SESSION, "workspacePaths":[workspace], "title":"Private Kiro stamp test"});
    fs::write(
        session_dir.join("session.json"),
        serde_json::to_vec(&metadata).unwrap(),
    )
    .unwrap();
    fs::write(
        session_dir.join("messages.jsonl"),
        b"{\"payload\":{\"type\":\"user\",\"content\":\"First Kiro prompt\"}}\n",
    )
    .unwrap();
    for (index, event) in events.iter().enumerate() {
        let payload = json!({"hook_event_name":event, "session_id":SESSION,
            "turn_id": (*event != "SessionStart").then_some("fixture-turn")});
        fs::write(
            workspace.join(format!("hook-{index}.json")),
            serde_json::to_vec(&payload).unwrap(),
        )
        .unwrap();
    }
    let executable = root.join(AgentProvider::Kiro.definition().executable);
    script(
        &executable,
        r#"
set -eu
test -t 0 && test -t 1 && test -t 2
for payload in hook-*.json; do
  CATE_HOOK_PROVIDER=kiro "$CATE_FIXTURE_CLI" agent-hook < "$payload"
done
touch hooks-finished
while [ ! -f retire-kiro ]; do /bin/sleep 0.01; done
"#,
    );
    let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
    let mut runtime = config
        .start_local_terminals_with_shell(shell(home))
        .await
        .unwrap();
    runtime
        .configure_agent_launches(BTreeMap::from([(
            AgentProvider::Kiro,
            AgentLaunchProfile {
                executable,
                hook_bridge: None,
                environment: BTreeMap::from([
                    ("KIRO_HOME".into(), kiro_home.to_str().unwrap().into()),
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
    let panel_id = PanelId::new("kiro-stamp").unwrap();
    add_terminal(runtime.document_handle(), &panel_id, 1, None).await;
    let (shutdown, stopped) = tokio::sync::oneshot::channel();
    let serving = tokio::spawn(runtime.serve(async {
        let _ = stopped.await;
    }));
    let (mut read, mut write) = owner_peer(&config).await;
    let target = launch_terminal(&mut read, &mut write, 1, &panel_id, AgentProvider::Kiro).await;
    let mut peer = ActivityPeer {
        read,
        write,
        next_request: 3,
    };
    timeout(
        Duration::from_secs(5),
        wait_for_file(&workspace.join("hooks-finished")),
    )
    .await
    .expect("real Kiro terminal did not report its native hooks");
    assert_eq!(
        peer.request::<agent::Activity>(&()).await.entries[0].status,
        expected
    );
    let conversation = peer
        .request::<agent::Conversation>(&agent::ConversationRequest {
            terminal: target,
            older_than: None,
        })
        .await;
    assert_eq!(conversation.provider_session, SESSION);
    assert_eq!(conversation.messages[0].text, "First Kiro prompt");
    fs::write(workspace.join("retire-kiro"), b"").unwrap();
    let resumable = loop {
        let row = peer
            .request::<terminal::Sessions>(&())
            .await
            .sessions
            .remove(0);
        if row.state == terminal::SessionState::Exited {
            break row.can_resume_agent;
        }
        sleep(Duration::from_millis(50)).await;
    };
    let store = config.runtime.directory().join("kiro-resume.json");
    if resumable {
        timeout(Duration::from_secs(3), wait_for_file(&store))
            .await
            .expect("verified Kiro resume identity did not persist");
    }
    let session = match fs::read(store) {
        Ok(bytes) => {
            let durable: Value = serde_json::from_slice(&bytes).unwrap();
            let entries = durable["entries"].as_array().unwrap();
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0]["panel"], panel_id.as_str());
            Some(
                entries[0]["transcript"]["session"]
                    .as_str()
                    .unwrap()
                    .to_owned(),
            )
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => panic!("could not read private Kiro resume stamp: {error}"),
    };
    assert_eq!(resumable, session.is_some());
    drop(peer);
    shutdown.send(()).unwrap();
    serving.await.unwrap().unwrap();
    session
}
