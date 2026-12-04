use super::*;
use cate_model::AgentStatus;

#[tokio::test]
#[ignore = "spawned only inside a disposable foreground Codex fixture"]
async fn foreground_codex_fixture() {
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
        let input = b"./codex --ignored --exact activity_admission::foreground_codex_fixture\n";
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
