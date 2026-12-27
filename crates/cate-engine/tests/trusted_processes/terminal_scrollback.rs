use super::{
    ScreenPeer, config, create_caller_panels, grant, launch_rpc, run, screen_counts,
    screen_download, screen_offer, session_catalog, wire_launch,
};
use cate_engine::EngineConfig;
use cate_protocol::{
    Reply, RpcMethod, screen_rpc as screen, terminal_rpc as terminal,
    terminal_screen::{Frame, MAX_HISTORY_OFFSET, Packet},
};
use std::{
    fs::{self, OpenOptions},
    io::{self, IsTerminal, Read, Write},
    path::PathBuf,
    time::Duration,
};
use tokio::time::{sleep, timeout};

const ROWS: u16 = 4;
const HISTORY: u16 = cate_protocol::terminal_screen::SCROLLBACK;
const CLIENT_KEY: u8 = 242;

#[test]
#[ignore = "subprocess entry point for the owned PTY scrollback fixture"]
fn owned_scrollback_child() {
    let marker = PathBuf::from(std::env::var_os("CATE_PROCESS_MARKER").unwrap());
    let mut spawns = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&marker)
        .unwrap();
    writeln!(spawns, "{}", std::process::id()).unwrap();
    assert!(io::stdin().is_terminal() && io::stdout().is_terminal());
    let mut termios = rustix::termios::tcgetattr(io::stdin()).unwrap();
    termios.make_raw();
    rustix::termios::tcsetattr(io::stdin(), rustix::termios::OptionalActions::Now, &termios)
        .unwrap();

    let mut out = io::stdout().lock();
    out.write_all(b"\x1b[2J\x1b[3J\x1b[H").unwrap();
    for row in 0..120 {
        write!(out, "row-{row:03}\r\n").unwrap();
    }
    out.write_all(b"initial-ready").unwrap();
    out.flush().unwrap();

    while !marker.with_extension("continue").exists() {
        std::thread::sleep(Duration::from_millis(5));
    }
    out.write_all(b"\r\x1b[2K").unwrap();
    for row in 120..220 {
        write!(out, "row-{row:03}\r\n").unwrap();
    }
    out.write_all(b"detached-ready").unwrap();
    out.flush().unwrap();
    fs::write(marker.with_extension("detached-written"), b"done").unwrap();

    while !marker.with_extension("grow").exists() {
        std::thread::sleep(Duration::from_millis(5));
    }
    out.write_all(b"\r\x1b[2K").unwrap();
    for row in 220..2240 {
        write!(out, "row-{row:03}\r\n").unwrap();
    }
    out.write_all(b"workspace-history-ready").unwrap();
    out.flush().unwrap();
    let _ = io::stdin().read(&mut [0]);
}

fn rows(frame: &Frame) -> Vec<String> {
    frame
        .cells
        .chunks_exact(usize::from(frame.size.cols))
        .map(|row| {
            row.iter()
                .map(|cell| cell.text.as_str())
                .collect::<String>()
                .trim_end()
                .to_owned()
        })
        .collect()
}

async fn oldest_rows(
    config: &EngineConfig,
    peer: &mut ScreenPeer,
    view: u64,
    terminal: u64,
    (first, retained): (u16, u16),
    initial: Option<&Frame>,
) -> Frame {
    let mut request = screen::ScreenNext {
        viewer: view,
        told: Default::default(),
        view,
        terminal,
        history_offset: MAX_HISTORY_OFFSET,
        measured_at: None,
        after: initial.map(|frame| frame.cursor.clone()),
        hidden: false,
        vt: None,
    };
    let expected_first = format!("row-{first:03}");
    let mut frame = initial.cloned();
    timeout(Duration::from_secs(8), async {
        loop {
            let reply = peer.update(&request).await;
            if matches!(reply, screen::ScreenReply::Idle { .. }) {
                continue;
            }
            let (cursor, bulk, exit) = screen_offer(reply);
            assert!(
                exit.is_none(),
                "the owned terminal exited during scrollback observation"
            );
            let packet =
                Packet::decode_binary(&screen_download(config, CLIENT_KEY, bulk).await.unwrap())
                    .unwrap();
            let next = match packet {
                Packet::Snapshot(snapshot) => Frame::from_snapshot(snapshot).unwrap(),
                Packet::Delta(delta) => frame.as_ref().unwrap().apply(&delta).unwrap(),
            };
            assert_eq!(next.cursor, cursor);
            if rows(&next).first() == Some(&expected_first)
                && next.metadata.history_lines == retained
            {
                assert_eq!(next.cursor.viewport, retained);
                let expected: Vec<_> = (first..first + ROWS)
                    .map(|row| format!("row-{row:03}"))
                    .collect();
                assert_eq!(rows(&next), expected);
                return next;
            }
            request.after = Some(cursor);
            frame = Some(next);
        }
    })
    .await
    .expect("configured history cap to expose the exact oldest rows")
}

