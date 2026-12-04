use super::*;

const SESSION: &str = "554d0594-febf-4b19-a53a-937da19457c5";

#[tokio::test]
#[ignore = "gap: cursor-session-start-does-not-stamp-verified-transcript"]
async fn cursor_stamps_the_existing_transcript_on_session_start() {
    timeout(Duration::from_secs(30), async {
        let with_first_prompt = cursor_stamp_after(true).await;
        assert_eq!(
            with_first_prompt.as_deref(),
            Some(SESSION),
            "the prompt control must persist its verified Cursor session"
        );
        let start = cursor_stamp_after(false).await;
        assert_eq!(
            start.as_deref(),
            Some(SESSION),
            "authenticated Cursor sessionStart did not stamp the existing transcript"
        );
    })
    .await
    .expect("isolated Cursor stamp fixture did not finish");
}

async fn cursor_stamp_after(report_prompt: bool) -> Option<String> {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root().canonicalize().unwrap();
    let workspace = root.join("p");
    fs::create_dir(&workspace).unwrap();
    let cursor = root.join("cursor-home");
    let slug = workspace
        .to_str()
        .unwrap()
        .split(|character: char| !character.is_ascii_alphanumeric())
        .filter(|segment| !segment.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let transcript = cursor
        .join("projects")
        .join(slug)
        .join("agent-transcripts")
        .join(SESSION)
        .join(format!("{SESSION}.jsonl"));
    fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    fs::write(&transcript, b"{\"role\":\"user\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"Open Cursor workspace\"}]}}\n").unwrap();
    for (name, event) in [("start", "sessionStart"), ("turn", "beforeSubmitPrompt")] {
        if name == "turn" && !report_prompt {
            continue;
        }
        let payload = serde_json::json!({"hook_event_name":event, "conversation_id":SESSION,
            "workspace_roots":[workspace], "transcript_path":transcript});
        fs::write(
            workspace.join(format!("{name}.json")),
            serde_json::to_vec(&payload).unwrap(),
        )
        .unwrap();
    }
    let executable = root.join("cursor-agent");
    fs::write(
        &executable,
        r#"#!/bin/sh
set -eu
test -t 0 && test -t 1 && test -t 2
CATE_HOOK_PROVIDER=cursor "$CATE_FIXTURE_CLI" agent-hook < start.json
if [ -f turn.json ]; then
  CATE_HOOK_PROVIDER=cursor "$CATE_FIXTURE_CLI" agent-hook < turn.json
fi
touch hooks-finished
while [ ! -f retire ]; do /bin/sleep 0.01; done
"#,
    )
    .unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
    let mut runtime = config.start_local_terminals().await.unwrap();
    let provider = AgentProvider::Cursor;
    runtime
        .configure_agent_launches(BTreeMap::from([(
            provider,
            AgentLaunchProfile {
                executable,
                hook_bridge: None,
                environment: BTreeMap::from([
                    ("CURSOR_DATA_DIR".into(), cursor.to_str().unwrap().into()),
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
    let epoch = runtime.endpoint().epoch().clone();
    let (stop, stopped) = oneshot::channel();
    let serving = tokio::spawn(runtime.serve(async {
        let _ = stopped.await;
    }));
    let mut peer = Peer::open(&config).await;
    let contract = contracts()
        .into_iter()
        .find(|row| row.provider == provider)
        .unwrap();
    create_panels(&mut peer, epoch, &[contract]).await;
    let session = peer
        .call::<terminal_rpc::Sessions>(&())
        .await
        .sessions
        .remove(0)
        .id;
    let started = peer
        .call::<terminal_rpc::LaunchAgent>(&launch(provider, session.clone()))
        .await;
    let terminal_rpc::LaunchOutcome::Started { terminal } = started.outcome else {
        panic!("the private Cursor fixture did not launch");
    };
    wait_file(&workspace.join("hooks-finished")).await;
    let expected = if report_prompt {
        AgentStatus::Running
    } else {
        AgentStatus::Idle
    };
    expect_activity(&mut peer, &session, terminal, provider, expected).await;
    let conversation = peer
        .call::<agent_rpc::Conversation>(&agent_rpc::ConversationRequest {
            terminal: TerminalResource {
                session: session.clone(),
                terminal,
            },
            older_than: None,
        })
        .await;
    assert_eq!(conversation.provider_session, SESSION);
    assert_eq!(conversation.messages[0].text, "Open Cursor workspace");
    fs::write(workspace.join("retire"), b"").unwrap();
    let exited = loop {
        let row = peer
            .call::<terminal_rpc::Sessions>(&())
            .await
            .sessions
            .remove(0);
        if row.state == terminal_rpc::SessionState::Exited {
            break row;
        }
        sleep(Duration::from_millis(50)).await;
    };
    let store = config.runtime.directory().join("cursor-resume.json");
    let stamp = if exited.can_resume_agent {
        wait_file(&store).await;
        let data: Value = serde_json::from_slice(&fs::read(store).unwrap()).unwrap();
        let entries = data["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["panel"], session.panel.as_str());
        Some(
            entries[0]["transcript"]["session"]
                .as_str()
                .unwrap()
                .to_owned(),
        )
    } else {
        assert!(!store.exists());
        None
    };
    drop(peer);
    stop.send(()).unwrap();
    serving.await.unwrap().unwrap();
    stamp
}
