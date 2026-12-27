//! Pages of Settings that ask the workspace's runtime.

use super::App;
use cate_model::theme::BUILT_IN;

/// The value of the open list's row named `option`.
fn marked(app: &mut App, option: &str) -> bool {
    app.wait_element("AXMenuItem", option).value == "1"
}

#[test]
fn a_settings_list_opens_at_its_value_and_is_used_by_keyboard() {
    let mut app = App::start("settings-select", &[], None);
    app.open_settings("Appearance");
    app.reach_in_settings("AXButton", "Canvas grid");
    app.click("AXButton", "Canvas grid");
    app.wait_active("AXMenuItem", "Grid lines");
    assert!(marked(&mut app, "Grid lines") && !marked(&mut app, "Dots"));
    // Under its button.
    let button = app.wait_element("AXButton", "Canvas grid");
    let menu = app.wait_element("AXMenu", "Canvas grid");
    assert!(menu.y >= button.y + button.height, "{menu:?} {button:?}");
    app.key("up");
    app.wait_active("AXMenuItem", "Dots");
    app.key("enter");
    app.wait_gone("AXMenu", "Canvas grid");
    // Down on the button opens the list too.
    app.wait_for("Tab to reach the button", |app| {
        app.key("tab");
        app.find("AXButton", "Canvas grid")
            .filter(|button| button.focused)
    });
    app.key("down");
    app.wait_active("AXMenuItem", "Dots");
    assert!(marked(&mut app, "Dots") && !marked(&mut app, "Grid lines"));
    app.key("escape");
    app.wait_gone("AXMenu", "Canvas grid");
    app.wait_active("AXButton", "Canvas grid");
}

#[test]
fn a_long_settings_list_scrolls_with_the_keyboard() {
    // With many imported themes the System choice lists more than fit.
    let themes: Vec<serde_json::Value> = (10..50)
        .map(|number| {
            let mut theme: serde_json::Value = serde_json::from_str(BUILT_IN[0]).unwrap();
            theme["id"] = format!("custom-{number}").into();
            theme["name"] = format!("Custom {number}").into();
            theme
        })
        .collect();
    let appearance = serde_json::json!({
        "activeThemeId": "system",
        "systemDarkThemeId": "graphite",
        "systemLightThemeId": "light-subtle",
        "uiScale": 1.0,
        "customThemes": themes,
    })
    .to_string();
    let mut app = App::start_with(
        "settings-long-select",
        &[],
        None,
        &[("appearance-settings.json", &appearance)],
    );
    app.open_settings("Appearance");
    app.reach_in_settings("AXButton", "Light appearance");
    app.click("AXButton", "Light appearance");
    // Up wraps from the first theme to the last.
    app.wait_for("the last theme", |app| {
        app.key("up");
        app.elements()
            .into_iter()
            .find(|element| element.focused && element.label == "Custom 49")
    });
    let menu = app.wait_element("AXMenu", "Light appearance");
    app.wait_for("the last size in view", |app| {
        let row = app
            .elements()
            .into_iter()
            .find(|element| element.role == "AXMenuItem" && element.focused)?;
        (row.label == "Custom 49" && row.y >= menu.y && row.y + row.height <= menu.y + menu.height)
            .then_some(())
    });
}
