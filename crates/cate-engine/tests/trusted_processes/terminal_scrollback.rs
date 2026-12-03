use super::{
    ScreenPeer, config, create_caller_panels, grant, launch_rpc, run, screen_counts,
    screen_download, screen_offer, session_catalog, wire_launch,
};
use cate_engine::EngineConfig;
use cate_protocol::{
    Reply, RpcErrorCode, RpcMethod, runtime_rpc, screen_rpc as screen, terminal_rpc as terminal,
    terminal_screen::{Frame, MAX_HISTORY_OFFSET, Packet},
};
use serde_json::{Value, json};
use std::{
    fs::{self, OpenOptions},
    io::{self, IsTerminal, Read, Write},
    path::PathBuf,
    time::Duration,
};
use tokio::time::{sleep, timeout};

const ROWS: u16 = 4;
/// The catalog's smallest `terminalScrollback`.
const HISTORY: u16 = 100;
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
    for row in 220..240 {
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
        view,
        terminal,
        history_offset: MAX_HISTORY_OFFSET,
        after: initial.map(|frame| frame.cursor.clone()),
        hidden: false,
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

async fn scrollback(peer: &mut ScreenPeer) -> Value {
    let Reply::Ok(value) = peer.call::<runtime_rpc::WorkspaceSettings>(&()).await else {
        panic!("workspace settings unavailable");
    };
    let runtime_rpc::WorkspaceSettingsFeed::Snapshot { values, .. } =
        runtime_rpc::WorkspaceSettings::decode_output(value).unwrap()
    else {
        panic!("workspace settings did not answer with a snapshot");
    };
    values["terminalScrollback"].clone()
}

async fn set_scrollback(peer: &mut ScreenPeer, lines: Value) -> Reply {
    peer.call::<runtime_rpc::SetWorkspaceSetting>(&runtime_rpc::WorkspaceSettingChange {
        key: "terminalScrollback".into(),
        value: lines,
    })
    .await
}

#[test]
fn workspace_scrollback_persists_and_changes_the_live_pty_without_a_restart() {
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
        // The catalog default, then the smallest limit the catalog allows.
        assert_eq!(scrollback(&mut peer).await, json!(2000));
        assert!(matches!(
            set_scrollback(&mut peer, json!(HISTORY)).await,
            Reply::Ok(_)
        ));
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
        launch.history_lines = HISTORY;
        let Reply::Ok(value) = launch_rpc(&mut peer, &launch).await else {
            panic!("configured scrollback launch failed");
        };
        let launched = terminal::Launch::decode_output(value).unwrap();
        assert!(launched.matches(&launch));
        let terminal::LaunchOutcome::Started { terminal } = launched.outcome else {
            panic!("configured scrollback PTY did not start");
        };

        let before = oldest_rows(&config, &mut peer, 1, terminal, (17, HISTORY), None).await;
        let spawns = fs::read_to_string(&marker).unwrap();
        assert_eq!(spawns.lines().count(), 1);
        let Reply::Ok(value) = peer
            .call::<screen::Close>(&screen::ScreenClose { view: 1 })
            .await
        else {
            panic!("scrollback view close failed");
        };
        assert!(screen::Close::decode_output(value).unwrap());
        screen_counts(&monitor, 0).await;

        fs::write(marker.with_extension("continue"), []).unwrap();
        while !marker.with_extension("detached-written").exists() {
            sleep(Duration::from_millis(5)).await;
        }
        screen_counts(&monitor, 0).await;
        // The next eight rows should push every prior history row out, while
        // retaining the old live rows and the first new row in order.
        let after = oldest_rows(&config, &mut peer, 2, terminal, (117, HISTORY), None).await;
        assert_eq!(after.cursor.terminal, before.cursor.terminal);
        assert!(after.cursor.revision > before.cursor.revision);
        assert_eq!(fs::read_to_string(&marker).unwrap(), spawns);
        let sessions = session_catalog(&mut peer).await.sessions;
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].id, session);
        assert_eq!(sessions[0].state, terminal::SessionState::Running);
        assert_eq!(sessions[0].terminal, Some(terminal));
        assert_eq!(sessions[0].launch_operation, 1);

        assert!(matches!(
            set_scrollback(&mut peer, json!(99)).await,
            Reply::Error(error) if error.code == RpcErrorCode::InvalidRequest
        ));
        assert!(matches!(
            set_scrollback(&mut peer, json!(500)).await,
            Reply::Ok(_)
        ));
        assert!(matches!(
            set_scrollback(&mut peer, json!(500)).await,
            Reply::Ok(_)
        ));

        let mut other = ScreenPeer::open(&config, Some(CLIENT_KEY + 1), false).await;
        assert_eq!(scrollback(&mut other).await, json!(500));
        fs::write(marker.with_extension("grow"), []).unwrap();
        let expanded = oldest_rows(&config, &mut peer, 2, terminal, (117, 120), Some(&after)).await;
        assert!(expanded.cursor.revision > after.cursor.revision);
        assert!(matches!(
            set_scrollback(&mut other, json!(HISTORY)).await,
            Reply::Ok(_)
        ));
        let shrunk = oldest_rows(
            &config,
            &mut peer,
            2,
            terminal,
            (137, HISTORY),
            Some(&expanded),
        )
        .await;
        assert!(shrunk.cursor.revision > expanded.cursor.revision);
        assert_eq!(fs::read_to_string(&marker).unwrap(), spawns);

        assert!(matches!(
            set_scrollback(&mut other, json!(500)).await,
            Reply::Ok(_)
        ));
        drop(other);
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();

        let runtime = config.start_local_terminals().await.unwrap();
        assert_ne!(runtime.endpoint().epoch(), &epoch);
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(CLIENT_KEY), false).await;
        assert_eq!(scrollback(&mut peer).await, json!(500));
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}
