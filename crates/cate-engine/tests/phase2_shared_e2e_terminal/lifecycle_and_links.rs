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
    let initial = fixture
        .b
        .session()
        .screens()
        .frame(fixture.b_screen)
        .unwrap();
    assert!(frame_text(initial).contains(PROMPT.trim_end()));
    assert!(!frame_text(initial).contains("final-screen-23"));
    let initial_revision = initial.cursor.revision;
    raw_input(
        &mut fixture.a,
        fixture.terminal,
        b"echo final-screen-$((20+3))\r",
    )
    .await;
    let updated = wait_screen(&mut fixture.b, fixture.b_screen, "final-screen-23").await;
    assert_eq!(updated.terminal, fixture.terminal);
    assert!(updated.revision > initial_revision);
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
    assert!(matches!(
        fixture.b.terminal_event(
            fixture.b_screen,
            &b.1,
            TerminalInputEvent::Text("input after close")
        ),
        Err(cate_client::TerminalConnectionIssue::NotReady)
    ));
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
async fn live_terminal_links_resolve_parent_and_absolute_paths_inside_the_workspace() {
    let mut fixture = SharedTerminal::start().await;
    for directory in ["sub", "x", "abs"] {
        fs::create_dir(fixture.workspace.join(directory)).unwrap();
    }
    fs::write(fixture.workspace.join("x/b.ts"), b"// parent path").unwrap();
    let absolute = fixture.workspace.join("abs/c.ts");
    fs::write(&absolute, b"// absolute workspace path").unwrap();
    let outside = fixture.fixture.root().join("outside.ts");
    fs::write(&outside, b"// outside workspace").unwrap();
    raw_input(
        &mut fixture.a,
        fixture.terminal,
        b"root=$(pwd -P); cd sub && printf '%s\\n' '../x/b.ts' \"$root/abs/c.ts\" \"${root%/*}/outside.ts\"; echo LINKS-$((20+3))\r",
    )
    .await;
    let cursor = wait_screen(&mut fixture.a, fixture.a_screen, "LINKS-23").await;
    let screen = frame_text(
        fixture
            .a
            .session()
            .screens()
            .frame(fixture.a_screen)
            .unwrap(),
    );
    assert!(screen.contains("../x/b.ts"));
    assert!(screen.contains(absolute.canonicalize().unwrap().to_str().unwrap()));
    assert!(screen.contains(outside.canonicalize().unwrap().to_str().unwrap()));

    for (written, expected) in [
        ("../x/b.ts".to_owned(), Some("x/b.ts")),
        (absolute.to_str().unwrap().to_owned(), Some("abs/c.ts")),
        (outside.to_str().unwrap().to_owned(), None),
    ] {
        let request = terminal::TerminalLinkRequest {
            epoch: cursor.epoch.clone(),
            terminal: cursor.terminal,
            path: written,
        };
        let resolved = fixture.b.resolve_terminal_link(&request).await.unwrap();
        assert!(resolved.matches(&request));
        assert_eq!(
            resolved.file,
            expected.map(|path| FilePath::Utf8(path.into()))
        );
        assert!(resolved.checkout.is_none());
    }
    fixture.finish().await;
}

#[tokio::test]
#[ignore = "gap: terminal-links-lack-row-observation"]
async fn terminal_links_use_the_observed_text_and_row_counted_from_the_end() {
    use cate_protocol::{Message, Reply, VersionInfo};
    use cate_transport::{Frame, NegotiatedConnection, connect_local};
    use serde_json::json;

    let mut fixture = SharedTerminal::start().await;
    let workspace = &fixture.workspace;
    fs::create_dir(workspace.join("src")).unwrap();
    fs::write(workspace.join("src/a.ts"), b"// isolated target").unwrap();
    let command = b"printf 'a\nsee %s\nend-%s' 'src/a.ts:2' \"$((20+3))\"; /bin/sleep 30\r";
    raw_input(&mut fixture.a, fixture.terminal, command).await;
    let text = "see src/a.ts:2";
    let cursor = wait_screen(&mut fixture.a, fixture.a_screen, "end-23").await;
    let frame = fixture
        .a
        .session()
        .screens()
        .frame(fixture.a_screen)
        .unwrap();
    let lines: Vec<String> = frame
        .cells
        .chunks(usize::from(frame.size.cols))
        .map(|row| {
            row.iter()
                .map(|cell| cell.text.as_str())
                .collect::<String>()
                .trim_end()
                .to_owned()
        })
        .collect();
    let tail: Vec<_> = lines
        .iter()
        .rev()
        .skip_while(|line| line.is_empty())
        .take(3)
        .map(String::as_str)
        .collect();
    assert_eq!(tail, ["end-23", text, "a"]);
    let confirmed = fixture
        .a
        .resolve_terminal_link(&terminal::TerminalLinkRequest {
            epoch: cursor.epoch,
            terminal: fixture.terminal,
            path: "src/a.ts".into(),
        })
        .await
        .unwrap();
    assert_eq!(confirmed.file, Some(FilePath::Utf8("src/a.ts".into())));

    let config = EngineConfig::new(workspace, &fixture.fixture.root().join("d")).unwrap();
    let connection = NegotiatedConnection::connect_client(
        connect_local(&config.runtime.socket()).await.unwrap(),
        VersionInfo::default(),
        ClientDeclaration {
            kind: Default::default(),
            public_key: vec![73],
            name: "Terminal observed row fixture".into(),
            features: vec![],
        },
        Instant::now() + WAIT,
    )
    .await
    .unwrap();
    let (mut reader, mut writer) = connection.into_parts();
    let mut replies = Vec::new();
    for (id, row, observed) in [(1, 1, text), (2, 1, "see src/b.ts:2"), (3, 99, "")] {
        writer
            .enqueue(&Frame::Control(Message::Request {
                id,
                method: "process.links".into(),
                params: json!({"id": fixture.terminal.to_string(), "row": row, "text": observed}),
            }))
            .unwrap();
        writer.flush().await.unwrap();
        let Some(Frame::Control(Message::Response { id: actual, reply })) =
            timeout(WAIT, reader.next_frame()).await.unwrap().unwrap()
        else {
            panic!("missing response for an admitted row observation");
        };
        assert_eq!(actual, id);
        replies.push(reply);
    }
    let path = workspace.join("src/a.ts");
    drop((reader, writer));
    fixture.finish().await;
    assert_eq!(
        replies,
        [
            Reply::Ok(json!([{"target":{"kind":"file","path":path,"line":2},
                "text":"src/a.ts:2","start":{"x":4,"row":1},"end":{"x":14,"row":1}}])),
            Reply::Ok(json!([])),
            Reply::Ok(json!([])),
        ],
        "only a matching observed terminal row should return exact link cells"
    );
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
