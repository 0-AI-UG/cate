use super::*;

fn paths() -> (PathBuf, PathBuf) {
    let root = PathBuf::from(std::env::var_os("CATE_TEST_DESKTOP_FIXTURE_ROOT").unwrap());
    assert!(root.is_absolute());
    assert_eq!(root.canonicalize().unwrap(), root);
    let workspace = root.join("Canvas Fixture").canonicalize().unwrap();
    assert_eq!(workspace.parent(), Some(root.as_path()));
    (root, workspace)
}

#[test]
#[ignore = "fixture producer for the signed agent resume probe"]
fn prepare_native_desktop_resume_fixture() {
    let (root, workspace) = paths();
    let bridge = PathBuf::from(std::env::var_os("CATE_TEST_CLI").unwrap());
    let mut profile =
        super::resume::prepare_codex_fixture(&root.join("native-codex"), &workspace, &bridge);
    if std::env::var_os("CATE_NATIVE_FIXTURE_RELATION_CONTEXT_CHIP").is_some() {
        profile
            .environment
            .insert("CATE_PROVIDER_CONTEXT_CHIP".into(), "1".into());
    }
    if std::env::var("CATE_NATIVE_FIXTURE_NOTIFICATION_FOCUS").as_deref() == Ok("1") {
        let device = cate_foundation::paths::DataPaths::new(&root.join("d"))
            .unwrap()
            .device;
        cate_foundation::prepare_private_directory(&device).unwrap();
        let mut settings = cate_foundation::JsonStore::new(
            &device.join("notification-settings.json"),
            512,
            |_| true,
        )
        .unwrap();
        assert!(settings.load_strict().unwrap().is_none());
        settings
            .save(&serde_json::json!({
                "notificationsEnabled": true,
                "notifyOnlyWhenUnfocused": false,
            }))
            .unwrap();
        profile
            .environment
            .insert("CATE_PROVIDER_EXPECT_RESUMED_INPUT".into(), "m".into());
    }
    // The resumed agent works one turn (a prompt and a shell step) and ends
    // it once the probe signals, so the sidebar shows its activity line and
    // a ready thread to settle and reopen.
    if let Some(report) = std::env::var_os("CATE_TEST_DESKTOP_FIXTURE_REPORT") {
        let transcript = profile.environment["CATE_PROVIDER_TRANSCRIPT"].clone();
        let hook = |event: serde_json::Value| {
            let mut payload = serde_json::json!({
                "session_id": "fixture-session", "transcript_path": transcript,
            });
            payload
                .as_object_mut()
                .unwrap()
                .extend(event.as_object().unwrap().clone());
            serde_json::to_vec(&payload).unwrap()
        };
        let provider = root.join("native-codex");
        for (name, event) in [
            (
                "resume-turn-1.json",
                serde_json::json!({"hook_event_name":"SessionStart","source":"resume"}),
            ),
            (
                "resume-turn-2.json",
                serde_json::json!({"hook_event_name":"UserPromptSubmit","prompt":"Run the tests"}),
            ),
            (
                "resume-turn-3.json",
                serde_json::json!({"hook_event_name":"PostToolUse","tool_name":"shell",
                "tool_use_id":"call-1","tool_input":{"command":["cargo","test"]}}),
            ),
            (
                "resume-turn-stop.json",
                serde_json::json!({"hook_event_name":"Stop"}),
            ),
        ] {
            fs::write(provider.join(name), hook(event)).unwrap();
        }
        profile.environment.insert(
            "CATE_PROVIDER_SIGNALS".into(),
            PathBuf::from(report).to_str().unwrap().to_owned(),
        );
    }
    let profile = serde_json::json!({ "codex": {
        "executable": profile.executable,
        "environment": profile.environment,
        "hook_bridge": profile.hook_bridge,
    }});
    fs::write(
        root.join("resume-agent-profiles.json"),
        serde_json::to_vec(&profile).unwrap(),
    )
    .unwrap();
}

#[test]
#[ignore = "start and finish the original Codex fixture process against the running signed probe engine"]
fn start_native_desktop_resume_source() {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let (root, workspace) = paths();
            let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
            let mut peer = Peer::open(&config).await;
            let session = terminal_call::<terminal_rpc::Sessions>(&mut peer, &())
                .await
                .sessions
                .into_iter()
                .find(|entry| entry.id.panel.as_str() == "fixture-terminal")
                .unwrap();
            let mut request = launch(AgentProvider::Codex, session.id.clone());
            request.terminal.palette.foreground = [230; 3];
            request.terminal.palette.cursor = [255; 3];
            let receipt = terminal_call::<terminal_rpc::LaunchAgent>(&mut peer, &request).await;
            assert!(matches!(
                receipt.outcome,
                terminal_rpc::LaunchOutcome::Started { .. }
            ));
            let provider = root.join("native-codex");
            wait_file(&provider.join("ready")).await;
            fs::write(provider.join("exit"), []).unwrap();
            timeout(WAIT, async {
                loop {
                    let catalog = terminal_call::<terminal_rpc::Sessions>(&mut peer, &()).await;
                    if catalog.sessions.iter().any(|entry| {
                        entry.id == session.id
                            && entry.state == terminal_rpc::SessionState::Exited
                            && entry.can_resume_agent
                    }) {
                        return;
                    }
                    sleep(Duration::from_millis(25)).await;
                }
            })
            .await
            .expect("the authenticated fixture agent did not become resumable");
        });
}

async fn terminal_call<M: RpcMethod>(peer: &mut Peer, params: &M::Params) -> M::Output {
    timeout(WAIT, async {
        loop {
            match super::resume::reply::<M>(peer, params).await {
                Reply::Ok(value) => return M::decode_output(value).expect("typed terminal reply"),
                Reply::Error(error)
                    if error.code == cate_protocol::RpcErrorCode::ResourceExhausted =>
                {
                    sleep(Duration::from_millis(25)).await;
                }
                reply => panic!("native resume fixture RPC rejected: {reply:?}"),
            }
        }
    })
    .await
    .expect("native resume fixture terminal RPC deadline")
}
