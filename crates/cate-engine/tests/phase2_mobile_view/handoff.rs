use super::*;
use cate_mobile::mobile_terminal_rows;

#[test]
#[ignore = "gap: mobile-terminal-peer-replacement-not-followed"]
fn selected_mobile_terminal_follows_the_same_panel_to_a_replacement_pty_after_exit() {
    let scene = NonZeroU64::new(1).unwrap();
    let epoch = EpochId::new("mobile-terminal-handoff").unwrap();
    let panel = PanelId::new("terminal-with-peer-continuation").unwrap();
    let workspace =
        MobileWorkspace::remote(scene, "/fixture/mobile-terminal-handoff".into()).unwrap();
    let mut navigation = MobileNavigation::default();
    assert!(navigation.open_scene(scene, None));
    let mut sync = navigation
        .begin_workspace_open(scene, workspace)
        .unwrap()
        .synchronize(ClientId::new("mobile-terminal-handoff").unwrap())
        .unwrap();
    sync.with_control(|control| synchronize(control, &epoch, &panel))
        .unwrap();
    let (mut owner, _) = sync.finish(&mut navigation).unwrap().unwrap();

    owner
        .with_control(&navigation, |control| {
            let view = control.select_terminal(panel.clone()).unwrap();
            let session_id = terminal::SessionId {
                epoch: epoch.clone(),
                panel,
                generation: 1,
            };
            let catalog_for = |pty, continue_operation| terminal::SessionCatalog {
                epoch: epoch.clone(),
                sessions: vec![terminal::SessionInfo {
                    id: session_id.clone(),
                    state: terminal::SessionState::Running,
                    terminal: Some(pty),
                    launch_operation: 1,
                    stop_operation: 0,
                    continue_operation,
                    can_continue: false,
                    can_resume_agent: false,
                }],
            };
            let (catalog, _) = request::<terminal::Sessions>(&control.take_requests().unwrap());
            reply::<terminal::Sessions>(control, catalog, &catalog_for(11, 0));
            let first = request::<screen::Next>(&control.take_requests().unwrap());
            assert_eq!(first.1.terminal, 11);
            let original_feed = first.1.view;
            let live = publish(control, first, &epoch, 1, "A");
            let (state, frame) = control.terminal_snapshot(view).unwrap();
            assert!(matches!(state, MobileTerminalState::Live));
            assert_eq!(mobile_terminal_rows(frame.unwrap()), ["A"]);

            let exiting = request::<screen::Next>(&control.take_requests().unwrap());
            let mut final_frame = live;
            final_frame.cursor.revision += 1;
            publish_frame(
                control,
                exiting,
                &final_frame,
                Some(screen::ScreenExit { code: Some(1), signal: None }),
            );
            let (state, frame) = control.terminal_snapshot(view).unwrap();
            assert!(matches!(state, MobileTerminalState::Ended));
            assert_eq!(frame, Some(&final_frame));

            // A peer continued this exact document session on PTY 22 while the
            // phone remained on the terminated PTY 11.
            let (after_exit, _) = request::<terminal::Sessions>(&control.take_requests().unwrap());
            reply::<terminal::Sessions>(control, after_exit, &catalog_for(22, 1));
            let requests = control.take_requests().unwrap();
            let close = requests.iter().find_map(|message| match message {
                Message::Request { id, method, params } if method == screen::CLOSE => {
                    Some((*id, screen::Close::decode_params(params.clone()).unwrap()))
                }
                _ => None,
            });
            let (close_id, close_view) = close.expect(
                "mobile received the same panel running on PTY 22 but did not retire the ended PTY 11 feed"
            );
            assert_eq!(close_view.view, original_feed);
            reply::<screen::Close>(control, close_id, &true);
            let next = request::<screen::Next>(&control.take_requests().unwrap());
            assert_eq!(next.1.terminal, 22);
            assert_eq!(next.1.after, None);
            publish(control, next, &epoch, 1, "B");
            let (state, frame) = control.terminal_snapshot(view).unwrap();
            assert!(matches!(state, MobileTerminalState::Live));
            assert_eq!(mobile_terminal_rows(frame.unwrap()), ["B"]);
        })
        .unwrap();
}
