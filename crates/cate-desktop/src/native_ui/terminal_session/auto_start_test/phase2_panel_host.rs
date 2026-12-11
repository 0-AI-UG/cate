use super::*;
use crate::native_ui::terminal_keys::{PressedKeys, key_down};
use gpui_kit::{KeyDownEvent, KeyUpEvent, Keystroke, Modifiers};

async fn observe_terminal(
    fresh: &mut Fresh,
    views: &mut TerminalViews,
    refresh: &mut tokio::time::Interval,
) -> (ScreenViewId, u64) {
    let wanted = [fresh.panel.clone()];
    loop {
        if let Some(result) = fresh.client.take_terminal_action_result() {
            assert!(result.result.is_ok(), "{:?}", result.result);
        }
        views.reconcile(&mut fresh.client, &wanted);
        assert_eq!(views.auto_start(&mut fresh.client, &wanted, &[]), None);
        if let Some(screen) = views.views.get(&fresh.panel)
            && let Some(pane) = views.panes().get(&fresh.panel)
            && let Some(frame) = &pane.frame
            && pane.writable
        {
            assert_eq!(frame.cursor.terminal, screen.terminal);
            return (screen.id, screen.terminal);
        }
        fresh.step(refresh).await;
    }
}

#[tokio::test]
async fn closing_the_native_terminal_view_releases_its_screen_session() {
    timeout(Duration::from_secs(12), async {
        let mut fixture = fresh(true).await;
        let mut views = TerminalViews::default();
        let mut refresh = tokio::time::interval(Duration::from_millis(100));
        let (mounted, terminal) = observe_terminal(&mut fixture, &mut views, &mut refresh).await;
        assert!(fixture.client.session().screens().state(mounted).is_some());

        views.reconcile(&mut fixture.client, &[]);
        assert!(!views.views.contains_key(&fixture.panel));
        assert!(
            views
                .panes()
                .get(&fixture.panel)
                .is_none_or(|pane| pane.frame.is_none())
        );
        while fixture.client.session().screens().state(mounted).is_some() {
            fixture.step(&mut refresh).await;
        }

        let (reopened, reopened_terminal) =
            observe_terminal(&mut fixture, &mut views, &mut refresh).await;
        assert_ne!(reopened, mounted);
        assert_eq!(reopened_terminal, terminal);
        fixture.stop().await;
    })
    .await
    .expect("the real native terminal view must mount, release and remount");
}

#[tokio::test]
async fn an_absent_panel_record_creates_no_native_terminal_pane_or_screen() {
    timeout(Duration::from_secs(12), async {
        let mut fixture = fresh(true).await;
        let mut views = TerminalViews::default();
        let mut refresh = tokio::time::interval(Duration::from_millis(100));
        let (known_view, _) = observe_terminal(&mut fixture, &mut views, &mut refresh).await;
        let missing = PanelId::new("missing-panel-record").unwrap();
        let document = fixture
            .client
            .session()
            .core()
            .projection()
            .unwrap()
            .visible();
        assert!(!document.panels.contains_key(&missing));

        views.reconcile(
            &mut fixture.client,
            &[fixture.panel.clone(), missing.clone()],
        );
        assert!(views.panes().get(&missing).is_none());
        assert!(!views.views.contains_key(&missing));
        assert_eq!(views.views.get(&fixture.panel).unwrap().id, known_view);
        fixture.stop().await;
    })
    .await
    .expect("the real native terminal view must exercise a confirmed workspace document");
}

#[tokio::test]
async fn a_terminal_created_after_discovery_mounts_without_a_refresh_tick() {
    timeout(Duration::from_secs(12), async {
        let mut fixture = fresh(true).await;
        let mut views = TerminalViews::default();
        let mut refresh = tokio::time::interval(Duration::from_millis(100));
        let (first_view, _) = observe_terminal(&mut fixture, &mut views, &mut refresh).await;
        let new_panel = PanelId::new("terminal-after-discovery").unwrap();
        fixture
            .client
            .submit(Batch {
                operations: vec![Operation::CreatePanel {
                    id: new_panel.clone(),
                    panel: Panel {
                        kind: PanelKind::Terminal,
                        title: "Second terminal".into(),
                        canvas: None,
                        worktree: None,
                        fields: Default::default(),
                    },
                    target: PlacementTarget::Tab {
                        stack: DockId::new("main").unwrap(),
                        index: 1,
                    },
                }],
                discard: Default::default(),
            })
            .unwrap();
        let wanted = [fixture.panel.clone(), new_panel.clone()];
        loop {
            if let Some(result) = fixture.client.take_terminal_action_result() {
                assert!(result.result.is_ok(), "{:?}", result.result);
            }
            views.reconcile(&mut fixture.client, &wanted);
            assert_eq!(views.auto_start(&mut fixture.client, &wanted, &[]), None);
            if views
                .panes()
                .get(&new_panel)
                .is_some_and(|pane| pane.writable)
            {
                break;
            }
            fixture.client.step().await.unwrap();
        }
        assert_eq!(views.views.get(&fixture.panel).unwrap().id, first_view);
        fixture.stop().await;
    })
    .await
    .expect("discovery mounts a newly confirmed terminal without polling");
}

