use super::*;

const ROTATED: &str = "07119146-081e-4af1-aa1e-1e4ff27f5660";

async fn report(
    root: &Path,
    workspace: &Path,
    transcript: &Path,
    session: &str,
    event: &str,
    cause: Option<&str>,
) {
    let payload = serde_json::json!({
        "hook_event_name": event,
        "session_id": session,
        "cwd": workspace,
        "transcript_path": transcript,
        "source": cause.filter(|_| event == "SessionStart"),
        "reason": cause.filter(|_| event == "SessionEnd"),
        "prompt": (event == "TurnStart").then_some("Retain the original project prompt."),
    });
    let pending = root.join("hook.pending");
    fs::write(&pending, serde_json::to_vec(&payload).unwrap()).unwrap();
    fs::rename(pending, root.join("next-hook")).unwrap();
    timeout(Duration::from_secs(5), wait_file(&root.join("hook-ack")))
        .await
        .unwrap_or_else(|_| {
            panic!("the native Claude bridge did not acknowledge {event} for {session}")
        });
    fs::remove_file(root.join("hook-ack")).unwrap();
}

#[tokio::test]
async fn claude_resume_retires_rotated_session_proof_until_a_new_turn() {
    timeout(Duration::from_secs(40), async {
        check_rotation(true, false).await;
        check_rotation(true, true).await;
        check_rotation(false, false).await;
    })
    .await
    .expect("isolated Claude rotation matrix did not finish");
}

async fn check_rotation(ends_old_session: bool, proves_new_session: bool) {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root().canonicalize().unwrap();
    let workspace = root.join("p");
    fs::create_dir(&workspace).unwrap();
    let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
    let provider = AgentProvider::ClaudeCode;
    let (profile, transcript) = profile(&root, &workspace, None);
    let rotated = transcript.with_file_name(format!("{ROTATED}.jsonl"));
    let mut runtime = config.start_local_terminals().await.unwrap();
    runtime.use_cli("/usr/bin/true".into());
    runtime
        .configure_agent_launches(BTreeMap::from([(provider, profile.clone())]))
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
        .find(|contract| contract.provider == provider)
        .unwrap();
    create_panels(&mut peer, epoch, &[contract]).await;
    let session = peer.call::<rpc::Sessions>(&()).await.sessions.remove(0).id;
    let launched = peer
        .call::<rpc::LaunchAgent>(&launch(provider, session.clone()))
        .await;
    let rpc::LaunchOutcome::Started { terminal } = launched.outcome else {
        panic!("original Claude process launch failed: {launched:?}");
    };
    wait_file(&root.join("ready")).await;
    report(&root, &workspace, &transcript, SESSION, "TurnStart", None).await;
    let target = TerminalResource {
        session: session.clone(),
        terminal,
    };
    let original = peer
        .call::<agent::Conversation>(&agent::ConversationRequest {
            terminal: target.clone(),
            older_than: None,
        })
        .await;
    assert_eq!(original.provider_session, SESSION);
    let mut watch = cate_client::AgentConversationFeed::new(target.clone());
    let initial = peer.call::<agent::PollConversation>(&watch.request()).await;
    assert!(watch.apply(initial).unwrap());
    assert!(
        watch
            .snapshot()
            .unwrap()
            .page
            .as_ref()
            .is_some_and(|page| !page.messages.is_empty())
    );
    if ends_old_session {
        report(
            &root,
            &workspace,
            &transcript,
            SESSION,
            "SessionEnd",
            Some("clear"),
        )
        .await;
    }
    report(
        &root,
        &workspace,
        &rotated,
        ROTATED,
        "SessionStart",
        Some(if ends_old_session { "clear" } else { "startup" }),
    )
    .await;
    for event in ["TurnEnd", "PostToolUse", "SessionEnd"] {
        report(&root, &workspace, &transcript, SESSION, event, None).await;
    }
    let cleared = peer.call::<agent::PollConversation>(&watch.request()).await;
    assert!(watch.apply(cleared).unwrap());
    let reset = watch.snapshot().unwrap();
    assert!(reset.page.is_none() && reset.steps.is_empty());
    if proves_new_session {
        let fresh = fs::read_to_string(&transcript)
            .unwrap()
            .replace(SESSION, ROTATED)
            .replace("Retain", "Rotated");
        fs::write(&rotated, fresh).unwrap();
        report(&root, &workspace, &rotated, ROTATED, "TurnStart", None).await;
        let current = peer
            .call::<agent::Conversation>(&agent::ConversationRequest {
                terminal: target.clone(),
                older_than: None,
            })
            .await;
        assert_eq!(current.provider_session, ROTATED);
    }
    fs::write(root.join("exit"), []).unwrap();
    let exited = wait_session(&mut peer, rpc::SessionState::Exited).await;
    assert_eq!(exited.can_resume_agent, proves_new_session);
    let stamp = config.runtime.directory().join("claude-resume.json");
    if proves_new_session {
        let durable: Value = serde_json::from_slice(&fs::read(&stamp).unwrap()).unwrap();
        let entries = durable["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["transcript"]["session"], ROTATED);
    } else {
        // It had one while its first session ran.
        let durable: Value = serde_json::from_slice(&fs::read(&stamp).unwrap()).unwrap();
        assert_eq!(
            durable["entries"],
            serde_json::json!([]),
            "rotation kept a retired Claude resume stamp"
        );
    }
    drop((peer, trust));
    stop.send(()).unwrap();
    serving.await.unwrap().unwrap();

    let mut runtime = config.start_local_terminals().await.unwrap();
    runtime.use_cli("/usr/bin/true".into());
    runtime
        .configure_agent_launches(BTreeMap::from([(provider, profile)]))
        .unwrap();
    let (stop, stopped) = oneshot::channel();
    let serving = tokio::spawn(runtime.serve(async {
        let _ = stopped.await;
    }));
    let mut peer = Peer::open(&config).await;
    let restored = peer.call::<rpc::Sessions>(&()).await.sessions.remove(0);
    assert_eq!(restored.id.panel, session.panel);
    assert_eq!(restored.can_resume_agent, proves_new_session);
    if proves_new_session {
        let request = rpc::ResumeAgentRequest {
            source: cursor(&mut peer, restored.terminal.unwrap()).await,
            session: restored.id,
            operation: 1,
        };
        let resume = peer.call::<rpc::ResumeAgent>(&request).await;
        assert!(matches!(resume.outcome, rpc::LaunchOutcome::Started { .. }));
        wait_file(&root.join("resume-argv")).await;
        assert_eq!(
            fs::read(root.join("resume-argv")).unwrap(),
            format!("--resume\0{ROTATED}\0").as_bytes()
        );
        fs::write(root.join("resume-exit"), []).unwrap();
        wait_session(&mut peer, rpc::SessionState::Exited).await;
    }
    drop(peer);
    stop.send(()).unwrap();
    serving.await.unwrap().unwrap();
}
