use super::*;
use cate_client::ScreenViewState;
use cate_protocol::{file_rpc::FilePath, screen_rpc::ScreenExit};

async fn wait_for_exit(
    client: &mut LocalReconnectSession,
    view: ScreenViewId,
) -> (ScreenExit, Cursor) {
    timeout(WAIT, async {
        loop {
            let screens = client.session().screens();
            if let Some(exit) = screens.exit(view) {
                assert_eq!(screens.state(view), Some(ScreenViewState::Ended));
                let cursor = screens.frame(view).unwrap().cursor.clone();
                return (exit, cursor);
            }
            client.step().await.unwrap();
        }
    })
    .await
    .expect("exact screen owner did not receive its terminal exit")
}

#[tokio::test]
async fn closing_a_terminal_retires_each_live_screen_feed_after_the_same_final_exit() {
    let mut fixture = SharedTerminal::start().await;
    assert_eq!(fixture.screen_feeds.usage().viewers, 2);
    raw_input(
        &mut fixture.a,
        fixture.terminal,
        b"echo final-screen-$((20+3))\r",
    )
    .await;
    wait_screen(&mut fixture.b, fixture.b_screen, "final-screen-23").await;
    let closed = stop_shell(&mut fixture.a, &fixture.session, 1, true).await;
    let terminal::StopOutcome::Stopped { terminal, exit } = closed else {
        panic!("no native close receipt: {closed:?}");
    };
    assert_eq!(terminal, fixture.terminal);
    assert!(exit.valid());

    let (a, b) = tokio::join!(
        wait_for_exit(&mut fixture.a, fixture.a_screen),
        wait_for_exit(&mut fixture.b, fixture.b_screen),
    );
    assert_eq!(a, b);
    assert_eq!(a.0, exit);
    assert_eq!(a.1.terminal, fixture.terminal);
    timeout(WAIT, async {
        while fixture.screen_feeds.usage().viewers != 0 {
            tokio::select! {
                progress = fixture.a.step() => { progress.unwrap(); }
                progress = fixture.b.step() => { progress.unwrap(); }
                _ = sleep(Duration::from_millis(10)) => {}
            }
        }
    })
    .await
    .expect("ended native screen feed should release its runtime lease");

    for (client, view) in [
        (&mut fixture.a, fixture.a_screen),
        (&mut fixture.b, fixture.b_screen),
    ] {
        let catalog =
            await_terminal(client, fixture.terminal, |entry| entry.exit == Some(exit)).await;
        assert_eq!(catalog.exit, Some(exit));
        let screens = client.session().screens();
        let final_frame = screens.frame(view).unwrap();
        assert_eq!(final_frame.cursor, a.1);
        assert!(frame_text(final_frame).contains("final-screen-23"));
        assert_eq!(screens.state(view), Some(ScreenViewState::Ended));
    }
    fixture.finish().await;
}

#[tokio::test]
async fn existing_terminal_paths_resolve_consistently_from_two_real_history_offsets() {
    let mut fixture = SharedTerminal::start().await;
    fs::create_dir(fixture.workspace.join("src")).unwrap();
    fs::write(fixture.workspace.join("src/a.ts"), b"// isolated target").unwrap();
    let command = b"i=0; while [ \"$i\" -lt 33 ]; do echo history-$i; i=$((i+1)); done; printf 'link-row %s and %s\\n' 'src/a.ts:2' 'src/b.ts'; printf 'tail-%s\\n' 0 1 2 3 4 5; echo done-$((20+3))\r";
    raw_input(&mut fixture.a, fixture.terminal, command).await;
    let live = wait_screen(&mut fixture.a, fixture.a_screen, "done-23").await;
    let history_view = fixture.b.open_screen_at(fixture.terminal, 3).unwrap();
    let line = "link-row src/a.ts:2 and src/b.ts";
    let history = wait_screen(&mut fixture.b, history_view, line).await;
    assert_eq!(live.terminal, history.terminal);
    assert_ne!(live.viewport, history.viewport);
    assert!(
        frame_text(
            fixture
                .a
                .session()
                .screens()
                .frame(fixture.a_screen)
                .unwrap()
        )
        .contains(line)
    );
    for peer in [&mut fixture.a, &mut fixture.b] {
        let mut request = terminal::TerminalLinkRequest {
            epoch: live.epoch.clone(),
            terminal: fixture.terminal,
            path: "src/a.ts".into(),
        };
        let file = peer.resolve_terminal_link(&request).await.unwrap();
        assert!(file.matches(&request));
        assert_eq!(file.file, Some(FilePath::Utf8("src/a.ts".into())));
        assert!(file.checkout.is_none());
        request.path = "src/b.ts".into();
        let missing = peer.resolve_terminal_link(&request).await.unwrap();
        assert!(missing.matches(&request));
        assert_eq!(missing.file, None);
    }
    fixture.finish().await;
}

#[tokio::test]
async fn a_stalled_viewer_cannot_pause_the_live_pty_or_another_viewer() {
    let mut fixture = SharedTerminal::start().await;
    let stale = fixture
        .b
        .session()
        .screens()
        .frame(fixture.b_screen)
        .unwrap()
        .cursor
        .clone();
    assert_eq!(fixture.screen_feeds.usage().viewers, 2);

    let input = b"i=0; while [ \"$i\" -lt 240 ]; do echo live-byte-$i; i=$((i+1)); done; echo fast-done-$((721+2))\r";
    raw_input(&mut fixture.a, fixture.terminal, input).await;
    let first = wait_screen(&mut fixture.a, fixture.a_screen, "fast-done-723").await;
    assert!(first.revision > stale.revision);
    assert_eq!(
        fixture
            .b
            .session()
            .screens()
            .frame(fixture.b_screen)
            .unwrap()
            .cursor,
        stale
    );
    let live = await_terminal(&mut fixture.a, fixture.terminal, |entry| !entry.blocked).await;
    assert!(live.exit.is_none());

    // Keep the second real transport idle past the legacy five-second window.
    sleep(Duration::from_millis(5_100)).await;
    raw_input(
        &mut fixture.a,
        fixture.terminal,
        b"echo still-live-$((8*9))\r",
    )
    .await;
    let latest = wait_screen(&mut fixture.a, fixture.a_screen, "still-live-72").await;
    assert!(latest.revision > first.revision);
    assert_eq!(
        fixture
            .b
            .session()
            .screens()
            .frame(fixture.b_screen)
            .unwrap()
            .cursor,
        stale
    );
    let resumed = wait_screen(&mut fixture.b, fixture.b_screen, "still-live-72").await;
    assert_eq!(resumed.epoch, latest.epoch);
    assert_eq!(resumed.terminal, latest.terminal);
    assert!(resumed.revision >= latest.revision);
    assert!(
        fixture
            .b
            .session()
            .screens()
            .exit(fixture.b_screen)
            .is_none()
    );
    fixture.finish().await;
}
