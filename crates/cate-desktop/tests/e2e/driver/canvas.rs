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
        let mut last = None;
        app.wait_for("the canvas to stand still", |app| {
            std::thread::sleep(Duration::from_millis(150));
            let at = app.find("AXRadioButton", "Untitled")?.center();
            (last.replace(at) == Some(at)).then_some(())
        });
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
