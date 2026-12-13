//! The canvas's own keys and controls.

use super::App;
use std::time::Duration;

/// Waits until the zoom card shows this percent.
fn zoomed_to(app: &mut App, percent: &str) {
    app.wait_for(percent, |app| {
        app.find("AXButton", "Reset Zoom")
            .filter(|button| button.value == percent)
    });
}

#[test]
fn zoom_steps_by_ten_percent_and_stops_at_its_limits() {
    let mut app = App::start("zoom-steps", &[], None);
    app.key("c");
    zoomed_to(&mut app, "100%");
    for percent in ["90%", "80%", "70%", "60%", "50%", "40%", "30%", "30%"] {
        app.click("AXButton", "Zoom Out");
        zoomed_to(&mut app, percent);
    }
    app.click("AXButton", "Zoom In");
    zoomed_to(&mut app, "40%");
    app.key("cmd--");
    zoomed_to(&mut app, "30%");
    app.click("AXButton", "Reset Zoom");
    for step in 11..=30 {
        zoomed_to(&mut app, &format!("{}%", (step - 1) * 10));
        app.click("AXButton", "Zoom In");
    }
    app.click("AXButton", "Zoom In");
    zoomed_to(&mut app, "300%");
}

/// Where the tab `name` is once the canvas no longer moves.
fn standing_still(app: &mut App, name: &str) -> (f64, f64) {
    let mut last = None;
    app.wait_for("the canvas to stand still", |app| {
        std::thread::sleep(Duration::from_millis(150));
        let at = app.find("AXRadioButton", name)?.center();
        (last.replace(at) == Some(at)).then_some(at)
    })
}

/// Like Electron: a focused Browser on the start page has the keyboard in its
/// address field, and arrow navigation only selects it.
#[test]
fn going_back_to_a_start_page_puts_the_keyboard_in_its_address_field() {
    let mut app = App::start("browser-return", &[], None);
    app.key("c");
    app.click("AXButton", "Add Browser Panel");
    app.wait_active("AXTextField", "Web address");
    app.click("AXButton", "Add Files Panel");
    app.wait_element("AXButton", "Create new files at position 1");
    app.key("enter");
    app.wait_element("AXTextField", "Filter files");
    type Way = (&'static str, fn(&mut App));
    let ways: [Way; 4] = [
        ("a press on its tab", |app| {
            app.click("AXRadioButton", "Browser");
        }),
        ("Next Panel", |app| app.key("ctrl-tab")),
        ("Enter on the selected panel", |app| {
            app.key("cmd-down");
            app.key("enter");
        }),
        ("Reveal", |app| app.click("AXButton", "Reveal Browser")),
    ];
    for (way, back) in ways {
        // Both panels in view. The canvas glides there, so a press waits
        // until the panels stand still.
        app.key("cmd-1");
        standing_still(&mut app, "Untitled");
        app.click("AXRadioButton", "Untitled");
        app.wait_for("the address field to lose the keyboard", |app| {
            app.find("AXTextField", "Web address")
                .filter(|field| !field.focused)
        });
        back(&mut app);
        app.wait_for(&format!("{way} to focus the address field"), |app| {
            app.find("AXTextField", "Web address")
                .filter(|field| field.focused)
        });
    }
}

#[test]
fn a_pan_key_moves_the_canvas_by_one_hundred_and_twenty_points() {
    let mut app = App::start("pan-keys", &[], None);
    app.key("c");
    app.click("AXButton", "Add Files Panel");
    app.wait_element("AXTextField", "Filter files");
    // The canvas itself has the keyboard, and 120 points at any zoom.
    app.key("escape");
    app.click("AXButton", "Zoom Out");
    zoomed_to(&mut app, "90%");
    let start = standing_still(&mut app, "Untitled");
    let keys = [
        ("shift-right", (-120.0, 0.0)),
        ("shift-down", (-120.0, -120.0)),
        ("shift-left", (0.0, -120.0)),
        ("shift-up", (0.0, 0.0)),
    ];
    for (key, (x, y)) in keys {
        app.key(key);
        app.wait_for(&format!("{key} to pan"), |app| {
            let at = app.find("AXRadioButton", "Untitled")?.center();
            ((at.0 - start.0 - x).abs() < 1.0 && (at.1 - start.1 - y).abs() < 1.0).then_some(())
        });
    }
}

/// Electron enlarges up to 300%, with 60 points around the panels.
#[test]
fn zoom_to_fit_enlarges_a_small_panel() {
    let mut app = App::start("zoom-to-fit", &[], None);
    app.key("c");
    app.click("AXButton", "Add Files Panel");
    app.wait_element("AXTextField", "Filter files");
    app.key("escape");
    // With one panel, and then with none selected, both keys show the same.
    for clear in [false, true] {
        if clear {
            app.key("escape");
        }
        for key in ["cmd-1", "cmd-2"] {
            app.click("AXButton", "Reset Zoom");
            zoomed_to(&mut app, "100%");
            app.key(key);
            zoomed_to(&mut app, "110%");
        }
    }
}
