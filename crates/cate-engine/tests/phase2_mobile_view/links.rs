use super::*;
use cate_mobile::mobile_terminal_rows;
use cate_protocol::terminal_screen::Link;

#[test]
fn selected_mobile_terminal_keeps_scoped_link_destinations_across_frame_replacement() {
    let scene = NonZeroU64::new(1).unwrap();
    let epoch = EpochId::new("mobile-terminal-links").unwrap();
    let panel = PanelId::new("terminal-with-links").unwrap();
    let workspace =
        MobileWorkspace::remote(scene, "/fixture/mobile-terminal-links".into()).unwrap();
    let mut navigation = MobileNavigation::default();
    assert!(navigation.open_scene(scene, None));
    let mut sync = navigation
        .begin_workspace_open(scene, workspace)
        .unwrap()
        .synchronize(ClientId::new("mobile-terminal-links").unwrap())
        .unwrap();
    sync.with_control(|control| synchronize(control, &epoch, &panel))
        .unwrap();
    let (mut owner, _) = sync.finish(&mut navigation).unwrap().unwrap();

    owner
        .with_control(&navigation, |control| {
            let view = control.select_terminal(panel.clone()).unwrap();
            let (catalog, _) = request::<terminal::Sessions>(&control.take_requests().unwrap());
            reply::<terminal::Sessions>(
                control,
                catalog,
                &terminal::SessionCatalog {
                    epoch: epoch.clone(),
                    sessions: vec![terminal::SessionInfo {
                        id: terminal::SessionId {
                            epoch: epoch.clone(),
                            panel: panel.clone(),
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
            let first = request::<screen::Next>(&control.take_requests().unwrap());
            assert_eq!(first.1.terminal, 19);
            assert_eq!(first.1.after, None);
            let initial = linked_frame(&epoch, 1, "https://a.example");
            publish_frame(control, first, &initial, None);
            let (state, frame) = control.terminal_snapshot(view).unwrap();
            assert!(matches!(state, MobileTerminalState::Live));
            let frame = frame.unwrap();
            assert_eq!(frame, &initial);
            assert_eq!(
                destinations(frame),
                ["file:///repo/a.ts:3", "https://a.example", "vscode://x"]
            );
            let visible = mobile_terminal_rows(frame);
            assert_eq!(visible, ["FWI"]);

            let next = request::<screen::Next>(&control.take_requests().unwrap());
            assert_eq!(next.1.after, Some(initial.cursor));
            let replacement = linked_frame(&epoch, 2, "https://b.example");
            publish_frame(control, next, &replacement, None);
            let (_, actual) = control.terminal_snapshot(view).unwrap();
            let actual = actual.unwrap();
            assert_eq!(actual, &replacement);
            assert_eq!(
                destinations(actual),
                ["file:///repo/a.ts:3", "https://b.example", "vscode://x"]
            );
            assert_eq!(mobile_terminal_rows(actual), visible);
            assert!(control.retains_terminal(&panel, view));
            assert!(control.close_terminal(view));
            assert!(control.terminal_snapshot(view).is_none());
            assert!(!control.retains_terminal(&panel, view));
        })
        .unwrap();
}

fn linked_frame(epoch: &EpochId, revision: u64, web_url: &str) -> Frame {
    let links = [
        ("file", "file:///repo/a.ts:3"),
        ("web", web_url),
        ("retired-ide", "vscode://x"),
    ]
    .map(|(id, uri)| Link {
        id: id.into(),
        uri: uri.into(),
    });
    Frame {
        cursor: Cursor {
            epoch: epoch.clone(),
            terminal: 19,
            revision,
            viewport: 0,
        },
        size: Size {
            rows: 1,
            cols: 3,
            pixel_width: 0,
            pixel_height: 0,
        },
        metadata: Metadata {
            caret: Caret {
                row: 0,
                col: 0,
                shape: Shape::Block,
                blinking: false,
            },
            modes: 0,
            palette: vec![[0; 3]; 269],
            links: links.into(),
            title: String::new(),
            history_lines: 0,
            scrolled_lines: 0,
            selection_generation: 0,
            blocked: false,
            clipboard_requests_denied: 0,
        },
        cells: ["F", "W", "I"]
            .into_iter()
            .enumerate()
            .map(|(index, text)| Cell {
                text: text.into(),
                link: Some(index as u16),
                ..Default::default()
            })
            .collect(),
    }
}

fn destinations(frame: &Frame) -> Vec<&str> {
    frame
        .cells
        .iter()
        .map(|cell| {
            frame.metadata.links[usize::from(cell.link.unwrap())]
                .uri
                .as_str()
        })
        .collect()
}
