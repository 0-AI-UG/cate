use super::*;
use std::collections::BTreeSet;

const QUIET_WINDOW: Duration = Duration::from_secs(3);
const TERMINALS: usize = 9;
const FLOODS: usize = 4;

async fn nine_canvas_shell_feeds(fixture: &mut SharedTerminal) -> Vec<(u64, ScreenViewId)> {
    set_terminal_setting(
        &mut fixture.a,
        "autoSuspendIdleTerminals",
        serde_json::json!(false),
    )
    .await;
    retire_screen(&mut fixture.b, fixture.b_screen).await;
    let ids = (1..TERMINALS)
        .map(|index| PanelId::new(format!("stress-terminal-{index}")).unwrap())
        .collect::<Vec<_>>();
    fixture
        .a
        .submit(Batch {
            operations: ids
                .iter()
                .enumerate()
                .map(|(slot, id)| Operation::CreatePanel {
                    id: id.clone(),
                    panel: panel(PanelKind::Terminal, "Stress terminal", None),
                    target: PlacementTarget::CanvasNode {
                        canvas: canvas(),
                        node: NodeId::new(format!("stress-node-{slot}")).unwrap(),
                        stack: DockId::new(format!("stress-stack-{slot}")).unwrap(),
                        rect: Rect {
                            x: 700.0 + (slot % 4) as f64 * 640.0,
                            y: 80.0 + (slot / 4) as f64 * 460.0,
                            width: 620.0,
                            height: 440.0,
                        },
                    },
                })
                .collect(),
            discard: Default::default(),
        })
        .unwrap();
    at_sequence(&mut fixture.a, 2).await;
    assert_eq!(
        confirmed(&fixture.a).document.canvases[&canvas()]
            .nodes
            .len(),
        TERMINALS
    );

    let mut feeds = vec![(fixture.terminal, fixture.a_screen)];
    for id in ids {
        let session = await_session(&mut fixture.a, &id, |entry| {
            entry.state == terminal::SessionState::Idle
        })
        .await
        .id;
        let terminal = match launch_shell(&mut fixture.a, &session, 1)
            .await
            .result
            .unwrap()
        {
            SessionActionOutcome::Shell {
                outcome: terminal::LaunchOutcome::Started { terminal },
                ..
            } => terminal,
            SessionActionOutcome::Shell {
                outcome:
                    terminal::LaunchOutcome::Rejected {
                        reason: terminal::LaunchRejection::Capacity,
                    },
                ..
            } => {
                let idle = await_session(&mut fixture.a, &id, |entry| {
                    entry.state == terminal::SessionState::Idle
                })
                .await;
                assert!(idle.terminal.is_none());
                println!("{id:?} remains idle after a Capacity receipt");
                continue;
            }
            other => panic!("unexpected launch receipt for {id:?}: {other:?}"),
        };
        let view = fixture.a.open_screen(terminal).unwrap();
        feeds.push((terminal, view));
    }
    assert_eq!(
        feeds
            .iter()
            .map(|(id, _)| id)
            .collect::<BTreeSet<_>>()
            .len(),
        feeds.len()
    );
    for &(terminal, view) in &feeds {
        let cursor = wait_screen(&mut fixture.a, view, PROMPT.trim_end()).await;
        assert_eq!(cursor.terminal, terminal);
    }
    assert_eq!(fixture.screen_feeds.usage().viewers, feeds.len());
    feeds
}

fn screen_text(client: &LocalReconnectSession, terminal: u64, view: ScreenViewId) -> String {
    let frame = client.session().screens().frame(view).unwrap();
    assert_eq!(frame.cursor.terminal, terminal);
    frame_text(frame)
}

