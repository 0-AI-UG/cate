//! The canvas's own keys and controls.

use super::App;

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
