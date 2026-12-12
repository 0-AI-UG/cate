use super::*;
use cate_model::Axis;
use cate_protocol::terminal_screen::modes;

#[tokio::test]
async fn two_split_terminal_ptys_receive_their_own_focus_changes_and_right_only_input() {
    let mut fixture = SharedTerminal::start().await;
    let right_panel = PanelId::new("right-terminal").unwrap();
    fixture
        .a
        .submit(Batch {
            operations: vec![Operation::CreatePanel {
                id: right_panel.clone(),
                panel: panel(PanelKind::Terminal, "Right terminal", None),
                target: PlacementTarget::Split {
                    stack: DockId::new("terminal-dock").unwrap(),
                    new_stack: DockId::new("right-stack").unwrap(),
                    split: DockId::new("split-terminal").unwrap(),
                    axis: Axis::Horizontal,
                    ratio: 0.5,
                    before: false,
                },
            }],
            discard: Default::default(),
        })
        .unwrap();
    at_sequence(&mut fixture.a, 2).await;
    let node = &confirmed(&fixture.a).document.canvases[&canvas()].nodes[&terminal_node()];
    let Dock::Split { children, .. } = &node.dock else {
        panic!("the Canvas terminal node did not split");
    };
    assert!(matches!(
        children.as_slice(),
        [Dock::Stack { panels: left, .. }, Dock::Stack { panels: right, .. }]
            if left == &[terminal_panel()] && right == std::slice::from_ref(&right_panel)
    ));

    fs::write(
        fixture.workspace.join("focus.pl"),
        r#"
my ($side) = @ARGV;
open(my $events, ">:raw", "$side-focus.bin") or die $!;
binmode(STDIN);
binmode(STDOUT);
select($events); $| = 1;
select(STDOUT); $| = 1;
print "\e[?1004h\r\nFOCUS-READY-$side\r\n";
while (sysread(STDIN, my $bytes, 32)) {
    print $events $bytes;
}
"#,
    )
    .unwrap();
    let right = await_session(&mut fixture.a, &right_panel, |entry| {
        entry.state == terminal::SessionState::Idle
    })
    .await
    .id;
    let right_terminal = launched(launch_shell(&mut fixture.a, &right, 1).await);
    let right_screen = fixture.a.open_screen(right_terminal).unwrap();
    let left_screen = fixture.a_screen;
    let mut cursors = Vec::new();
    for (side, terminal, view) in [
        ("left", fixture.terminal, left_screen),
        ("right", right_terminal, right_screen),
    ] {
        wait_screen(&mut fixture.a, view, PROMPT.trim_end()).await;
        let command = format!("/bin/stty raw -echo; /usr/bin/perl focus.pl {side}\r");
        raw_input(&mut fixture.a, terminal, command.as_bytes()).await;
        let cursor = wait_screen(&mut fixture.a, view, &format!("FOCUS-READY-{side}")).await;
        let frame = fixture.a.session().screens().frame(view).unwrap();
        assert_ne!(frame.metadata.modes & modes::FOCUS_IN_OUT, 0);
        cursors.push(cursor);
    }

    let [left, right] = cursors.as_slice() else {
        unreachable!()
    };
    let left_events = fixture.workspace.join("left-focus.bin");
    let right_events = fixture.workspace.join("right-focus.bin");
    let mut send = |view, cursor: &Cursor, event| {
        assert!(
            fixture
                .a
                .terminal_event(view, cursor, event)
                .unwrap()
                .is_some()
        );
    };
    send(left_screen, left, TerminalInputEvent::Focus(true));
    send(left_screen, left, TerminalInputEvent::Focus(false));
    send(right_screen, right, TerminalInputEvent::Focus(true));
    send(right_screen, right, TerminalInputEvent::Text("R"));
    timeout(WAIT, async {
        loop {
            if fs::read(&right_events).is_ok_and(|bytes| bytes.len() >= 4)
                && fs::read(&left_events).is_ok_and(|bytes| bytes.len() >= 6)
            {
                break;
            }
            tokio::select! {
                progress = fixture.a.step() => { progress.unwrap(); }
                _ = sleep(Duration::from_millis(10)) => {}
            }
        }
    })
    .await
    .expect("both split PTYs must receive their addressed focus events");
    assert_eq!(fs::read(left_events).unwrap(), b"\x1b[I\x1b[O");
    assert_eq!(fs::read(right_events).unwrap(), b"\x1b[IR");
    fixture.finish().await;
}
