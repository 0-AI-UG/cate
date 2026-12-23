//! Selecting and copying more of a terminal than its panel shows.

use super::{App, DriverRequest, MouseButton, MousePhase};
use std::{fs, time::Duration};

const LINES: u32 = 300;
/// Prints numbered lines, then keeps what is pasted.
const PROGRAM: &str = "i=1; while [ $i -le 300 ]; do echo line-$i; i=$((i+1)); done; \
     exec /bin/cat > \"$HOME/pasted\"";

/// Copies the selection and pastes it into the program until `complete` holds
/// for the line numbers that arrived. A paste may straddle two tries.
fn copy_and_paste(app: &mut App, complete: impl Fn(&[u32]) -> bool) {
    let file = app.fixture.root().join("home/pasted");
    app.key("cmd-c");
    app.wait_for("the copied lines", |app| {
        fs::write(&file, "").unwrap();
        std::thread::sleep(Duration::from_millis(300));
        app.key("cmd-v");
        app.text("\n");
        std::thread::sleep(Duration::from_millis(700));
        let text = fs::read_to_string(&file).ok()?;
        let lines: Vec<u32> = text
            .split_whitespace()
            .filter_map(|line| line.trim_matches('\0').strip_prefix("line-")?.parse().ok())
            .collect();
        complete(&lines).then_some(())
    });
}

/// Whether `count` lines in a row arrived in order, the last one `last`.
fn in_order(lines: &[u32], count: usize, last: Option<u32>) -> bool {
    lines.windows(count).any(|run| {
        run.windows(2).all(|pair| pair[1] == pair[0] + 1)
            && last.is_none_or(|last| run.last() == Some(&last))
    })
}

#[test]
fn a_selection_reaches_beyond_the_screen_and_survives_scrolling() {
    let mut app = App::start("terminal-selection", &[], Some(PROGRAM));
    app.click("AXButton", "Terminal");
    app.click("AXButton", "Focus terminal");
    std::thread::sleep(Duration::from_secs(1));

    // Held above the rows, a drag scrolls and selects on.
    let body = app.wait_element("AXButton", "Focus terminal");
    let x = body.x + 10.0;
    // Right of the text, so its last line is copied whole.
    let start = (x + 200.0, body.y + body.height / 2.0);
    app.mouse(MousePhase::Move, MouseButton::Left, start, 0);
    app.mouse(MousePhase::Down, MouseButton::Left, start, 1);
    app.mouse(MousePhase::Drag, MouseButton::Left, (x, body.y + 10.0), 1);
    // The next step leaves the terminal, which follows it from its next frame.
    std::thread::sleep(Duration::from_millis(200));
    app.mouse(MousePhase::Drag, MouseButton::Left, (x, body.y - 40.0), 1);
    std::thread::sleep(Duration::from_secs(1));
    app.mouse(MousePhase::Up, MouseButton::Left, (x, body.y - 40.0), 1);
    // Back at the live screen the selection is still there.
    let window = app.window().unwrap().id;
    let (x, y) = body.center();
    app.driver
        .send(&DriverRequest::Wheel {
            window,
            x,
            y,
            notches: -200,
        })
        .unwrap();
    std::thread::sleep(Duration::from_millis(500));
    // Twice the rows the panel can show.
    let more = 2 * (body.height / 12.0) as usize;
    copy_and_paste(&mut app, |lines| in_order(lines, more, None));

    // Everything the terminal holds, from its first line.
    app.key("cmd-a");
    copy_and_paste(&mut app, |lines| {
        in_order(lines, LINES as usize, Some(LINES))
    });
}
