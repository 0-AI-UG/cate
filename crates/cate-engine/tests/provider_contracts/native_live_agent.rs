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
#[ignore = "fixture producer for the signed live-agent probes"]
fn prepare_native_desktop_live_agent_fixture() {
    let (root, workspace) = paths();
    let bridge = PathBuf::from(std::env::var_os("CATE_TEST_CLI").unwrap());
    let mut profile =
        super::resume::prepare_codex_fixture(&root.join("native-codex"), &workspace, &bridge);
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
            .insert("CATE_PROVIDER_EXPECT_LIVE_INPUT".into(), "m".into());
    }
    let report = PathBuf::from(std::env::var_os("CATE_TEST_DESKTOP_FIXTURE_REPORT").unwrap());
    assert!(report.is_absolute() && report.is_dir());
    // Hold the turn open until the native probe has observed it.
    if std::env::var_os("CATE_NATIVE_FIXTURE_RELATION_CONTEXT_CHIP").is_none() {
        let transcript = &profile.environment["CATE_PROVIDER_TRANSCRIPT"];
        let provider = root.join("native-codex");
        for (name, event) in [
            (
                "live-prompt.json",
                serde_json::json!({"hook_event_name":"UserPromptSubmit","prompt":"Run the tests"}),
            ),
            (
                "live-tool.json",
                serde_json::json!({"hook_event_name":"PostToolUse","tool_name":"shell",
                                  "tool_use_id":"call-1","tool_input":{"command":["cargo","test"]}}),
            ),
            (
                "live-stop.json",
                serde_json::json!({"hook_event_name":"Stop"}),
            ),
        ] {
            let mut payload = serde_json::json!({
                "session_id": "fixture-session", "transcript_path": transcript,
            });
            payload
                .as_object_mut()
                .unwrap()
                .extend(event.as_object().unwrap().clone());
            fs::write(provider.join(name), serde_json::to_vec(&payload).unwrap()).unwrap();
        }
    }
    profile.environment.insert(
        "CATE_PROVIDER_LIVE_SIGNALS".into(),
        report.to_str().unwrap().to_owned(),
    );
    let profile = serde_json::json!({ "codex": {
        "executable": profile.executable,
        "environment": profile.environment,
        "hook_bridge": profile.hook_bridge,
    }});
    fs::write(
        root.join("live-agent-profiles.json"),
        serde_json::to_vec(&profile).unwrap(),
    )
    .unwrap();
}

#[test]
#[ignore = "start the live Codex fixture process against the signed probe engine"]
fn start_native_desktop_live_agent() {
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
            assert_eq!(receipt.session, request.terminal.session);
            assert_eq!(receipt.operation, request.terminal.operation);
            let terminal_rpc::LaunchOutcome::Started { terminal } = receipt.outcome else {
                panic!("the live fixture launch was refused: {receipt:?}");
            };
            let provider = root.join("native-codex");
            wait_file(&provider.join("ready")).await;
            let catalog = terminal_call::<terminal_rpc::Sessions>(&mut peer, &()).await;
            assert!(
                catalog.sessions.iter().any(|entry| {
                    entry.id == receipt.session
                        && entry.terminal == Some(terminal)
                        && entry.state == terminal_rpc::SessionState::Running
                }),
                "the fixture agent did not stay live in the expected panel"
            );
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
                reply => panic!("native live agent fixture RPC rejected: {reply:?}"),
            }
        }
    })
    .await
    .expect("native live agent fixture terminal RPC deadline")
}
