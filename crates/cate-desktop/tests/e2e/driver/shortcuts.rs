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

#[test]
fn changed_selection_keys_select_and_delete_every_panel() {
    let saved = r#"{"customShortcuts":{
        "selectAllNodes":{"key":"j","command":true,"shift":false,"option":false,"control":false},
        "deleteSelection":{"key":"u","command":true,"shift":false,"option":false,"control":false}
    }}"#;
    let device = [("shortcut-settings.json", saved)];
    let mut app = App::start_with("selection-keys", &[], None, &device);
    app.key("c");
    app.click("AXButton", "Add Files Panel");
    app.wait_element("AXTextField", "Filter files");
    app.click("AXButton", "Add Browser Panel");
    app.wait_element("AXButton", "Create new browser at position 1");
    app.key("enter");
    app.wait_active("AXTextField", "Web address");
    // Escape gives the keyboard back to the canvas.
    app.wait_for("the address field to lose the keyboard", |app| {
        app.key("escape");
        app.find("AXTextField", "Web address")
            .filter(|field| !field.focused)
    });
    // Once more clears the selection.
    app.key("escape");
    // Neither old key does anything.
    app.key("cmd-a");
    app.key("cmd-u");
    app.key("cmd-j");
    app.key("backspace");
    app.wait_element("AXTextField", "Filter files");
    app.wait_element("AXTextField", "Web address");
    app.key("cmd-u");
    app.wait_active("AXButton", "OK");
    app.key("enter");
    app.wait_gone("AXTextField", "Filter files");
    app.wait_gone("AXTextField", "Web address");
}
