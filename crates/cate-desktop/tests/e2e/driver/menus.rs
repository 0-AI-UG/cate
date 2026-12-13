//! Menus used by keyboard.

use super::{App, MouseButton};

impl App {
    /// Waits until this element has the keyboard.
    pub(super) fn wait_active(&mut self, role: &str, label: &str) {
        self.wait_for(&format!("the focus on the {role} {label}"), |app| {
            app.find(role, label).filter(|element| element.focused)
        });
    }

    pub(super) fn wait_gone(&mut self, role: &str, label: &str) {
        self.wait_for(&format!("no {role} named {label}"), |app| {
            app.find(role, label).is_none().then_some(())
        });
    }
}

#[test]
fn files_row_menu_is_used_by_keyboard_and_gives_the_focus_back() {
    let mut app = App::start("files-menu", &[("notes.txt", ""), ("other.txt", "")], None);
    app.click("AXButton", "Files");
    let row = app.wait_element("AXButton", "other.txt");
    // A gap between rows would open the folder's menu instead.
    assert_eq!(row.height, 28.0);
    let at = row.center();
    app.press_at(MouseButton::Right, at);
    app.wait_element("AXMenuItem", "Open");
    app.key("down");
    app.wait_active("AXMenuItem", "Open");
    app.key("escape");
    app.wait_gone("AXMenu", "other.txt Menu");

    app.press_at(MouseButton::Right, at);
    app.wait_element("AXMenuItem", "Delete");
    app.key("up");
    app.wait_active("AXMenuItem", "Delete");
    app.key("up");
    app.wait_active("AXMenuItem", "Copy Name");
    app.key("down");
    app.key("enter");
    app.wait_element("AXButton", "Confirm Delete other.txt");
    app.wait_gone("AXMenu", "other.txt Menu");
    app.click("AXButton", "Cancel Delete");
    app.wait_gone("AXButton", "Cancel Delete");

    // The tree has the keyboard again.
    app.press_at(MouseButton::Right, at);
    app.wait_element("AXMenuItem", "Open");
    app.key("escape");
    app.wait_gone("AXMenu", "other.txt Menu");
    app.key("down");
    app.key("enter");
    app.wait_element("AXTextArea", "File contents");
}
