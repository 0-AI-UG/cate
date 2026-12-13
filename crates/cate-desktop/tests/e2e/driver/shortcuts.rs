//! Keys a person changed in Settings.

use super::App;

#[test]
fn saved_shortcuts_work_from_the_start_and_free_their_old_keys() {
    let saved = r#"{"customShortcuts":{
        "zoomOut":{"key":"j","command":true,"shift":false,"option":false,"control":false},
        "toggleSidebar":{"key":"y","command":true,"shift":false,"option":false,"control":false}
    }}"#;
    let device = [("shortcut-settings.json", saved)];
    let mut app = App::start_with("saved-shortcuts", &[], None, &device);
    app.key("c");
    let zoomed_to = |app: &mut App, level: &str| {
        app.wait_for(level, |app| {
            app.find("AXButton", "Reset Zoom")
                .filter(|button| button.value == level)
        });
    };
    zoomed_to(&mut app, "100%");
    app.key("cmd-j");
    zoomed_to(&mut app, "90%");
    // The old keys do nothing.
    app.key("cmd--");
    app.key("cmd-b");
    app.key("cmd-y");
    app.wait_for("the sidebar to hide", |app| {
        app.find("AXButton", "Show Sidebar")
    });
    let zoom = app.wait_element("AXButton", "Reset Zoom").value;
    assert_eq!(zoom, "90%", "Command-minus still zooms the canvas");
}
