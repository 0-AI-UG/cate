use super::*;
use cate_model::AgentStatus;

#[tokio::test]
#[ignore = "spawned only inside a disposable foreground Codex fixture"]
async fn foreground_codex_fixture() {
    if !hook_fixture_child_requested() {
        return;
    }
    fs::write("provider-command-entered", b"").unwrap();
    timeout(
        Duration::from_secs(20),
        wait_for_file(Path::new("retire-provider-command")),
    )
    .await
    .unwrap();
}

#[tokio::test]
#[ignore = "gap: a-native-agent-started-in-an-interactive-shell-is-not-classified"]
async fn a_manually_started_foreground_codex_is_reported_as_open_before_any_hook() {
    timeout(Duration::from_secs(14), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        let home = fixture.root().join("home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        // A private foreground process named like the provider, with no hooks.
        fs::copy(std::env::current_exe().unwrap(), workspace.join("codex")).unwrap();
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let mut profile = shell(home);
        profile.preferred.as_mut().unwrap().args.push("-i".into());
        let runtime = config.start_local_terminals_with_shell(profile).await.unwrap();
        let trust = runtime.trust();
        trust
            .change(TrustChange { expected: trust.current().cursor, trusted: true })
            .await
            .unwrap();
        let panel_id = PanelId::new("foreground-codex").unwrap();
        add_terminal(runtime.document_handle(), &panel_id, 1, None).await;
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let (read, write) = owner_peer(&config).await;
        let mut peer = ActivityPeer { read, write, next_request: 1 };
        let session = peer.request::<terminal::Sessions>(&()).await.sessions.remove(0).id;
        assert_eq!(session.panel, panel_id);
        let launched = peer.request::<terminal::Shell>(&shell_request(session.clone())).await;
        let terminal::LaunchOutcome::Started { terminal } = launched.launch.outcome else {
            panic!("interactive shell did not start: {launched:?}");
        };
        assert!(peer.request::<agent::Activity>(&()).await.entries.is_empty());
        let input = b"CATE_TEST_PTY_CHILD=1 ./codex --ignored --exact activity_admission::foreground_codex_fixture\n";
        let receipt = peer.request::<terminal::Control>(&terminal::TerminalCommand {
            epoch: session.epoch.clone(),
            sequence: 1,
            terminal,
            action: terminal::TerminalAction::Input { bytes: input.to_vec() },
        }).await;
        assert_eq!(receipt.outcome, terminal::TerminalOutcome::Input { accepted: input.len().try_into().unwrap() });
        timeout(Duration::from_secs(4), wait_for_file(&workspace.join("provider-command-entered")))
            .await
            .expect("interactive shell did not run the fixture command");
        let mut names = std::collections::BTreeSet::new();
        let foreground = timeout(Duration::from_secs(7), async {
            loop {
                let catalog = peer.request::<terminal::List>(&()).await;
                let pane = catalog.terminals.iter().find(|row| row.cursor.terminal == terminal).unwrap();
                let name = pane.foreground.as_ref().and_then(|job| job.name.as_deref());
                names.insert(name.map(str::to_owned));
                if name == Some("codex") {
                    break;
                }
                sleep(Duration::from_millis(50)).await;
            }
        }).await;
        assert!(foreground.is_ok(), "native PTY did not observe foreground Codex: {names:?}");
        let observed = peer.request::<agent::Activity>(&()).await;
        fs::write(workspace.join("retire-provider-command"), b"").unwrap();
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
        assert!(
            observed.entries.iter().any(|entry| {
                entry.session == session && entry.terminal == terminal &&
                    entry.provider == AgentProvider::Codex && entry.status == AgentStatus::Unknown
            }),
            "native PTY recognized the foreground Codex process, but did not expose a live agent before hooks: {observed:?}"
        );
    }).await.expect("isolated foreground-provider observation did not finish");
}

#[tokio::test]
#[ignore = "spawned only inside a disposable native activity admission PTY"]
async fn post_session_and_turn_start_for_activity_admission() {
    if !hook_fixture_child_requested() {
        return;
    }
    timeout(Duration::from_secs(8), async {
        let admitted = std::env::var("CATE_FIXTURE_AGENT_ADMITTED").unwrap() == "1";
        if admitted {
            wait_for_file(Path::new("allow-owned-hooks")).await;
        }
        let (mut read, mut write) = hook_peer().await;
        for (index, event) in ["SessionStart", "UserPromptSubmit"].into_iter().enumerate() {
            let payload = serde_json::json!({
                "hook_event_name": event,
                "session_id": "11111111-2222-4333-8444-555555555555",
                "turn_id": "fixture-turn",
                "cwd": std::env::current_dir().unwrap(),
            });
            let reply = rpc_reply::<api::ReportAgentHook>(
                &mut read,
                &mut write,
                index as u64 + 1,
                &api::AgentHookReport {
                    provider: None,
                    payload: payload.as_object().unwrap().clone(),
                },
            )
            .await;
            if admitted {
                assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
            } else {
                assert!(
                    matches!(reply, Reply::Error(error) if error.code == RpcErrorCode::Unauthorized)
                );
            }
        }
        fs::write(
            if admitted {
                "owned-hooks-accepted"
            } else {
                "early-hooks-refused"
            },
            b"",
        )
        .unwrap();
        wait_for_file(Path::new("retire-admission-fixtures")).await;
    })
    .await
    .expect("disposable hook admission child did not finish");
}

