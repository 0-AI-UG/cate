use super::*;

#[tokio::test]
#[ignore = "spawned only inside a disposable Codex subscription PTY"]
async fn report_two_turns_from_generated_hooks() {
    if !hook_fixture_child_requested() {
        return;
    }
    timeout(Duration::from_secs(12), async {
        let settings: Value =
            serde_json::from_slice(&fs::read(".codex/hooks.json").unwrap()).unwrap();
        let workspace = std::env::current_dir().unwrap();
        for (marker, event, turn) in [
            ("session", "SessionStart", ""),
            ("first-start", "UserPromptSubmit", "first-hook-turn"),
            ("first-stop", "Stop", "first-hook-turn"),
            ("second-start", "UserPromptSubmit", "second-hook-turn"),
            ("second-stop", "Stop", "second-hook-turn"),
        ] {
            wait_for_file(Path::new(&format!("hook-subscription-{marker}-go"))).await;
            let mut payload = json!({
                "session_id": SESSION, "hook_event_name": event, "cwd": workspace,
            });
            if !turn.is_empty() {
                payload["turn_id"] = json!(turn);
            }
            if event == "UserPromptSubmit" {
                payload["prompt"] = json!("Review the fixture");
            }
            generated_hook(&settings, event, &payload);
            fs::write(format!("hook-subscription-{marker}-ack"), b"").unwrap();
        }
        wait_for_file(Path::new("retire-hook-subscription")).await;
    })
    .await
    .expect("isolated generated Codex subscription fixture deadline");
}

#[tokio::test]
async fn cancelling_hook_activity_stops_delivery_and_shutdown_keeps_the_installed_bridge() {
    timeout(Duration::from_secs(20), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        let home = fixture.root().join("home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        let executable = fixture.root().join("codex");
        fs::write(&executable, b"#!/bin/sh\nCATE_TEST_PTY_CHILD=1 exec \"$CATE_AGENT_FIXTURE\" --ignored --exact hook_subscription::report_two_turns_from_generated_hooks --nocapture\n").unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let cli = PathBuf::from(std::env::var_os("CATE_TEST_CLI").expect("pinned CLI fixture")).canonicalize().unwrap();
        let bridge = fixture.root().join("fixture hook bridge");
        symlink(&cli, &bridge).unwrap();
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let mut runtime = config.start_local_terminals_with_shell(TerminalShellProfile {
            preferred: Some(ShellCandidate { program: "/bin/sh".into(), args: vec![] }),
            fallbacks: vec![], home: home.clone(), terminal_type: "xterm-256color".into(),
            environment: BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]),
        }).await.unwrap();
        let provider = AgentProvider::Codex;
        runtime.configure_agent_launches(BTreeMap::from([(provider, AgentLaunchProfile {
            executable,
            environment: BTreeMap::from([
                ("CODEX_HOME".into(), home.to_str().unwrap().into()),
                ("CATE_AGENT_FIXTURE".into(), std::env::current_exe().unwrap().to_str().unwrap().into()),
            ]),
            hook_bridge: Some(bridge.clone()),
        })])).unwrap();
        let trust = runtime.trust();
        trust.change(TrustChange { expected: trust.current().cursor, trusted: true }).await.unwrap();
        let policy = trust.agent_hook_policy().await.unwrap();
        trust.set_agent_hook_mode(agent::HookModeChange { expected: policy.cursor, provider, mode: AgentHookMode::On }).await.unwrap();
        drop(trust);
        let panel_id = PanelId::new("codex-hook-subscription").unwrap();
        add_terminal(runtime.document_handle(), &panel_id, 1).await;
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let mut owner = connect_owner(&config).await;
        let mut observer = connect_owner(&config).await;
        let target = launch_agent(&mut owner, &panel_id, provider).await;
        let settings_path = workspace.join(".codex/hooks.json");
        let installed = fs::read(&settings_path).unwrap();
        let settings: Value = serde_json::from_slice(&installed).unwrap();
        assert_eq!(settings["hooks"]["Stop"][0]["hooks"][0]["command"],
            format!("CATE_HOOK_PROVIDER=codex '{}' agent-hook", bridge.display()));

        release_hook(&workspace, "session").await;
        release_hook(&workspace, "first-start").await;
        let running = observer.call::<agent::Activity>(&()).await;
        assert_eq!(status(&running, &target), AgentStatus::Running);
        let first = begin_poll(&mut observer, &running.cursor).await;
        release_hook(&workspace, "first-stop").await;
        let first = completed_poll(&mut observer, first).await;
        assert_eq!(status(&first, &target), AgentStatus::Idle);
        assert_eq!(first.turn_completions[0].terminal, target);
        assert_eq!(first.turn_completions[0].sequence, 1);

        let cancelled = begin_poll(&mut observer, &first.cursor).await;
        assert!(timeout(Duration::from_millis(80), observer.read.next_frame()).await.is_err());
        observer.write.enqueue(&Frame::Control(Message::Cancel { id: cancelled })).unwrap();
        observer.write.flush().await.unwrap();
        assert!(matches!(poll_reply(&mut observer, cancelled).await, Reply::Error(error) if error.code == RpcErrorCode::Cancelled));

        release_hook(&workspace, "second-start").await;
        let running = owner.call::<agent::Activity>(&()).await;
        assert_eq!(status(&running, &target), AgentStatus::Running);
        let second = begin_poll(&mut owner, &running.cursor).await;
        release_hook(&workspace, "second-stop").await;
        let second = completed_poll(&mut owner, second).await;
        assert_eq!(status(&second, &target), AgentStatus::Idle);
        assert_eq!(second.turn_completions[0].terminal, target);
        assert_eq!(second.turn_completions[0].sequence, 2);
        assert!(timeout(Duration::from_millis(100), observer.read.next_frame()).await.is_err());
        assert_eq!(observer.call::<agent::Activity>(&()).await.cursor, second.cursor);

        fs::write(workspace.join("retire-hook-subscription"), b"").unwrap();
        drop((observer, owner));
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
        assert!(connect_local(&config.runtime.socket()).await.is_err());
        assert_eq!(fs::read(settings_path).unwrap(), installed);
        assert_eq!(fs::read_link(&bridge).unwrap(), cli);
        assert!(bridge.is_file());
    }).await.expect("isolated hook subscription disposal deadline");
}

async fn release_hook(workspace: &Path, marker: &str) {
    fs::write(
        workspace.join(format!("hook-subscription-{marker}-go")),
        b"",
    )
    .unwrap();
    wait_for_file(&workspace.join(format!("hook-subscription-{marker}-ack"))).await;
}

async fn begin_poll(peer: &mut Peer, cursor: &agent::ActivityCursor) -> u64 {
    let id = peer.next;
    peer.next += 1;
    peer.write
        .enqueue(&Frame::Control(
            agent::PollActivity::request(id, cursor).unwrap(),
        ))
        .unwrap();
    peer.write.flush().await.unwrap();
    id
}

async fn poll_reply(peer: &mut Peer, id: u64) -> Reply {
    let Some(Frame::Control(Message::Response {
        id: observed,
        reply,
    })) = peer.read.next_frame().await.unwrap()
    else {
        panic!("the native activity request did not answer");
    };
    assert_eq!(observed, id);
    reply
}

async fn completed_poll(peer: &mut Peer, id: u64) -> agent::ActivitySnapshot {
    let reply = poll_reply(peer, id).await;
    let Reply::Ok(value) = reply else {
        panic!("native hook state did not reach its observer: {reply:?}");
    };
    agent::PollActivity::decode_output(value).unwrap()
}
