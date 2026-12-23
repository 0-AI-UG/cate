//! Pages of Settings that ask the workspace's runtime.

use super::App;

#[test]
fn availability_changes_and_a_skill_reinstall_says_how_it_ended() {
    let mut app = App::start("workspace-settings", &[], None);
    app.click("AXButton", "Settings");
    app.click("AXButton", "Runtime settings");
    app.click("AXButton", "Power");
    app.click("AXButton", "After closing: Stop it");
    for choice in ["Stop it", "Finish running work"] {
        app.wait_element("AXMenuItem", choice);
    }
    // A Mac sleeps on its own, so staying available is not recommended.
    app.click("AXMenuItem", "Keep available");
    app.wait_element("AXButton", "After closing: Keep available");

    app.click("AXButton", "Agents settings");
    app.click("AXButton", "CLI");
    app.click("AXButton", "Reinstall skill");
    // The fixture engine carries no bundled skills.
    app.wait_for("the outcome", |app| {
        app.elements().into_iter().find(|element| {
            element.label == "Could not reinstall the skill: bundled skill is unavailable."
        })
    });
    app.wait_element("AXButton", "Reinstall skill");
}

/// The value of the open list's row named `option`.
fn marked(app: &mut App, option: &str) -> bool {
    app.wait_element("AXMenuItem", option).value == "1"
}

#[test]
fn a_settings_list_opens_at_its_value_and_is_used_by_keyboard() {
    let mut app = App::start("settings-select", &[], None);
    app.click("AXButton", "Settings");
    app.click("AXButton", "Device Layout settings");
    app.click("AXButton", "Canvas");
    app.click("AXButton", "Grid style");
    app.wait_active("AXMenuItem", "Grid lines");
    assert!(marked(&mut app, "Grid lines") && !marked(&mut app, "Dots"));
    // Under its button.
    let button = app.wait_element("AXButton", "Grid style");
    let menu = app.wait_element("AXMenu", "Grid style");
    assert!(menu.y >= button.y + button.height, "{menu:?} {button:?}");
    app.key("up");
    app.wait_active("AXMenuItem", "Dots");
    app.key("enter");
    app.wait_gone("AXMenu", "Grid style");
    // Down on the button opens the list too.
    app.wait_for("Tab to reach the button", |app| {
        app.key("tab");
        app.find("AXButton", "Grid style")
            .filter(|button| button.focused)
    });
    app.key("down");
    app.wait_active("AXMenuItem", "Dots");
    assert!(marked(&mut app, "Dots") && !marked(&mut app, "Grid lines"));
    app.key("escape");
    app.wait_gone("AXMenu", "Grid style");
    app.wait_active("AXButton", "Grid style");
}

#[test]
fn a_long_settings_list_scrolls_with_the_keyboard() {
    let mut app = App::start("settings-long-select", &[], None);
    app.click("AXButton", "Settings");
    app.click("AXButton", "Device Tools settings");
    app.click("AXButton", "Editor font size");
    app.wait_active("AXMenuItem", "12");
    // Up wraps from the first size, 8, to the last.
    for _ in 8..=12 {
        app.key("up");
    }
    let menu = app.wait_element("AXMenu", "Editor font size");
    app.wait_for("the last size in view", |app| {
        let row = app
            .elements()
            .into_iter()
            .find(|element| element.role == "AXMenuItem" && element.focused)?;
        (row.label == "32" && row.y >= menu.y && row.y + row.height <= menu.y + menu.height)
            .then_some(())
    });
}
