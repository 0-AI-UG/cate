//! The dialogs over the workspace window.

use super::App;

#[test]
fn an_overlay_keeps_the_keyboard_until_escape_closes_it() {
    let mut app = App::start("overlays", &[("notes.txt", "")], None);
    for name in ["Repository", "Usage", "Settings"] {
        app.click("AXButton", name);
        app.wait_for(name, |app| app.find("AXWindow", name));
        // The window behind would open a Canvas.
        app.key("c");
        app.key("escape");
        app.wait_gone("AXWindow", name);
        assert!(
            app.find("AXGroup", "Open a surface").is_some(),
            "a key reached the window behind {name}"
        );
    }
    app.key("c");
    app.wait_gone("AXGroup", "Open a surface");
}
