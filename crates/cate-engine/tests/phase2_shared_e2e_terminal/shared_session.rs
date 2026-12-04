use super::*;
use cate_desktop::LocalReconnectProgress;

#[tokio::test]
#[ignore = "gap: shared-session-offline-peer-pty-replacement"]
async fn an_offline_peer_rejoins_the_new_pty_after_the_other_peer_restarts_it() {
    let mut fixture = SharedTerminal::start().await;
    let previous = fixture.terminal;
    type_command(&mut fixture.b, fixture.b_screen, "echo retired-$((17+25))");
    wait_screen(&mut fixture.b, fixture.b_screen, "retired-42").await;
    fixture.b.stop();
    assert!(matches!(fixture.b.state(), ReconnectState::Stopped));
    assert!(matches!(
        stop_shell(&mut fixture.a, &fixture.session, 1, true).await,
        terminal::StopOutcome::Stopped { terminal, .. } if terminal == previous
    ));
    let ended = await_session(&mut fixture.a, &terminal_panel(), |entry| {
        entry.state == terminal::SessionState::Exited && entry.terminal == Some(previous)
    })
    .await;
    assert_eq!(ended.id, fixture.session);
    let request = fixture
        .a
        .launch_terminal_shell(shell_request(&fixture.session, 2));
    let (fresh, diagnostic) = match request {
        Ok(action) => {
            let result = action_result(&mut fixture.a, action).await.result;
            match result {
                Ok(SessionActionOutcome::Shell {
                    outcome: terminal::LaunchOutcome::Started { terminal },
                    ..
                }) => (Some(terminal), String::new()),
                other => (None, format!("{other:?}")),
            }
        }
        Err(reason) => (None, format!("{reason:?}")),
    };
    fixture.b.retry().unwrap();
    timeout(WAIT, async {
        while !fixture.b.session().workspace_ready()
            || !matches!(fixture.b.state(), ReconnectState::Live { .. })
        {
            fixture.b.step().await.unwrap();
        }
    })
    .await
    .expect("offline peer did not reconnect before observing terminal sessions");
    let resumed = await_session(&mut fixture.b, &terminal_panel(), |entry| {
        entry.terminal == Some(fresh.unwrap_or(previous))
            && entry.state
                == if fresh.is_some() {
                    terminal::SessionState::Running
                } else {
                    terminal::SessionState::Exited
                }
    })
    .await;
    if let Some(terminal) = fresh {
        assert_ne!(terminal, previous);
        let screen = fixture.b.open_screen(terminal).unwrap();
        let cursor = wait_screen(&mut fixture.b, screen, PROMPT.trim_end()).await;
        assert_eq!(cursor.terminal, terminal);
        let resumed = fixture.b.session().screens().frame(screen).unwrap();
        assert!(!frame_text(resumed).contains("retired-42"));
    } else {
        assert_eq!(resumed.id, fixture.session);
    }
    fixture.finish().await;
    assert!(
        fresh.is_some(),
        "the reconnecting peer could see only the retired PTY: {diagnostic}"
    );
}

#[tokio::test]
async fn two_native_peers_reconnect_after_boot_and_share_the_explicitly_relaunched_terminal() {
    let SharedTerminal {
        fixture,
        workspace,
        stop,
        server,
        mut a,
        mut b,
        a_screen,
        b_screen,
        ..
    } = SharedTerminal::start().await;
    type_command(&mut b, b_screen, "echo before-boot-$((42+15))");
    wait_screen(&mut b, b_screen, "before-boot-57").await;
    let before = confirmed(&b).clone();
    a.close_screen(a_screen);
    b.close_screen(b_screen);
    stop.send(()).unwrap();
    timeout(WAIT, server).await.unwrap().unwrap();
    async fn observe_early_attempt(client: &mut LocalReconnectSession) {
        timeout(WAIT, async {
            while client.step().await.unwrap() != LocalReconnectProgress::ConnectionFailed {}
            client.retry().unwrap();
            while client.step().await.unwrap() != LocalReconnectProgress::ConnectionFailed {}
        })
        .await
        .expect("client did not retry while the runtime was absent");
    }
    tokio::join!(observe_early_attempt(&mut a), observe_early_attempt(&mut b));

    let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
    let runtime = config
        .start_local_terminals_with_shell(private_shell_profile(fixture.root().join("shell-home")))
        .await
        .unwrap();
    let (stop, stopped) = oneshot::channel();
    let server = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));
    async fn recovered(client: &mut LocalReconnectSession, before: &DocumentSnapshot) {
        timeout(WAIT, async {
            loop {
                if matches!(client.state(), ReconnectState::Live { .. })
                    && confirmed(client).epoch != before.epoch
                    && confirmed(client).durable_through == before.sequence
                {
                    break;
                }
                client.step().await.unwrap();
            }
        })
        .await
        .expect("client did not negotiate the new runtime's durable workspace");
    }
    tokio::join!(recovered(&mut a, &before), recovered(&mut b, &before));
    assert_ne!(confirmed(&a).epoch, before.epoch);
    assert_eq!(confirmed(&a), confirmed(&b));
    assert_eq!(confirmed(&a).document, before.document);
    let panel = terminal_panel();
    let (restored, peer) = tokio::join!(
        await_session(&mut a, &panel, |entry| entry.state
            == terminal::SessionState::Idle),
        await_session(&mut b, &panel, |entry| entry.state
            == terminal::SessionState::Idle)
    );
    assert_eq!(restored, peer);
    assert_eq!(restored.terminal, None);

    let fresh = launched(launch_shell(&mut a, &restored.id, 1).await);
    let view_a = a.open_screen(fresh).unwrap();
    let peer = await_session(&mut b, &terminal_panel(), |entry| {
        entry.terminal == Some(fresh) && entry.state == terminal::SessionState::Running
    })
    .await;
    assert_eq!(peer.id, restored.id);
    let active_epoch = confirmed(&b).epoch.clone();
    await_terminal(&mut b, fresh, |entry| {
        entry.cursor.epoch == active_epoch && entry.exit.is_none() && !entry.blocked
    })
    .await;
    let view_b = b.open_screen(fresh).unwrap();
    let active = wait_screen(&mut b, view_b, PROMPT.trim_end()).await;
    assert_eq!(active.epoch, confirmed(&b).epoch);
    type_command(&mut b, view_b, "echo after-boot-$((61+12))");
    let (cursor_a, cursor_b) = tokio::join!(
        wait_screen(&mut a, view_a, "after-boot-73"),
        wait_screen(&mut b, view_b, "after-boot-73"),
    );
    assert_eq!(cursor_a.terminal, cursor_b.terminal);
    assert_eq!(cursor_a.epoch, confirmed(&a).epoch);
    for (client, view) in [(&a, view_a), (&b, view_b)] {
        assert!(
            !frame_text(client.session().screens().frame(view).unwrap()).contains("before-boot-57")
        );
    }
    drop((a, b));
    stop.send(()).unwrap();
    timeout(WAIT, server).await.unwrap().unwrap().unwrap();
}