#[tokio::test]
async fn filling_and_clearing_scrollback_never_resizes_the_live_pty() {
    timeout(Duration::from_secs(12), async {
        let mut fixture = fresh_with(Some(concat!(
            "initial=$(/bin/stty size) || exit 1; changed=0; trap 'changed=1' WINCH; ",
            "fill() { i=0; while [ \"$i\" -lt 200 ]; do printf 'scroll row %s\\n' \"$i\"; ",
            "i=$((i + 1)); done; }; ",
            "printf 'GRIDREADY\\n'; IFS= read -r trigger; fill; printf 'GRIDFILLED\\n'; ",
            "IFS= read -r trigger; printf '\\033[H\\033[2J\\033[3JGRIDCLEARED\\n'; ",
            "IFS= read -r trigger; fill; ",
            "if [ \"$changed\" = 0 ] && [ \"$(/bin/stty size)\" = \"$initial\" ]; ",
            "then printf 'GRIDSTABLE\\n'; else printf 'GRIDRESIZED\\n'; fi; IFS= read -r keep",
        )))
        .await;
        let mut views = TerminalViews::default();
        let mut refresh = tokio::time::interval(Duration::from_millis(100));
        let (view, terminal) = observe_terminal(&mut fixture, &mut views, &mut refresh).await;
        let wanted = [fixture.panel.clone()];
        let initial_size = views.panes()[&fixture.panel].frame.as_ref().unwrap().size;

        for (marker, expect_history) in [
            ("GRIDREADY", false),
            ("GRIDFILLED", true),
            ("GRIDCLEARED", false),
            ("GRIDSTABLE", true),
        ] {
            if marker != "GRIDREADY" {
                fixture
                    .client
                    .terminal_input(terminal, b"continue\n".to_vec())
                    .unwrap();
            }
            loop {
                views.reconcile(&mut fixture.client, &wanted);
                assert_eq!(views.views[&fixture.panel].id, view);
                let frame = views.panes()[&fixture.panel].frame.as_ref().unwrap();
                assert_eq!(frame.size, initial_size);
                let output: String = frame.cells.iter().map(|cell| cell.text.as_str()).collect();
                assert!(!output.contains("GRIDRESIZED"));
                if output.contains(marker) {
                    assert_eq!(frame.metadata.history_lines != 0, expect_history);
                    break;
                }
                fixture.step(&mut refresh).await;
            }
        }
        fixture.stop().await;
    })
    .await
    .expect("the same PTY grid must survive scrollback fill, clear and refill");
}

#[tokio::test]
async fn kitty_control_c_press_and_release_reach_the_same_pty_in_order() {
    timeout(Duration::from_secs(12), async {
        let mut fixture = fresh_with(Some(concat!(
            "/bin/stty -isig -icanon -echo min 1 time 0 || exit 1; ",
            "printf '\\033[>31u'; ",
            "received=$(/bin/dd bs=1 count=18 2>/dev/null); ",
            "expected=$(printf '\\033[99;5:1u\\033[99;5:3u'); ",
            "if [ \"$received\" = \"$expected\" ]; then printf 'CATEPTYKEYPAIR\\n'; ",
            "else printf 'CATEPTYKEYMISMATCH\\n'; fi; IFS= read -r keep",
        )))
        .await;
        let mut views = TerminalViews::default();
        let mut refresh = tokio::time::interval(Duration::from_millis(100));
        let (view, terminal) = observe_terminal(&mut fixture, &mut views, &mut refresh).await;
        let wanted = [fixture.panel.clone()];
        let (frame, target) = loop {
            views.reconcile(&mut fixture.client, &wanted);
            let pane = &views.panes()[&fixture.panel];
            if let Some(frame) = pane.frame.as_ref()
                && frame.metadata.modes & modes::REPORT_EVENT_TYPES != 0
            {
                break (Arc::clone(frame), pane.resource().unwrap());
            }
            fixture.step(&mut refresh).await;
        };
        let down = KeyDownEvent {
            keystroke: Keystroke {
                key: "c".into(),
                key_char: None,
                modifiers: Modifiers {
                    control: true,
                    ..Default::default()
                },
            },
            is_held: false,
            prefer_character_input: false,
        };
        let mut pressed = PressedKeys::default();
        pressed.observe(Some((target, frame.metadata.modes)));
        let press = key_down(true, &down, frame.metadata.modes).unwrap();
        let press_id = fixture
            .client
            .terminal_event(view, &frame.cursor, press.as_event())
            .unwrap()
            .unwrap();
        pressed.press(&down, press.release_candidate());
        let release = pressed
            .release(&KeyUpEvent {
                keystroke: down.keystroke,
            })
            .unwrap();
        let release_id = fixture
            .client
            .terminal_event(view, &frame.cursor, release.as_event())
            .unwrap()
            .unwrap();

        for id in [press_id, release_id] {
            let reply = loop {
                if let Some(reply) = fixture.client.take_terminal_result() {
                    break reply;
                }
                fixture.step(&mut refresh).await;
            };
            assert_eq!(reply.intent, id);
            assert_eq!(reply.terminal, terminal);
            assert_eq!(reply.result, Ok(()));
            assert_eq!(reply.accepted, 9);
            assert!(!reply.uncertain);
        }
        loop {
            views.reconcile(&mut fixture.client, &wanted);
            let frame = views.panes()[&fixture.panel].frame.as_ref().unwrap();
            let output: String = frame.cells.iter().map(|cell| cell.text.as_str()).collect();
            assert!(!output.contains("CATEPTYKEYMISMATCH"));
            if output.contains("CATEPTYKEYPAIR") {
                break;
            }
            fixture.step(&mut refresh).await;
        }
        fixture.stop().await;
    })
    .await
    .expect("the client must receive exact receipts and the PTY must witness the key pair");
}

