//! Canvas chrome at another interface size.

use super::{App, MouseButton};

/// The panel's content starts where its tab bar ends, and a press on the same
/// spot of the minimap moves the canvas as far at either size.
#[test]
fn tab_bars_and_minimap_follow_the_interface_size() {
    let sizes = [(1.0, r#"{"uiScale":1.0}"#), (1.5, r#"{"uiScale":1.5}"#)];
    let moved = sizes.map(|(scale, settings)| {
        let device = [("appearance-settings.json", settings)];
        let mut app = App::start_with("scale", &[], None, &device);
        app.key("c");
        if scale > 1.0 {
            // The larger toolbar has no room beside the zoom card.
            app.click("AXButton", "Toolbar");
        }
        app.click("AXButton", "Add Terminal");
        let body = app.wait_element("AXButton", "Focus terminal");
        let bar = app
            .elements()
            .into_iter()
            .filter(|element| element.role == "AXTabGroup")
            .find(|bar| bar.x == body.x)
            .expect("the tab bar of the terminal");
        assert_eq!((bar.height, bar.width), (26.0 * scale, body.width));
        assert_eq!(bar.y + bar.height, body.y);
        let tab = app.wait_element("AXRadioButton", "Terminal 1");
        assert!(tab.y >= bar.y && tab.y + tab.height <= body.y);

        app.click("AXButton", "Show minimap");
        let map = app.wait_element("AXGroup", "Minimap");
        // The card grows into the map; then within a pixel, as its line is
        // half a point wide.
        let map = app.wait_for("the map at its full size", |app| {
            let map = app.find("AXGroup", "Minimap")?;
            ((map.width - 167.0 * scale).abs() <= 0.5 && map.height == 84.0 * scale).then_some(map)
        });
        assert!(map.x + map.width <= 1100.0 && map.y + map.height <= 720.0);
        // The map draws from its top left corner, so its middle lies right of
        // the middle of the canvas; further right the terminal leaves the view.
        app.press_at(MouseButton::Left, map.center());
        app.wait_for("the canvas to move", |app| {
            let terminal = app.find("AXButton", "Focus terminal")?;
            Some(body.x - terminal.x).filter(|moved| *moved > 100.0)
        });
        let (center, _) = app.standing_still("AXButton", "Focus terminal");
        body.center().0 - center
    });
    // The taller tab bar leaves a slightly lower canvas to fit in the map.
    assert!(
        (moved[0] - moved[1]).abs() < moved[0] * 0.05,
        "the canvas moved by {moved:?}"
    );
}
