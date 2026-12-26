//! The labels controls show while the pointer rests on them.

use super::{App, DriverRequest, Element, MouseButton, MousePhase};

use std::time::Duration;

/// Longer than a label takes to show.
const REST: Duration = Duration::from_millis(600);

impl App {
    pub(super) fn point_at(&mut self, at: (f64, f64)) {
        self.mouse(MousePhase::Move, MouseButton::Left, at, 0);
    }

    pub(super) fn label(&mut self) -> Option<Element> {
        let elements = self.elements();
        elements
            .into_iter()
            .find(|element| element.subrole == LABEL)
    }

    /// Rests on this button until it shows `label`, and gives both places.
    pub(super) fn wait_label(&mut self, button: &str, label: &str) -> (Element, Element) {
        let mut at = None;
        let mut moved = std::time::Instant::now();
        let mut aside = 0.0;
        self.wait_for(&format!("the label {label}"), |app| {
            let control = app.find("AXButton", button)?;
            // A press or a new size may still move it. A label waits for the
            // pointer to move over the button once that is done.
            let (x, y) = control.center();
            let still = moved.elapsed() < std::time::Duration::from_millis(900);
            if at.replace((x, y)) != Some((x, y)) || !still {
                aside = if still { 0.0 } else { 1.0 - aside };
                app.point_at((x + aside, y));
                moved = std::time::Instant::now();
            }
            let shown = app.label().filter(|shown| shown.label == label)?;
            Some((control, shown))
        })
    }

    pub(super) fn wait_no_label(&mut self) {
        self.wait_for("no label", |app| app.label().is_none().then_some(()));
    }

    pub(super) fn resize(&mut self, width: f64, height: f64) {
        let window = self.window().unwrap().id;
        let resize = DriverRequest::Resize {
            window,
            width,
            height,
        };
        self.driver.send(&resize).unwrap();
        self.wait_for("the new size", |app| {
            let now = app.window()?;
            (now.width == width && now.height == height).then_some(())
        });
    }
}

/// What macOS calls a tooltip.
const LABEL: &str = "AXUserInterfaceTooltip";

#[test]
fn a_label_shows_on_rest_with_its_key_and_goes_with_the_pointer() {
    let mut app = App::start("hover-label", &[], None);
    app.key("c");
    let (tool, label) = app.wait_label("Select Tool", "Select tool \u{2303} SPACE");
    assert_eq!(tool.help, "Select tool");
    assert!((label.center().0 - tool.center().0).abs() < 1.0);
    assert!((label.y + label.height - (tool.y - 4.0)).abs() < 1.0);

    let away = (tool.center().0, tool.y - 200.0);
    app.point_at(away);
    app.wait_no_label();

    // A press says it too: no label until the pointer comes again.
    app.wait_label("Select Tool", "Select tool \u{2303} SPACE");
    app.press_at(MouseButton::Left, tool.center());
    app.wait_no_label();
    app.point_at((tool.center().0 + 2.0, tool.center().1));
    std::thread::sleep(REST);
    assert!(app.label().is_none(), "the label came back after a press");
    app.point_at(away);
    std::thread::sleep(REST);
    app.wait_label("Hand Tool", "Hand tool \u{2303} SPACE");

    app.key("escape");
    app.wait_no_label();
    app.point_at((tool.center().0 + 2.0, tool.center().1));
    std::thread::sleep(REST);
    assert!(app.label().is_none(), "the label came back after Escape");
}

/// The label of the tool button after `change` in the shortcut settings.
fn tool_label_after(app: &mut App, change: impl FnOnce(&mut App), label: &str) {
    app.key("cmd-,");
    app.click("AXTextField", "Search settings");
    app.text("toggle select");
    app.click("AXButton", "Shortcuts");
    change(app);
    // The first Escape clears the search.
    app.key("escape");
    app.key("escape");
    app.wait_gone("AXWindow", "Settings");
    app.wait_label("Select Tool", label);
    app.point_at((600.0, 300.0));
    app.wait_no_label();
}