#[tokio::test]
async fn attaching_a_second_workspace_keeps_the_first_native_terminal_view() {
    timeout(Duration::from_secs(12), async {
        let mut first = fresh(true).await;
        let mut first_views = TerminalViews::default();
        let mut first_refresh = tokio::time::interval(Duration::from_millis(100));
        let (first_view, terminal) =
            observe_terminal(&mut first, &mut first_views, &mut first_refresh).await;
        let session = first_views
            .panes()
            .get(&first.panel)
            .unwrap()
            .session
            .id
            .clone();
        let mut other = fresh(true).await;
        let mut other_views = TerminalViews::default();
        let mut other_refresh = tokio::time::interval(Duration::from_millis(100));
        observe_terminal(&mut other, &mut other_views, &mut other_refresh).await;
        assert_eq!(first.panel, other.panel);
        assert_ne!(
            first
                .client
                .session()
                .core()
                .projection()
                .unwrap()
                .confirmed()
                .epoch,
            other
                .client
                .session()
                .core()
                .projection()
                .unwrap()
                .confirmed()
                .epoch,
        );

        let (after_connection, terminal_after_connection) =
            observe_terminal(&mut first, &mut first_views, &mut first_refresh).await;
        assert_eq!(after_connection, first_view);
        assert_eq!(terminal_after_connection, terminal);
        assert_eq!(
            first_views.panes().get(&first.panel).unwrap().session.id,
            session
        );
        other.stop().await;
        first.stop().await;
    })
    .await
    .expect("both actual workspace terminal views must be mounted");
}

#[tokio::test]
async fn the_native_dock_close_guard_requires_consent_for_only_the_running_tab() {
    use crate::native_ui::canvas::terminal_close_asks;
    use cate_model::Dock;

    timeout(Duration::from_secs(20), async {
        let mut fresh = fresh_with(Some("printf 'busy-shell-ready\\n'; exec /bin/sh -i")).await;
        let target = fresh.panel.clone();
        let other = PanelId::new("other-docked-terminal").unwrap();
        let stack = DockId::new("main").unwrap();
        fresh
            .client
            .submit(Batch {
                operations: vec![Operation::CreatePanel {
                    id: other.clone(),
                    panel: Panel {
                        title: "Keep me".into(),
                        kind: PanelKind::Terminal,
                        canvas: None,
                        worktree: None,
                        fields: Default::default(),
                    },
                    target: PlacementTarget::Tab {
                        stack: stack.clone(),
                        index: 1,
                    },
                }],
                discard: Default::default(),
            })
            .unwrap();
        let mut views = start_busy_terminal(&mut fresh).await;
        let mut refresh = tokio::time::interval(Duration::from_millis(250));
        while fresh
            .client
            .session()
            .core()
            .projection()
            .unwrap()
            .pending()
            .next()
            .is_some()
        {
            fresh.step(&mut refresh).await;
        }
        let initial = fresh
            .client
            .session()
            .core()
            .projection()
            .unwrap()
            .confirmed();
        let window = WindowId::main();
        assert_eq!(
            initial.document.windows[&window].dock,
            Some(Dock::Stack {
                id: stack.clone(),
                panels: vec![target.clone(), other.clone()],
            })
        );
        let other_record = initial.document.panels[&other].clone();
        assert!(terminal_close_asks(views.panes().get(&target)).is_some());
        assert!(!fresh.close(false, &mut views, &mut refresh).await);
        assert!(
            fresh
                .client
                .session()
                .core()
                .projection()
                .unwrap()
                .confirmed()
                .document
                .panels
                .contains_key(&target)
        );

        assert!(fresh.close(true, &mut views, &mut refresh).await);
        let document = &fresh
            .client
            .session()
            .core()
            .projection()
            .unwrap()
            .confirmed()
            .document;
        assert!(!document.panels.contains_key(&target));
        assert_eq!(document.panels[&other], other_record);
        assert_eq!(
            document.windows[&window].dock,
            Some(Dock::Stack {
                id: stack,
                panels: vec![other]
            })
        );
        fresh.stop().await;
    })
    .await
    .expect("the running dock tab's guard and confirmed close must settle");
}
