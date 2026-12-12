use super::*;

fn rollout(workspace: &Path, path: &Path, id: &str, text: &str) {
    let header = serde_json::json!({"type":"session_meta", "payload":{"id":id,"cwd":workspace,"source":"cli"}});
    let prompt =
        serde_json::json!({"type":"event_msg","payload":{"type":"user_message","message":text}});
    fs::write(path, format!("{header}\n{prompt}\n")).unwrap();
}

#[tokio::test]
async fn owned_codex_session_is_visible_before_its_first_authenticated_hook() {
    let before_hook = probe_codex_transcripts(CodexBoundary::SessionStart).await;
    assert_eq!(
        before_hook.as_deref(),
        Some("resumed"),
        "an owned Codex PTY's open transcript remained undiscovered until an authenticated hook"
    );
}

#[tokio::test]
async fn a_late_open_codex_transcript_cannot_replace_the_authenticated_session() {
    probe_codex_transcripts(CodexBoundary::SessionStart).await;
}

#[tokio::test]
async fn a_codex_terminal_that_exits_before_authentication_stops_publishing_its_transcript() {
    probe_codex_transcripts(CodexBoundary::Exit).await;
}

#[derive(Clone, Copy)]
enum CodexBoundary {
    SessionStart,
    Exit,
}

async fn probe_codex_transcripts(boundary: CodexBoundary) -> Option<String> {
    timeout(Duration::from_secs(25), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let workspace = root.join("p");
        let home = root.join("home");
        let sessions = home.join("sessions");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir_all(&sessions).unwrap();
        let unannounced = sessions.join("rollout-prehook-resumed.jsonl");
        let announced = sessions.join("rollout-native-hook-session.jsonl");
        let late = sessions.join("rollout-late-stale.jsonl");
        rollout(&workspace, &unannounced, "resumed", "Prompt from the running unannounced Codex session");
        rollout(&workspace, &announced, "hook-session", "Prompt from authenticated SessionStart");
        rollout(&workspace, &late, "stale", "A stale prompt from a later open descriptor");
        let payload = serde_json::json!({"hook_event_name":"SessionStart","session_id":"hook-session",
            "source":"startup","cwd":workspace,"transcript_path":announced});
        fs::write(workspace.join("session-start.json"), serde_json::to_vec(&payload).unwrap()).unwrap();
        let executable = root.join("codex");
        fs::write(&executable, r#"#!/bin/sh
set -eu
test -t 0 && test -t 1 && test -t 2
test "$CATE_AGENT_PROVIDER" = codex
exec 9< "$CODEX_HOME/sessions/rollout-prehook-resumed.jsonl"
touch prehook-session-open
while [ ! -f report-session-start ]; do
    if [ -f exit-before-session-start ]; then exit 0; fi
    /bin/sleep 0.01
done
CATE_HOOK_PROVIDER=codex "$CATE_FIXTURE_CLI" agent-hook < session-start.json
touch hook-reported
while [ ! -f open-late-transcript ]; do /bin/sleep 0.01; done
exec 8< "$CODEX_HOME/sessions/rollout-late-stale.jsonl"
IFS= read -r stale_header <&8
printf '%s\n' "$stale_header" > late-header-tmp
mv late-header-tmp late-transcript-open
while [ ! -f retire ]; do /bin/sleep 0.01; done
"#).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
        let mut runtime = config.start_local_terminals().await.unwrap();
        let provider = AgentProvider::Codex;
        runtime.configure_agent_launches(BTreeMap::from([(provider, AgentLaunchProfile {
            executable, hook_bridge: None,
            environment: BTreeMap::from([
                ("CODEX_HOME".into(), home.to_str().unwrap().into()),
                ("HOME".into(), home.to_str().unwrap().into()),
                ("CATE_FIXTURE_CLI".into(), std::env::var("CATE_TEST_CLI").expect("pinned CLI fixture")),
            ]),
        })])).unwrap();
        let trust = runtime.trust();
        trust.change(TrustChange { expected: trust.current().cursor, trusted: true }).await.unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let mut peer = Peer::open(&config).await;
        let contract = contracts().into_iter().find(|row| row.provider == provider).unwrap();
        create_panels(&mut peer, epoch, &[contract]).await;
        let session = peer.call::<terminal_rpc::Sessions>(&()).await.sessions.remove(0).id;
        let launch = peer.call::<terminal_rpc::LaunchAgent>(&launch(provider, session.clone())).await;
        let terminal_rpc::LaunchOutcome::Started { terminal } = launch.outcome else { panic!("the private Codex PTY did not start"); };
        wait_file(&workspace.join("prehook-session-open")).await;
        expect_activity(&mut peer, &session, terminal, provider, AgentStatus::Unknown).await;
        let target = TerminalResource { session: session.clone(), terminal };
        if matches!(boundary, CodexBoundary::Exit) {
            verify_retired_conversation(&mut peer, target, &workspace).await;
            assert!(unannounced.is_file());
            assert!(!workspace.join("hook-reported").exists());
            drop(peer);
            shutdown.send(()).unwrap();
            serving.await.unwrap().unwrap();
            return None;
        }
        // Observe through a native scan interval with the real transcript FD open.
        sleep(Duration::from_millis(1100)).await;
        let mut feed = cate_client::AgentConversationFeed::new(target.clone());
        let initial = peer.call::<agent_rpc::PollConversation>(&feed.request()).await;
        feed.apply(initial).unwrap();
        let before_hook = feed.snapshot().unwrap().page.as_ref().map(|page| page.provider_session.clone());
        fs::write(workspace.join("report-session-start"), b"").unwrap();
        wait_file(&workspace.join("hook-reported")).await;
        let verified = peer.call::<agent_rpc::Conversation>(&agent_rpc::ConversationRequest {
            terminal: target.clone(), older_than: None,
        }).await;
        assert_eq!(verified.provider_session, "hook-session");
        assert_eq!(verified.messages[0].text, "Prompt from authenticated SessionStart");
        expect_activity(&mut peer, &session, terminal, provider, AgentStatus::Idle).await;

        fs::write(workspace.join("open-late-transcript"), b"").unwrap();
        let marker = workspace.join("late-transcript-open");
        wait_file(&marker).await;
        let late_header: Value = serde_json::from_slice(&fs::read(marker).unwrap()).unwrap();
        assert_eq!(late_header["payload"]["id"], "stale");
        sleep(Duration::from_millis(1100)).await;
        let current = peer.call::<agent_rpc::Conversation>(&agent_rpc::ConversationRequest {
            terminal: target, older_than: None,
        }).await;
        assert_eq!(current.provider_session, "hook-session");
        assert_eq!(current.messages[0].text, "Prompt from authenticated SessionStart");
        expect_activity(&mut peer, &session, terminal, provider, AgentStatus::Idle).await;
        fs::write(workspace.join("retire"), b"").unwrap();
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
        before_hook
    }).await.expect("isolated Codex pre-hook identity fixture deadline")
}