#[test]
fn a_live_pty_keeps_two_thousand_lines_whatever_the_launch_asked() {
    run(async {
        let (fixture, config) = config();
        let runtime = config.start_local_terminals().await.unwrap();
        grant(&runtime.trust()).await;
        let monitor = runtime.screen_feed_monitor();
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));

        let mut peer = ScreenPeer::open(&config, Some(CLIENT_KEY), false).await;
        create_caller_panels(&mut peer, &epoch, &["scrollback"]).await;
        let session = session_catalog(&mut peer).await.sessions.remove(0).id;
        let marker = fixture.root().join("owned-scrollback");
        let mut launch = wire_launch(session.clone(), &marker, "owned-scrollback");
        launch.args = [
            "--ignored",
            "--exact",
            "terminal_scrollback::owned_scrollback_child",
            "--nocapture",
        ]
        .map(str::to_owned)
        .into();
        launch.size.rows = ROWS;
        launch.history_lines = 100;
        let Reply::Ok(value) = launch_rpc(&mut peer, &launch).await else {
            panic!("scrollback launch failed");
        };
        let launched = terminal::Launch::decode_output(value).unwrap();
        assert!(launched.matches(&launch));
        let terminal::LaunchOutcome::Started { terminal } = launched.outcome else {
            panic!("scrollback PTY did not start");
        };

        let before = oldest_rows(&config, &mut peer, 1, terminal, (0, 117), None).await;
        let spawns = fs::read_to_string(&marker).unwrap();
        assert_eq!(spawns.lines().count(), 1);
        let Reply::Ok(value) = peer
            .call::<screen::Close>(&screen::ScreenClose {
                leaves: None,
                view: 1,
            })
            .await
        else {
            panic!("scrollback view close failed");
        };
        assert!(screen::Close::decode_output(value).unwrap());
        screen_counts(&monitor, 0).await;

        // Output arrives while no view is open.
        fs::write(marker.with_extension("continue"), []).unwrap();
        while !marker.with_extension("detached-written").exists() {
            sleep(Duration::from_millis(5)).await;
        }
        screen_counts(&monitor, 0).await;
        let after = oldest_rows(&config, &mut peer, 2, terminal, (0, 217), None).await;
        assert_eq!(after.cursor.terminal, before.cursor.terminal);
        assert!(after.cursor.revision > before.cursor.revision);
        assert_eq!(fs::read_to_string(&marker).unwrap(), spawns);

        fs::write(marker.with_extension("grow"), []).unwrap();
        let full = oldest_rows(
            &config,
            &mut peer,
            2,
            terminal,
            (237, HISTORY),
            Some(&after),
        )
        .await;
        assert!(full.cursor.revision > after.cursor.revision);
        assert_eq!(fs::read_to_string(&marker).unwrap(), spawns);
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

/// Reads `request`'s view until `scrolled` rows left the live screen and the
/// history keeps `retained` of them. Every frame on the way starts at row 107
/// unless that row was dropped. `skipped` lines scrolled before the first row.
async fn anchored_rows(
    config: &EngineConfig,
    peer: &mut ScreenPeer,
    request: &mut screen::ScreenNext,
    frame: &mut Option<Frame>,
    skipped: u64,
    (scrolled, retained): (u64, u16),
) -> Vec<String> {
    timeout(Duration::from_secs(8), async {
        loop {
            if let Some(frame) = frame
                && frame.metadata.scrolled_lines == scrolled + skipped
                && frame.metadata.history_lines == retained
            {
                return rows(frame);
            }
            let reply = peer.update(request).await;
            if matches!(reply, screen::ScreenReply::Idle { .. }) {
                continue;
            }
            let (cursor, bulk, _) = screen_offer(reply);
            let bytes = screen_download(config, CLIENT_KEY, bulk).await.unwrap();
            let next = match Packet::decode_binary(&bytes).unwrap() {
                Packet::Snapshot(snapshot) => Frame::from_snapshot(snapshot).unwrap(),
                Packet::Delta(delta) => frame.as_ref().unwrap().apply(&delta).unwrap(),
            };
            let metadata = &next.metadata;
            let oldest = metadata.scrolled_lines - skipped - u64::from(metadata.history_lines);
            assert_eq!(rows(&next)[0], format!("row-{:03}", oldest.max(107)));
            request.after = Some(cursor);
            *frame = Some(next);
        }
    })
    .await
    .expect("the scrolled-back view to reach the new output")
}

#[test]
fn scrolled_back_views_keep_their_lines_during_output_and_after_the_lines_are_dropped() {
    run(async {
        let (fixture, config) = config();
        let runtime = config.start_local_terminals().await.unwrap();
        grant(&runtime.trust()).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(CLIENT_KEY), false).await;
        create_caller_panels(&mut peer, &epoch, &["anchored"]).await;
        let session = session_catalog(&mut peer).await.sessions.remove(0).id;
        let marker = fixture.root().join("anchored-scrollback");
        let mut launch = wire_launch(session, &marker, "anchored-scrollback");
        launch.args = [
            "--ignored",
            "--exact",
            "terminal_scrollback::owned_scrollback_child",
            "--nocapture",
        ]
        .map(str::to_owned)
        .into();
        launch.size.rows = ROWS;
        let Reply::Ok(value) = launch_rpc(&mut peer, &launch).await else {
            panic!("launch failed");
        };
        let terminal::LaunchOutcome::Started { terminal } =
            terminal::Launch::decode_output(value).unwrap().outcome
        else {
            panic!("the PTY did not start");
        };

        // The child's first 120 rows have scrolled 117 lines away; the view
        // starts ten above the live screen, at row 107.
        let mut live = screen::ScreenNext {
            viewer: 1,
            told: Default::default(),
            view: 1,
            terminal,
            history_offset: 0,
            measured_at: None,
            after: None,
            hidden: false,
            vt: None,
        };
        let mut shown: Option<Frame> = None;
        timeout(Duration::from_secs(8), async {
            while !shown
                .as_ref()
                .is_some_and(|frame| rows(frame)[3] == "initial-ready")
            {
                let reply = peer.update(&live).await;
                if matches!(reply, screen::ScreenReply::Idle { .. }) {
                    continue;
                }
                let (cursor, bulk, _) = screen_offer(reply);
                let bytes = screen_download(&config, CLIENT_KEY, bulk).await.unwrap();
                shown = Some(match Packet::decode_binary(&bytes).unwrap() {
                    Packet::Snapshot(snapshot) => Frame::from_snapshot(snapshot).unwrap(),
                    Packet::Delta(delta) => shown.as_ref().unwrap().apply(&delta).unwrap(),
                });
                live.after = Some(cursor);
            }
        })
        .await
        .unwrap();
        let before = shown.unwrap().metadata;
        // The harness's own lines were cleared away before the first row.
        let skipped = before.scrolled_lines - 117;
        assert_eq!(before.history_lines, 117);
        let mut request = screen::ScreenNext {
            view: 2,
            history_offset: 10,
            measured_at: Some(before.scrolled_lines),
            after: None,
            ..live.clone()
        };
        let mut frame = None;
        let expected = ["row-107", "row-108", "row-109", "row-110"];
        assert_eq!(
            anchored_rows(
                &config,
                &mut peer,
                &mut request,
                &mut frame,
                skipped,
                (117, 117)
            )
            .await,
            expected
        );

        // A hundred lines arrive while the view is open.
        fs::write(marker.with_extension("continue"), []).unwrap();
        assert_eq!(
            anchored_rows(
                &config,
                &mut peer,
                &mut request,
                &mut frame,
                skipped,
                (217, 217)
            )
            .await,
            expected
        );
        assert_eq!(frame.as_ref().unwrap().cursor.viewport, 110);

        // One connection holds two unread frames at most.
        assert!(matches!(
            peer.call::<screen::Close>(&screen::ScreenClose {
                leaves: None,
                view: 1
            })
            .await,
            Reply::Ok(_)
        ));
        // They arrive between the frame a person scrolled on and the feed.
        let mut late = screen::ScreenNext {
            view: 3,
            after: None,
            ..request.clone()
        };
        assert_eq!(
            anchored_rows(
                &config,
                &mut peer,
                &mut late,
                &mut None,
                skipped,
                (217, 217)
            )
            .await,
            expected
        );

        // Row 107 is dropped: the oldest retained row takes its place.
        fs::write(marker.with_extension("grow"), []).unwrap();
        assert_eq!(
            anchored_rows(
                &config,
                &mut peer,
                &mut request,
                &mut frame,
                skipped,
                (2237, HISTORY)
            )
            .await[0],
            "row-237"
        );
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}