#[tokio::test]
#[ignore = "gap: perf-nine-idle-terminal-capacity"]
async fn nine_idle_canvas_shells_keep_unchanged_live_screens_for_three_seconds() {
    let mut fixture = SharedTerminal::start().await;
    let feeds = nine_canvas_shell_feeds(&mut fixture).await;
    let quiet_text = feeds
        .iter()
        .map(|&(terminal, view)| screen_text(&fixture.a, terminal, view))
        .collect::<Vec<_>>();
    let end = Instant::now() + QUIET_WINDOW;
    loop {
        tokio::select! {
            biased;
            _ = tokio::time::sleep_until(end) => break,
            progress = fixture.a.step() => { progress.unwrap(); }
        }
        for (&(terminal, view), before) in feeds.iter().zip(&quiet_text) {
            assert_eq!(screen_text(&fixture.a, terminal, view), *before);
        }
    }
    let live = feeds.len();
    assert_eq!(fixture.screen_feeds.usage().viewers, live);
    for (index, (terminal, view)) in feeds.into_iter().enumerate() {
        let command = format!("echo IDLE-{index}-'RECOVERED'\r");
        raw_input(&mut fixture.a, terminal, command.as_bytes()).await;
        let cursor = wait_screen(&mut fixture.a, view, &format!("IDLE-{index}-RECOVERED")).await;
        assert_eq!(cursor.terminal, terminal);
    }
    fixture.finish().await;
    println!("{live} feeds remained quiet for three seconds and each shell acknowledged input.");
    assert_eq!(
        live, TERMINALS,
        "all nine idle Canvas terminals need their own live shell feed"
    );
}

#[tokio::test]
async fn four_of_nine_canvas_shells_flood_their_own_feeds_and_return_to_prompt() {
    let mut fixture = SharedTerminal::start().await;
    let feeds = nine_canvas_shell_feeds(&mut fixture).await;
    assert!(feeds.len() >= FLOODS);
    let (active, idle) = feeds.split_at(FLOODS);
    let idle_text = idle
        .iter()
        .map(|&(terminal, view)| screen_text(&fixture.a, terminal, view))
        .collect::<Vec<_>>();
    let markers = (0..FLOODS)
        .map(|index| format!("FLOOD-{index}-0123456789ABCDEFGHIJKLMN"))
        .collect::<Vec<_>>();
    for (index, (&(terminal, view), marker)) in active.iter().zip(&markers).enumerate() {
        let command = format!(
            "echo ARMED-{index}-'READY'; while [ ! -f .stress-flood-start ]; do /bin/sleep 0.05; done; /usr/bin/yes {marker} | /usr/bin/head -n 1500000\r"
        );
        raw_input(&mut fixture.a, terminal, command.as_bytes()).await;
        wait_screen(&mut fixture.a, view, &format!("ARMED-{index}-READY")).await;
    }

    fs::write(fixture.workspace.join(".stress-flood-start"), "ready").unwrap();
    timeout(Duration::from_secs(20), async {
        loop {
            if active
                .iter()
                .zip(&markers)
                .all(|(&(terminal, view), marker)| {
                    screen_text(&fixture.a, terminal, view)
                        .matches(marker)
                        .count()
                        >= 3
                })
            {
                break;
            }
            fixture.a.step().await.unwrap();
        }
    })
    .await
    .expect("all four feeds must show repeated output from the common release");
    assert_eq!(fixture.screen_feeds.usage().viewers, feeds.len());
    for (&(terminal, view), before) in idle.iter().zip(&idle_text) {
        assert_eq!(screen_text(&fixture.a, terminal, view), *before);
    }
    for &(terminal, _) in active {
        raw_input(&mut fixture.a, terminal, b"\x03").await;
    }
    for (index, &(terminal, view)) in active.iter().enumerate() {
        wait_screen(&mut fixture.a, view, PROMPT.trim_end()).await;
        let command = format!("echo FLOOD-{index}-'RECOVERED'\r");
        raw_input(&mut fixture.a, terminal, command.as_bytes()).await;
        let cursor = wait_screen(&mut fixture.a, view, &format!("FLOOD-{index}-RECOVERED")).await;
        assert_eq!(cursor.terminal, terminal);
    }
    fixture.finish().await;
    println!(
        "Four producers emitted concurrent output and recovered; {} sibling feeds stayed quiet and {} remained dormant.",
        idle.len(),
        TERMINALS - feeds.len()
    );
}
