//! Keys a person changed in Settings.

use super::{App, MouseButton};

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

/// Records Command-R for the action `name`, which shows `key` now.
fn record(app: &mut App, name: &str, key: &str) {
    let row = format!("{name} shortcut {key}");
    let button = app.wait_for(&row, |app| app.find_in(&row, "AXButton", key));
    app.press_at(MouseButton::Left, button.center());
    app.wait_element("AXButton", "Press keys…");
    app.key("cmd-r");
    app.wait_element("AXGroup", &format!("{name} shortcut ⌘R"));
}

#[test]
fn a_recorded_shortcut_names_the_action_that_has_it_and_clears_it_there() {
    let mut app = App::start("shortcut-conflict", &[], None);
    app.key("cmd-,");
    // The search finds the rows from the page that opens first.
    app.click("AXTextField", "Search settings");
    app.text("panel");
    app.click("AXButton", "Shortcuts");
    // New Files Panel gets the key of Rename Panel.
    record(&mut app, "New Files Panel", "⌘N");
    app.wait_for("the notice", |app| {
        app.elements()
            .into_iter()
            .find(|element| element.label == "Also bound to Rename Panel")
    });
    app.click("AXButton", "Clear there");
    app.wait_element("AXGroup", "Rename Panel shortcut None");
    app.wait_gone("AXButton", "Clear there");
    app.wait_element("AXGroup", "New Files Panel shortcut ⌘R");
    // Two others have the key: one button takes it from both.
    let shortcuts = [("Rename Panel", "None"), ("Close Panel", "⌘W")];
    for (name, key) in shortcuts {
        record(&mut app, name, key);
    }
    app.wait_for("both names in the notice", |app| {
        app.elements()
            .into_iter()
            .find(|element| element.label == "Also bound to New Files Panel, Rename Panel")
    });
    app.click("AXButton", "Clear those");
    app.wait_element("AXGroup", "New Files Panel shortcut None");
    app.wait_element("AXGroup", "Rename Panel shortcut None");
    app.wait_element("AXGroup", "Close Panel shortcut ⌘R");
}

/// The shared page zoom the Browser menu shows. The menu stays closed.
fn page_zoom(app: &mut App, level: &str) {
    app.click("AXButton", "Browser menu");
    app.wait_for(level, |app| {
        app.find("AXButton", "Reset zoom")
            .filter(|button| button.value == level)
    });
    app.key("escape");
    app.wait_gone("AXButton", "Reset zoom");
}

#[test]
fn the_zoom_keys_zoom_the_page_of_a_focused_browser_and_not_the_canvas() {
    let mut app = App::start("page-zoom-keys", &[], None);
    app.click("AXButton", "Canvas");
    app.click("AXButton", "Add Browser Panel");
    app.wait_active("AXTextField", "Web address");
    app.key("cmd--");
    page_zoom(&mut app, "90%");
    let canvas = app.wait_element("AXButton", "Reset Zoom").value;
    assert_eq!(canvas, "100%", "Command-minus zoomed the canvas");
    app.key("cmd-+");
    page_zoom(&mut app, "100%");
    app.key("cmd-+");
    page_zoom(&mut app, "110%");
    app.key("cmd-0");
    page_zoom(&mut app, "100%");
    // Faster than the view draws them.
    for _ in 0..3 {
        app.key("cmd-+");
    }
    page_zoom(&mut app, "150%");
}
