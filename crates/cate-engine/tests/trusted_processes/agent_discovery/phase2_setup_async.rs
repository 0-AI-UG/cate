use super::*;
use crate::screen_offer;
use cate_protocol::screen_rpc as screen;

#[test]
fn a_second_setup_client_reprobes_after_private_provider_discovery_changes() {
    run(async {
        observe_discovery_change_during_inspection().await;
    });
}

#[test]
#[ignore = "gap: native-agent-setup-invalidated-inspection"]
fn an_in_flight_setup_inspection_drops_a_snapshot_invalidated_by_another_client() {
    run(async {
        let pending_reply = observe_discovery_change_during_inspection().await;
        assert_eq!(
            pending_reply.installation,
            terminal::AgentInstallation::Missing,
            "the earlier native setup inspection published an installed provider after another client refreshed its removal"
        );
    });
}

async fn observe_discovery_change_during_inspection() -> terminal::AgentSetup {
    let (fixture, config) = config();
    let root = fixture.root();
    let (bin, profile) = isolated_setup_shell(root);
    let executable = bin.join("codex");
    fake_cli(
        &executable,
        r#"
case "$*" in
    '--version') printf 'codex 0.155.0\n' ;;
    'login status')
        : "${FIXTURE_SETUP_ROOT:?}"
        printf 'true\n' > "$FIXTURE_SETUP_ROOT/status-started"
        while [ ! -f "$FIXTURE_SETUP_ROOT/release-status" ]; do /bin/sleep 0.02; done
        printf 'Logged in using ChatGPT\n' ;;
    *) exit 30 ;;
esac
"#,
    );
    let mut runtime = config
        .start_local_terminals_with_shell(profile)
        .await
        .unwrap();
    runtime.enable_agent_discovery(None).unwrap();
    grant(&runtime.trust()).await;
    let (shutdown, stopped) = tokio::sync::oneshot::channel();
    let serving = tokio::spawn(runtime.serve(async {
        let _ = stopped.await;
    }));
    let mut first = ScreenPeer::open(&config, Some(40), false).await;
    let mut second = ScreenPeer::open(&config, Some(41), false).await;
    assert_eq!(providers(&mut first).await, [AgentProvider::Codex]);

    let pending = first
        .send::<ComputerAgentsState>(&computer_query(false))
        .await;
    assert_eq!(
        timeout(Duration::from_secs(3), ready(&root.join("status-started")))
            .await
            .unwrap(),
        true
    );
    fs::rename(&executable, root.join("removed-fixture-provider")).unwrap();
    assert!(providers(&mut second).await.is_empty());
    fs::write(root.join("release-status"), b"").unwrap();
    let earlier = timeout(Duration::from_secs(3), first.receive(pending))
        .await
        .unwrap();
    let earlier = codex_setup(earlier);

    let later = codex_setup(
        second
            .call::<ComputerAgentsState>(&computer_query(true))
            .await,
    );
    assert_eq!(later.installation, terminal::AgentInstallation::Missing);
    assert_eq!(later.sign_in, terminal::AgentSignIn::Unknown);
    drop((first, second));
    shutdown.send(()).unwrap();
    serving.await.unwrap().unwrap();
    earlier
}

fn codex_setup(reply: Reply) -> terminal::AgentSetup {
    let Reply::Ok(value) = reply else {
        panic!("expected a native setup inspection reply: {reply:?}");
    };
    computer_setups(value)
        .into_iter()
        .find(|row| row.provider == AgentProvider::Codex)
        .unwrap()
}

#[test]
fn native_setup_exit_completes_an_in_flight_screen_observation() {
    run(async {
        let (fixture, config) = config();
        let root = fixture.root();
        let (bin, profile) = isolated_setup_shell(root);
        fake_cli(
            &bin.join("codex"),
            r#"
test "$*" = 'login --device-auth' || exit 32
test -t 0 && test -t 1 && test -t 2 || exit 33
printf 'true\n' > "$FIXTURE_SETUP_ROOT/setup-running"
while [ ! -f "$FIXTURE_SETUP_ROOT/finish-setup" ]; do /bin/sleep 0.02; done
exit 0
"#,
        );
        let mut runtime = config
            .start_local_terminals_with_shell(profile)
            .await
            .unwrap();
        runtime.enable_agent_discovery(None).unwrap();
        grant(&runtime.trust()).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut owner = ScreenPeer::open(&config, Some(42), false).await;
        let mut observer = ScreenPeer::open(&config, Some(43), false).await;
        create_caller_panels(&mut owner, &epoch, &["setup-login-observed"]).await;
        let session = session_catalog(&mut owner).await.sessions.remove(0).id;
        let launch = terminal::AgentLaunchRequest {
            provider: AgentProvider::Codex,
            setup: Some(terminal::AgentSetupAction::SignIn),
            prompt: None,
            terminal: terminal::ShellLaunchRequest {
                session: session.clone(),
                operation: 1,
                size: cate_protocol::terminal_screen::Size {
                    rows: 24,
                    cols: 80,
                    pixel_width: 0,
                    pixel_height: 0,
                },
                history_lines: 0,
                palette: terminal_options().palette,
            },
        };
        let receipt = caller_terminal::<terminal::LaunchAgent>(&mut owner, &launch).await;
        let Reply::Ok(value) = receipt else {
            panic!("could not launch private setup: {receipt:?}");
        };
        let result = terminal::LaunchAgent::decode_output(value).unwrap();
        let terminal::LaunchOutcome::Started { terminal } = result.outcome else {
            panic!("setup terminal did not start: {result:?}");
        };
        assert_eq!(result.session, session);
        assert_eq!(
            timeout(Duration::from_secs(3), ready(&root.join("setup-running")))
                .await
                .unwrap(),
            true
        );

        let mut screen = screen::ScreenNext {
            viewer: 1,
            told: Default::default(),
            measured_at: None,
            view: 1,
            terminal,
            history_offset: 0,
            after: None,
            hidden: false,
            vt: None,
        };
        let (cursor, _, initial_exit) = screen_offer(observer.update(&screen).await);
        assert!(initial_exit.is_none());
        screen.after = Some(cursor);
        let observation = observer.send::<screen::Next>(&screen).await;
        let reply = {
            let pending = observer.receive(observation);
            tokio::pin!(pending);
            tokio::select! {
                before = &mut pending => panic!("setup screen changed before the fixture release: {before:?}"),
                _ = tokio::time::sleep(Duration::from_millis(100)) => {}
            }
            fs::write(root.join("finish-setup"), b"").unwrap();
            timeout(Duration::from_secs(3), pending)
                .await
                .expect("the in-flight setup screen did not publish exit")
        };
        let Reply::Ok(value) = reply else {
            panic!("setup completion screen was rejected: {reply:?}");
        };
        let (cursor, _, exit) = screen_offer(screen::Next::decode_output(value).unwrap());
        assert_eq!(cursor.terminal, terminal);
        assert_eq!(
            exit,
            Some(screen::ScreenExit {
                code: Some(0),
                signal: None
            })
        );
        drop((owner, observer));
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}