#[tokio::test]
async fn session_and_turn_hooks_publish_running_only_for_an_admitted_native_agent() {
    const CHILD: &str = "activity_admission::post_session_and_turn_start_for_activity_admission";

    timeout(Duration::from_secs(15), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        let home = fixture.root().join("home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        let executable = fixture
            .root()
            .join(AgentProvider::ClaudeCode.definition().executable);
        script(
            &executable,
            &format!("CATE_TEST_PTY_CHILD=1 exec \"$CATE_AGENT_FIXTURE\" --ignored --exact {CHILD} --nocapture"),
        );
        let harness = std::env::current_exe().unwrap();
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let mut runtime = config
            .start_local_terminals_with_shell(shell(home))
            .await
            .unwrap();
        runtime
            .configure_agent_launches(BTreeMap::from([(
                AgentProvider::ClaudeCode,
                AgentLaunchProfile {
                    executable,
                    environment: BTreeMap::from([
                        (
                            "CATE_AGENT_FIXTURE".into(),
                            harness.to_str().unwrap().into(),
                        ),
                        ("CATE_FIXTURE_AGENT_ADMITTED".into(), "1".into()),
                    ]),
                    hook_bridge: None,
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
        let unowned = PanelId::new("ordinary-command").unwrap();
        let owned = PanelId::new("registered-claude").unwrap();
        add_terminal(runtime.document_handle(), &unowned, 1, None).await;
        add_terminal(runtime.document_handle(), &owned, 2, None).await;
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

        let session = peer
            .request::<terminal::Sessions>(&())
            .await
            .sessions
            .into_iter()
            .find(|row| row.id.panel == unowned)
            .unwrap()
            .id;
        let options = shell_request(session.clone());
        let ordinary = peer
            .request::<terminal::Launch>(&terminal::LaunchRequest {
                session,
                operation: 1,
                program: FilePath::Utf8(harness.to_str().unwrap().into()),
                args: ["--ignored", "--exact", CHILD, "--nocapture"]
                    .map(str::to_owned)
                    .to_vec(),
                environment: BTreeMap::from([
                    ("CATE_TEST_PTY_CHILD".into(), "1".into()),
                    ("CATE_FIXTURE_AGENT_ADMITTED".into(), "0".into()),
                ]),
                size: options.size,
                history_lines: options.history_lines,
                palette: options.palette,
            })
            .await;
        assert!(matches!(ordinary.outcome, LaunchOutcome::Started { .. }));
        let empty = peer.request::<agent::Activity>(&()).await;
        assert!(empty.entries.is_empty());
        wait_for_file(&workspace.join("early-hooks-refused")).await;
        assert_eq!(peer.request::<agent::Activity>(&()).await, empty);

        let target = launch_terminal(
            &mut peer.read,
            &mut peer.write,
            peer.next_request,
            &owned,
            AgentProvider::ClaudeCode,
        )
        .await;
        peer.next_request += 2;
        let before_hook = peer.request::<agent::Activity>(&()).await;
        let [entry] = before_hook.entries.as_slice() else {
            panic!("only the registered native agent should be published");
        };
        assert_eq!(entry.session, target.session);
        assert_eq!(entry.status, AgentStatus::Unknown);
        fs::write(workspace.join("allow-owned-hooks"), b"").unwrap();
        wait_for_file(&workspace.join("owned-hooks-accepted")).await;
        let after_hook = peer.request::<agent::Activity>(&()).await;
        let [entry] = after_hook.entries.as_slice() else {
            panic!("only the admitted native status should change");
        };
        assert_eq!(entry.session, target.session);
        assert_eq!(entry.terminal, target.terminal);
        assert_eq!(entry.status, AgentStatus::Running);

        fs::write(workspace.join("retire-admission-fixtures"), b"").unwrap();
        drop((trust, peer));
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .expect("disposable native activity admission fixture timed out");
}