async fn verify_retired_conversation(peer: &mut Peer, target: TerminalResource, workspace: &Path) {
    let mut feed = cate_client::AgentConversationFeed::new(target.clone());
    let initial = peer
        .call::<agent_rpc::PollConversation>(&feed.request())
        .await;
    feed.apply(initial).unwrap();
    // The live process is recognized by the rollout it holds open.
    let shown = feed.snapshot().unwrap().page.as_ref().unwrap();
    assert_eq!(shown.provider_session, "resumed");

    let call = peer
        .send::<agent_rpc::PollConversation>(&feed.request())
        .await;
    let reply = {
        let pending = peer.reply(call);
        tokio::pin!(pending);
        tokio::select! {
            reply = &mut pending => panic!("the conversation poll completed while the Codex terminal was still live: {reply:?}"),
            _ = sleep(Duration::from_millis(100)) => {}
        }
        fs::write(workspace.join("exit-before-session-start"), b"").unwrap();
        timeout(WAIT, pending)
            .await
            .expect("the in-flight conversation poll did not settle after exit")
    };
    assert!(
        matches!(&reply, Reply::Error(error) if error.code == RpcErrorCode::Gone),
        "a retired Codex terminal returned a conversation reply: {reply:?}"
    );

    timeout(WAIT, async {
        loop {
            let catalog = peer.call::<terminal_rpc::List>(&()).await;
            let exit = catalog.terminals.iter().find_map(|info| {
                (info.cursor.terminal == target.terminal)
                    .then_some(info.exit)
                    .flatten()
            });
            if let Some(exit) = exit {
                assert_eq!(exit.code, Some(0));
                assert_eq!(exit.signal, None);
                break;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the private Codex terminal did not report its natural exit");
}
