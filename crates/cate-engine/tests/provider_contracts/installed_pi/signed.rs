use super::*;
use cate_protocol::runtime_rpc::{KeepAwake, LifetimePolicy, PowerSnapshot, PowerStatus};

async fn wait_automatic_power(peer: &mut Peer, automatic: bool) -> PowerSnapshot {
    timeout(Duration::from_secs(8), async {
        loop {
            let snapshot = peer.call::<PowerStatus>(&()).await;
            assert!(snapshot.supported);
            assert_eq!(snapshot.mode, KeepAwake::Off);
            if snapshot.automatic == automatic {
                return snapshot;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("automatic power state did not reach {automatic}"))
}

async fn wait_marker(root: &Path, name: &str) {
    timeout(Duration::from_secs(55), async {
        while !root.join(name).is_file() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("missing Pi fixture marker: {name}"));
}

async fn wait_session(
    peer: &mut Peer,
    matches: impl Fn(&terminal_rpc::SessionInfo) -> bool,
) -> terminal_rpc::SessionInfo {
    timeout(Duration::from_secs(24), async {
        loop {
            match reply::<terminal_rpc::Sessions>(peer, &()).await {
                Reply::Ok(value) => {
                    let catalog = terminal_rpc::Sessions::decode_output(value).unwrap();
                    if let Some(session) = catalog.sessions.into_iter().find(|session| {
                        session.id.panel.as_str() == "fixture-terminal" && matches(session)
                    }) {
                        return session;
                    }
                }
                Reply::Error(error) if error.code == RpcErrorCode::ResourceExhausted => {}
                other => panic!("could not read signed Pi terminal: {other:?}"),
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("signed Pi terminal did not reach the expected state")
}

#[tokio::test]
#[ignore = "pinned provider fixture and loopback service for the signed macOS Resume Agent probe"]
async fn drive_signed_pi_resume() {
    let root = path_input("CATE_TEST_DESKTOP_FIXTURE_ROOT");
    let report = path_input("CATE_TEST_DESKTOP_FIXTURE_REPORT");
    let workspace = root.join("Canvas Fixture").canonicalize().unwrap();
    assert_eq!(workspace.parent(), Some(root.as_path()));
    let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
    let model = model::ModelFixture::bind().await;
    let profile = prepare_profile(&root, &workspace, &config.runtime.socket(), &model).await;
    let profile = serde_json::json!({ "pi": {
        "executable": profile.executable, "environment": profile.environment,
        "hook_bridge": profile.hook_bridge,
    }});
    let pending = root.join("pi-profile-pending.json");
    fs::write(&pending, serde_json::to_vec(&profile).unwrap()).unwrap();
    fs::rename(pending, root.join("resume-agent-profiles.json")).unwrap();

    timeout(Duration::from_secs(110), async {
        wait_marker(&root, "pi-source-request").await;
        let mut peer = Peer::open(&config).await;
        let initial = wait_session(&mut peer, |_| true).await;
        let provider = AgentProvider::Pi;
        let mut launch = launch(provider, initial.id.clone());
        launch.prompt = None;
        let launched = peer.call::<terminal_rpc::LaunchAgent>(&launch).await;
        let terminal_rpc::LaunchOutcome::Started { terminal } = launched.outcome else {
            panic!("signed Pi source launch failed: {launched:?}");
        };
        let started = agent_rpc::ActivityEntry {
            session: initial.id.clone(),
            terminal,
            provider,
            status: AgentStatus::Idle,
        };
        activity(&mut peer, &started).await;
        let session = verify_model_turn(
            &mut peer,
            &initial.id.epoch,
            &started,
            &model,
            &model::FIRST,
        )
        .await;
        terminal_input(&mut peer, initial.id.epoch.clone(), terminal, 2, "/quit").await;
        wait_session(&mut peer, |entry| {
            entry.state == terminal_rpc::SessionState::Exited && entry.can_resume_agent
        })
        .await;
        drop(peer);
        fs::write(root.join("pi-source-exited"), []).unwrap();

        wait_marker(&root, "pi-restart-request").await;
        let mut peer = Peer::open(&config).await;
        let recovered = wait_session(&mut peer, |entry| {
            entry.state == terminal_rpc::SessionState::Exited && entry.can_resume_agent
        })
        .await;
        assert_ne!(recovered.id.epoch, initial.id.epoch);
        assert_eq!(recovered.id.panel, initial.id.panel);
        fs::write(root.join("pi-awaiting-action"), []).unwrap();
        // Only the signed app can request ResumeAgent here. The driver reads
        // terminal state and submits the model prompt after the new PTY exists.
        let resumed = wait_session(&mut peer, |entry| {
            entry.state == terminal_rpc::SessionState::Running
                && entry.terminal != recovered.terminal
        })
        .await;
        let started = agent_rpc::ActivityEntry {
            session: resumed.id.clone(),
            terminal: resumed.terminal.unwrap(),
            provider,
            status: AgentStatus::Idle,
        };
        activity(&mut peer, &started).await;
        let lifetime = peer.call::<LifetimePolicy>(&()).await;
        assert_eq!(lifetime.epoch, resumed.id.epoch);
        assert!(
            !lifetime.always_available && !lifetime.activity.clients && !lifetime.activity.commands
        );
        let initial_power = wait_automatic_power(&mut peer, false).await;
        let response = begin_model_turn(
            &mut peer,
            &resumed.id.epoch,
            &started,
            &model,
            &model::RESUMED,
        )
        .await;
        let running_power = wait_automatic_power(&mut peer, true).await;
        wait_marker(&report, "pi-release-model-response").await;
        model::reply(response, &model::RESUMED).await;
        activity(&mut peer, &started).await;
        let idle_power = wait_automatic_power(&mut peer, false).await;
        assert_eq!(initial_power.epoch, resumed.id.epoch);
        assert_eq!(initial_power, idle_power);
        assert_eq!(
            running_power,
            PowerSnapshot {
                automatic: true,
                ..initial_power
            }
        );
        let live = wait_session(&mut peer, |entry| entry.terminal == resumed.terminal).await;
        assert_eq!(live.state, terminal_rpc::SessionState::Running);
        let continued = verify_transcript(&mut peer, &started, &model::RESUMED).await;
        assert_eq!(continued, session);
        let proof = serde_json::json!({
            "fresh_epoch": true, "same_provider_session": true, "replacement_pty": true,
            "ordered_request_context": true, "retained_messages": 4,
            "automatic_power_during_turn": true, "automatic_power_cleared_while_pty_live": true,
        });
        let pending = root.join("pi-proof-pending.json");
        fs::write(&pending, serde_json::to_vec(&proof).unwrap()).unwrap();
        fs::rename(pending, root.join("pi-resume-proof.json")).unwrap();
        println!("signed desktop resumed the pinned Pi session with its prior model context");
    })
    .await
    .expect("signed Pi resume fixture deadline");
}
