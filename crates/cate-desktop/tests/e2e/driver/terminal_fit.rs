//! The terminal's grid follows its panel.

use super::{App, DriverRequest, MouseButton, MousePhase, artifact};
use std::{fs, time::Duration};

/// Writes `rows columns` at the start and after every resize, under a full
/// screen it paints once.
pub(super) const SIZES: &str = concat!(
    "size() { /bin/stty size >> \"$HOME/sizes\"; }; trap size WINCH; ",
    "printf 'first line of the program\\r\\n'; size; ",
    "while :; do /bin/sleep 0.02; done",
);
/// Longer than the panel waits for a stable size and its terminal to answer.
const SETTLED: Duration = Duration::from_millis(400);

pub(super) fn sizes(app: &App) -> Vec<(u16, u16)> {
    let text = fs::read_to_string(app.fixture.root().join("home/sizes")).unwrap_or_default();
    text.lines()
        .filter_map(|line| {
            let (rows, columns) = line.split_once(' ')?;
            Some((rows.parse().ok()?, columns.parse().ok()?))
        })
        .collect()
}

/// The sizes the program saw, once no more arrive.
pub(super) fn settled(app: &mut App, at_least: usize) -> Vec<(u16, u16)> {
    let mut seen = app.wait_for("the program to see its size", |app| {
        Some(sizes(app)).filter(|sizes| sizes.len() >= at_least)
    });
    loop {
        std::thread::sleep(SETTLED);
        let now = sizes(app);
        if now == seen {
            return now;
        }
        seen = now;
    }
}

#[test]
fn a_terminal_in_the_window_takes_the_size_of_its_panel() {
    let mut app = App::start("terminal-fit-window", &[], Some(SIZES));
    app.click("AXButton", "Terminal");
    app.wait_element("AXButton", "Focus terminal");
    let first = settled(&mut app, 2);
    assert_eq!(first.len(), 2, "one resize to the panel: {first:?}");
    assert_eq!(first[0], (24, 80));
    let (rows, columns) = first[1];
    let body = app.wait_element("AXButton", "Focus terminal");
    // The grid fills the panel to less than one cell and its padding.
    let cell = (
        (body.width - 12.0) / f64::from(columns),
        (body.height - 12.0) / f64::from(rows),
    );
    assert!(
        (5.0..12.0).contains(&cell.0) && (12.0..24.0).contains(&cell.1),
        "{first:?} in {} x {}",
        body.width,
        body.height
    );

    app.key("cmd-b");
    let wider = settled(&mut app, 3);
    let now = app.wait_element("AXButton", "Focus terminal");
    assert_ne!(now.width, body.width);
    assert_eq!(wider.last().unwrap().0, rows);
    let expected = (now.width - 12.0) / cell.0;
    assert!((f64::from(wider.last().unwrap().1) - expected).abs() <= 1.5);

    // The Find bar takes its rows and gives them back.
    app.click("AXButton", "Focus terminal");
    app.key("cmd-f");
    let searching = settled(&mut app, wider.len() + 1);
    assert!(searching.last().unwrap().0 < rows);
    app.key("escape");
    let closed = settled(&mut app, searching.len() + 1);
    assert_eq!(closed.last(), wider.last());

    // A larger interface draws a larger font, which leaves fewer cells.
    app.key("cmd-b");
    let narrow = settled(&mut app, closed.len() + 1);
    app.open_settings("Appearance");
    app.click("AXButton", "UI scale");
    app.wait_active("AXMenuItem", "100%");
    for _ in 0..3 {
        app.key("down");
    }
    app.wait_active("AXMenuItem", "150%");
    app.key("enter");
    let larger = settled(&mut app, narrow.len() + 1);
    let (last, before) = (larger.last().unwrap(), narrow.last().unwrap());
    assert!(last.0 < before.0 && last.1 < before.1, "{larger:?}");
}

