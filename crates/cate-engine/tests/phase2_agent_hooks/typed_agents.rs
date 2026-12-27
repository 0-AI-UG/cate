use super::*;
use cate_model::AgentStatus;
use serde_json::json;

const SESSION: &str = "11111111-2222-4333-8444-555555555555";

/// The CLI a person types: it reports the hooks the test hands it, as the
/// hook commands Cate wrote would.
#[tokio::test]
#[ignore = "spawned only inside a disposable shell"]
async fn typed_claude_child() {
    if !hook_fixture_child_requested() {
        return;
    }
    let (read, write) = hook_peer().await;
    let mut peer = ActivityPeer {
        read,
        write,
        next_request: 1,
    };
    for (id, event) in ["SessionStart", "UserPromptSubmit"].into_iter().enumerate() {
        while !Path::new(&format!("report-{id}")).is_file() {
            sleep(Duration::from_millis(10)).await;
        }
        let payload = json!({"hook_event_name": event, "session_id": SESSION, "cwd": "."});
        peer.request::<api::ReportAgentHook>(&api::AgentHookReport {
            provider: Some(AgentProvider::ClaudeCode),
            payload: payload.as_object().unwrap().clone(),
        })
        .await;
        fs::write(format!("reported-{id}"), b"").unwrap();
    }
    while !Path::new("leave").is_file() {
        sleep(Duration::from_millis(10)).await;
    }
}

async fn shows(peer: &mut ActivityPeer, status: Option<AgentStatus>) {
    loop {
        let activity = peer.request::<agent::Activity>(&()).await;
        let shown = activity
            .entries
            .first()
            .map(|entry| (entry.provider, entry.status));
        if shown == status.map(|status| (AgentProvider::ClaudeCode, status)) {
            return;
        }
        sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test]
async fn a_shell_starts_with_the_hooks_of_the_agents_in_use_and_shows_the_one_typed_into_it() {
    timeout(Duration::from_secs(30), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        let home = fixture.root().join("home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir_all(workspace.join(".git/info")).unwrap();
        // A folder alone puts an agent in use; Pi is off.
        fs::create_dir(workspace.join(".opencode")).unwrap();
        fs::create_dir(&home).unwrap();
        let bridge = fixture.root().join("cate");
        script(&bridge, "exit 0");
        let typed = fixture.root().join("typed-claude");
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        choose_before_start(&config, AgentProvider::Pi, AgentHookMode::Off);
        let mut runtime = config
            .start_local_terminals_with_shell(shell(home))
            .await
            .unwrap();
        runtime
            .configure_agent_launches(BTreeMap::from(
                [AgentProvider::ClaudeCode, AgentProvider::Pi].map(|provider| {
                    let executable = fixture.root().join(provider.definition().executable);
                    script(&executable, "exit 0");
                    (
                        provider,
                        AgentLaunchProfile {
                            executable,
                            environment: BTreeMap::new(),
                            hook_bridge: Some(bridge.clone()),
                        },
                    )
                }),
            ))
            .unwrap();
        // The CLI the person types, in place of the one installed.
        script(
            &typed,
            &format!(
                "CATE_TEST_PTY_CHILD=1 '{}' --ignored --exact typed_agents::typed_claude_child",
                std::env::current_exe().unwrap().display()
            ),
        );
        let trust = runtime.trust();
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let panel = PanelId::new("typed").unwrap();
        add_terminal(runtime.document_handle(), &panel, 1, None).await;
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let (read, write) = owner_peer(&config).await;
        let mut peer = ActivityPeer {
            read,
            write,
            next_request: 1,
        };
        let session = peer.request::<terminal::Sessions>(&()).await.sessions[0]
            .id
            .clone();
        let opened = peer
            .request::<terminal::Shell>(&shell_request(session))
            .await;
        let LaunchOutcome::Started { terminal } = opened.launch.outcome else {
            panic!("no shell: {opened:?}");
        };

        // Claude Code has its CLI, OpenCode its folder; Pi is off and Codex
        // has neither.
        assert!(workspace.join(".claude/settings.local.json").is_file());
        assert!(workspace.join(".opencode/plugin/cate-hook.js").is_file());
        assert!(!workspace.join(".pi").exists());
        assert!(!workspace.join(".codex").exists());
        let excluded = fs::read_to_string(workspace.join(".git/info/exclude")).unwrap();
        assert_eq!(
            excluded,
            "/.claude/settings.local.json\n/.opencode/plugin/cate-hook.js\n"
        );
        assert!(
            peer.request::<agent::Activity>(&())
                .await
                .entries
                .is_empty()
        );

        let typing = peer
            .request::<terminal::Control>(&terminal::TerminalCommand {
                epoch: opened.launch.session.epoch.clone(),
                sequence: 1,
                terminal,
                action: terminal::TerminalAction::Input {
                    bytes: format!("cd '{}' && '{}'\r", workspace.display(), typed.display())
                        .into_bytes(),
                },
            })
            .await;
        assert!(
            matches!(typing.outcome, terminal::TerminalOutcome::Input { .. }),
            "{typing:?}"
        );
        for (id, status) in [AgentStatus::Idle, AgentStatus::Running]
            .into_iter()
            .enumerate()
        {
            fs::write(workspace.join(format!("report-{id}")), b"").unwrap();
            wait_for_file(&workspace.join(format!("reported-{id}"))).await;
            shows(&mut peer, Some(status)).await;
        }
        fs::write(workspace.join("leave"), b"").unwrap();
        shows(&mut peer, None).await;

        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .expect("disposable typed agent did not finish");
}