#[test]
fn the_key_in_a_label_follows_the_shortcut_settings() {
    let mut app = App::start("hover-shortcut", &[], None);
    app.key("c");
    let press = |app: &mut App, key: &str, button: &str| {
        let row = format!("Toggle Select / Hand Tool shortcut {key}");
        let button = app.wait_for(&row, |app| app.find_in(&row, "AXButton", button));
        app.press_at(MouseButton::Left, button.center());
    };
    let record = |app: &mut App| {
        press(app, "\u{2303}Space", "\u{2303}Space");
        app.wait_element("AXButton", "Press keys\u{2026}");
        app.key("cmd-shift-j");
        app.wait_element(
            "AXGroup",
            "Toggle Select / Hand Tool shortcut \u{21e7}\u{2318}J",
        );
    };
    tool_label_after(&mut app, record, "Select tool \u{21e7} \u{2318} J");
    let clear = |app: &mut App| {
        press(app, "\u{21e7}\u{2318}J", "Disable shortcut");
        app.wait_element("AXGroup", "Toggle Select / Hand Tool shortcut None");
    };
    tool_label_after(&mut app, clear, "Select tool");
}

#[test]
fn a_label_shows_at_once_where_tab_brings_the_keyboard_and_follows_the_window() {
    let mut app = App::start("hover-keyboard", &[], None);
    app.key("cmd-,");
    app.wait_element("AXWindow", "Settings");
    let mut presses = 0;
    let label = loop {
        app.key("tab");
        if let Some(label) = app.label() {
            break label;
        }
        presses += 1;
        assert!(presses < 60, "Tab never reached a control with a label");
    };
    let focused = |app: &mut App| app.elements().into_iter().find(|element| element.focused);
    let control = focused(&mut app).expect("the focused control");
    assert_eq!(control.help, label.label);
    let beside = |control: &Element, label: &Element| {
        let below = label.y - (control.y + control.height);
        let above = control.y - (label.y + label.height);
        (below - 4.0).abs() < 1.0 || (above - 4.0).abs() < 1.0
    };
    assert!(beside(&control, &label), "{control:?} {label:?}");
    app.resize(1000.0, 640.0);
    app.wait_for("the label beside the moved control", |app| {
        let (now, label) = (focused(app)?, app.label()?);
        let moved = now.center() != control.center();
        (moved && beside(&now, &label)).then_some(())
    });
    app.key("escape");
    app.wait_no_label();
}

#[test]
fn a_label_turns_where_there_is_room_and_stays_in_the_window() {
    let mut app = App::start("hover-edges", &[], None);
    app.key("c");
    let minimap = "Show minimap \u{21e7} \u{2318} M";
    let (toggle, label) = app.wait_label("Show minimap", minimap);
    // Below the button is no room.
    assert!((label.y + label.height - (toggle.y - 4.0)).abs() < 1.0);
    assert!(label.x + label.width <= 1100.0 - 8.0);
    let (hide, label) = app.wait_label("Hide Sidebar", "Hide Sidebar");
    assert!((label.y - (hide.y + hide.height + 4.0)).abs() < 1.0);
    assert!(label.x >= 8.0);
}

#[test]
fn tab_bars_say_what_their_buttons_do_and_why_a_split_is_not_possible() {
    let mut app = App::start("hover-tabs", &[], None);
    app.key("c");
    app.wait_label("New Tab", "New Tab");
    app.wait_label("Split Right", "Split right \u{2318} \\");
    app.wait_label("Close panel", "Close panel \u{2318} W");
    app.resize(620.0, 600.0);
    app.wait_label("Split Right", "Not enough space to split");
    app.resize(1100.0, 720.0);

    app.click("AXButton", "Add Files Panel");
    app.wait_element("AXTextField", "Filter files");
    app.standing_still("AXTextField", "Filter files");
    app.wait_label("Lock", "Lock");
    app.wait_label("Move into Dock", "Move into Dock");
    app.click("AXButton", "Lock");
    app.point_at((600.0, 60.0));
    app.wait_label("Unlock", "Unlock");
}