#[test]
fn a_terminal_on_the_canvas_follows_its_panel_but_not_the_zoom() {
    let mut app = App::start("terminal-fit-canvas", &[], Some(SIZES));
    // Room for the border drag beside a terminal of its default width.
    app.tall_window();
    app.key("c");
    app.click("AXButton", "Add Terminal");
    app.wait_element("AXButton", "Focus terminal");
    app.standing_still("AXRadioButton", "Terminal 1");
    let fitted = settled(&mut app, 2);
    assert_eq!(fitted.len(), 2, "one resize to the panel: {fitted:?}");

    for _ in 0..3 {
        app.click("AXButton", "Zoom Out");
        std::thread::sleep(SETTLED);
    }
    app.click("AXButton", "Reset Zoom");
    app.click("AXButton", "Zoom In");
    app.click("AXButton", "Zoom In");
    assert_eq!(settled(&mut app, 2), fitted, "the zoom keeps the grid");
    app.click("AXButton", "Reset Zoom");
    app.standing_still("AXRadioButton", "Terminal 1");

    // While the border is dragged the program sees nothing; then one resize.
    let body = app.wait_element("AXButton", "Focus terminal");
    // The resize band lies just outside the panel.
    let edge = (body.x + body.width + 4.0, body.y + body.height / 2.0);
    app.mouse(MousePhase::Down, MouseButton::Left, edge, 1);
    for step in 1..=10 {
        let at = (edge.0 + 12.0 * f64::from(step), edge.1);
        app.mouse(MousePhase::Drag, MouseButton::Left, at, 1);
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(sizes(&app), fitted);
    let end = (edge.0 + 120.0, edge.1);
    app.mouse(MousePhase::Up, MouseButton::Left, end, 1);
    let resized = settled(&mut app, 3);
    assert_eq!(resized.len(), 3, "{resized:?}");
    assert_eq!(resized[2].0, fitted[1].0);
    assert!(resized[2].1 > fitted[1].1);
}

/// The grid follows the window by itself. A command in the terminal frees it
/// of its holder, so the panel on screen takes it back.
#[test]
fn a_terminal_follows_its_window_and_takes_it_back_after_a_command() {
    let cli = artifact("CATE_E2E_CLI");
    let script = SIZES.replace(
        "while :; do",
        &format!(
            "while :; do if [ -e \"$HOME/shrink\" ]; then /bin/rm \"$HOME/shrink\"; \
             '{}' terminal resize --rows 9 --cols 40 > \"$HOME/resized\" 2>&1; fi;",
            cli.display()
        ),
    );
    let mut app = App::start("terminal-fit-command", &[], Some(&script));
    app.click("AXButton", "Terminal");
    let first = settled(&mut app, 2);
    let (rows, columns) = first[1];
    let window = app.window().unwrap();
    app.driver
        .send(&DriverRequest::Resize {
            window: window.id,
            width: window.width - 100.0,
            height: window.height,
        })
        .unwrap();
    let narrow = settled(&mut app, 3);
    assert_eq!(narrow.len(), 3, "one resize: {narrow:?}");
    assert!(narrow[2].0 == rows && narrow[2].1 < columns, "{narrow:?}");

    fs::write(app.fixture.root().join("home/shrink"), "").unwrap();
    // The program may see only the last of two sizes it got at once.
    let back = settled(&mut app, 4);
    assert_eq!(back.last(), narrow.last(), "{back:?}");
    let tab = app.wait_element("AXRadioButton", "Terminal 1").center();
    app.press_at(MouseButton::Right, tab);
    app.wait_gone("AXMenuItem", "Fit Terminal to Panel");
    app.wait_element("AXMenuItem", "Copy Panel Reference");

    // The same menu renames the tab in place.
    app.click("AXMenuItem", "Rename Panel");
    app.wait_active("AXTextField", "Panel title");
    app.key("cmd-a");
    app.text("Build output");
    app.key("enter");
    app.wait_gone("AXTextField", "Panel title");
    app.wait_element("AXRadioButton", "Build output");
    assert_eq!(settled(&mut app, 4), back);
}
