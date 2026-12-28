//! Command-click on a link a terminal shows.

use super::{App, MouseButton};
use std::time::Duration;

const LOCAL: &str = "http://127.0.0.1:9/local";
/// Discard-only (RFC 6666): it belongs to no computer.
const FAR: &str = "http://[100::1]/far";
const QUESTION: &str = "Open link";

/// Clicks the link in this row of the terminal with these keys held.
fn follow(app: &mut App, row: f64, held: &str) {
    // A terminal is named after the program it runs.
    app.click("AXButton", "Reveal sleep");
    app.standing_still("AXButton", "Focus terminal");
    let screen = app.wait_element("AXButton", "Focus terminal");
    let at = (screen.x + 9.0, screen.y + 13.0 + row * 14.0);
    app.click_with(held, MouseButton::Left, at);
}

/// The Browsers on the canvas that show this address.
fn browsers(app: &mut App, address: &str) -> usize {
    let elements = app.elements();
    let fields = elements
        .iter()
        .filter(|element| element.label == "Web address" && element.value == address);
    fields.count()
}

/// The canvas asks for the place of a new Browser beside other panels.
fn place(app: &mut App, address: &str, count: usize) {
    app.wait_element("AXButton", "Create new browser at position 1");
    app.key("1");
    app.wait_gone("AXButton", "Create new browser at position 1");
    // Only panels in view are drawn.
    app.wait_for(&format!("{count} Browsers at {address}"), |app| {
        app.key("cmd-1");
        (browsers(app, address) == count).then_some(())
    });
    // The rows of the terminal are clicked at their size at 100%.
    app.zoom_to(100);
}

fn asks_for_a_place(app: &mut App) -> bool {
    app.find("AXButton", "Create new browser at position 1")
        .is_some()
}

#[test]
fn a_local_link_opens_in_cate_and_an_outside_one_asks_once() {
    let script = format!(
        "link() {{ printf '\\033]8;;%s\\033\\\\a link to follow\\033]8;;\\033\\\\\\r\\n\\r\\n\\r\\n' \"$1\"; }}; \
         printf '\\033[38;2;0;255;0m'; link {LOCAL}; link '{FAR}'; exec /bin/sleep 600"
    );
    let mut app = App::start("terminal-links", &[], Some(&script));
    app.click("AXButton", "Canvas");
    app.click("AXButton", "Add Terminal");
    app.wait_drawn(2);
    follow(&mut app, 0.0, "cmd");
    place(&mut app, LOCAL, 1);

    // Shift is for the system browser and asks nothing.
    follow(&mut app, 3.0, "cmd-shift");
    app.expect_outside(&format!("open {FAR}"));
    assert!(app.find("AXWindow", QUESTION).is_none());

    follow(&mut app, 3.0, "cmd");
    app.wait_element("AXWindow", QUESTION);
    app.click("AXButton", "Cancel");
    app.wait_gone("AXWindow", QUESTION);
    // Time for a Browser, which must not come.
    std::thread::sleep(Duration::from_millis(500));
    assert!(!asks_for_a_place(&mut app));
    assert_eq!(browsers(&mut app, FAR), 0);

    follow(&mut app, 3.0, "cmd");
    app.wait_element("AXWindow", QUESTION);
    app.wait_element("AXButton", "In System Browser");
    app.click("AXButton", "In Cate");
    place(&mut app, FAR, 1);

    follow(&mut app, 3.0, "cmd");
    app.wait_for("the place of the next Browser", |app| {
        assert!(app.find("AXWindow", QUESTION).is_none(), "it asked again");
        asks_for_a_place(app).then_some(())
    });
    place(&mut app, FAR, 2);
}
