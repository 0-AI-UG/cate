use super::*;

fn rollout(workspace: &Path, path: &Path, id: &str, text: &str) {
    let header = serde_json::json!({"type":"session_meta", "payload":{"id":id,"cwd":workspace,"source":"cli"}});
    let prompt =
        serde_json::json!({"type":"event_msg","payload":{"type":"user_message","message":text}});
    fs::write(path, format!("{header}\n{prompt}\n")).unwrap();
}

#[tokio::test]
async fn a_codex_terminal_that_exits_stops_publishing_its_conversation() {
    timeout(Duration::from_secs(25), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let workspace = root.join("p");
        let home = root.join("home");
        let sessions = home.join("sessions");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir_all(&sessions).unwrap();
        let announced = sessions.join("rollout-native-hook-session.jsonl");
        rollout(&workspace, &announced, "hook-session", "Prompt from the reported session");
        let payload = serde_json::json!({"hook_event_name":"SessionStart","session_id":"hook-session",
            "source":"startup","cwd":workspace,"transcript_path":announced});
        fs::write(workspace.join("session-start.json"), serde_json::to_vec(&payload).unwrap()).unwrap();
        let executable = root.join("codex");
        fs::write(&executable, cate_test_support::hook_script(r#"#!/bin/sh
set -eu
test -t 0 && test -t 1 && test -t 2
cate_hook codex < session-start.json
touch hook-reported
while [ ! -f retire ]; do /bin/sleep 0.01; done
"#)).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
        let mut runtime = config.start_local_terminals().await.unwrap();
        let provider = AgentProvider::Codex;
        runtime.use_cli("/usr/bin/true".into());
        runtime.configure_agent_launches(BTreeMap::from([(provider, AgentLaunchProfile {
            executable,
            environment: BTreeMap::from([
                ("CODEX_HOME".into(), home.to_str().unwrap().into()),
                ("HOME".into(), home.to_str().unwrap().into()),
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
        wait_file(&workspace.join("hook-reported")).await;
        verify_retired_conversation(&mut peer, TerminalResource { session, terminal }, &workspace).await;
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    }).await.expect("isolated Codex retired conversation fixture deadline")
}

async fn verify_retired_conversation(peer: &mut Peer, target: TerminalResource, workspace: &Path) {
    let mut feed = cate_client::AgentConversationFeed::new(target.clone());
    let initial = peer
        .call::<agent_rpc::PollConversation>(&feed.request())
        .await;
    feed.apply(initial).unwrap();
    let shown = feed.snapshot().unwrap().page.as_ref().unwrap();
    assert_eq!(shown.provider_session, "hook-session");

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
        fs::write(workspace.join("retire"), b"").unwrap();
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
