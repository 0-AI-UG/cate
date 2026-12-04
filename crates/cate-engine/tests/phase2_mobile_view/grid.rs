use super::*;
use cate_mobile::mobile_terminal_rows;

#[test]
fn selected_mobile_terminal_commits_each_grid_with_its_validated_screen() {
    let scene = NonZeroU64::new(1).unwrap();
    let epoch = EpochId::new("mobile-terminal-grid").unwrap();
    let panel = PanelId::new("terminal-with-grid").unwrap();
    let workspace = MobileWorkspace::remote(scene, "/fixture/mobile-terminal-grid".into()).unwrap();
    let mut navigation = MobileNavigation::default();
    assert!(navigation.open_scene(scene, None));
    let mut sync = navigation
        .begin_workspace_open(scene, workspace)
        .unwrap()
        .synchronize(ClientId::new("mobile-terminal-grid").unwrap())
        .unwrap();
    sync.with_control(|control| synchronize(control, &epoch, &panel))
        .unwrap();
    let (mut owner, _) = sync.finish(&mut navigation).unwrap().unwrap();

    owner
        .with_control(&navigation, |control| {
            let view = control.select_terminal(panel.clone()).unwrap();
            let requests = control.take_requests().unwrap();
            let (catalog, _) = request::<terminal::Sessions>(&requests);
            reply::<terminal::Sessions>(
                control,
                catalog,
                &terminal::SessionCatalog {
                    epoch: epoch.clone(),
                    sessions: vec![terminal::SessionInfo {
                        id: terminal::SessionId {
                            epoch: epoch.clone(),
                            panel,
                            generation: 1,
                        },
                        state: terminal::SessionState::Running,
                        terminal: Some(19),
                        launch_operation: 1,
                        stop_operation: 0,
                        continue_operation: 0,
                        can_continue: false,
                        can_resume_agent: false,
                    }],
                },
            );
            let mut observed = None::<Frame>;
            for (revision, cols, rows, visible) in [(1, 120, 40, "x"), (2, 45, 30, "y")] {
                let requests = control.take_requests().unwrap();
                assert!(requests.iter().all(|message| {
                    !matches!(message, Message::Request { method, .. }
                        if method == terminal::Control::SPEC.name)
                }));
                let next = request::<screen::Next>(&requests);
                assert_eq!(next.1.terminal, 19);
                assert_eq!(
                    next.1.after.as_ref(),
                    observed.as_ref().map(|frame| &frame.cursor)
                );
                let size = Size {
                    cols,
                    rows,
                    pixel_width: 0,
                    pixel_height: 0,
                };
                let frame = terminal_frame(
                    Cursor {
                        epoch: epoch.clone(),
                        terminal: next.1.terminal,
                        revision,
                        viewport: 0,
                    },
                    size,
                    visible,
                );
                let bytes = offer_frame(control, next, &frame, None);
                let fetch = control.take_terminal_bulk_fetch().unwrap();
                let (state, pending) = control.terminal_snapshot(view).unwrap();
                if observed.is_some() {
                    assert!(matches!(state, MobileTerminalState::Live));
                } else {
                    assert!(matches!(state, MobileTerminalState::Loading));
                }
                assert_eq!(pending, observed.as_ref());

                control.complete_terminal_bulk_fetch(&fetch, Some(bytes));
                let (state, published) = control.terminal_snapshot(view).unwrap();
                assert!(matches!(state, MobileTerminalState::Live));
                let actual = published.unwrap();
                assert_eq!(actual, &frame);
                assert_eq!(actual.size, size);
                let output = mobile_terminal_rows(actual);
                assert_eq!(output.len(), usize::from(rows));
                assert_eq!(output[0], visible);
                assert!(output[1..].iter().all(String::is_empty));
                observed = Some(frame);
            }
        })
        .unwrap();
}
