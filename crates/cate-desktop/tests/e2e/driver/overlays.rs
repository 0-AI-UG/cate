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

impl App {
    /// The element with the keyboard, which must be in the dialog `name`.
    pub(super) fn held_by(&mut self, name: &str, after: &str) -> String {
        self.wait_for(&format!("the keyboard in {name} after {after}"), |app| {
            let elements = app.elements();
            let dialog = elements
                .iter()
                .position(|element| element.role == "AXWindow" && element.label == name)?;
            let depth = elements[dialog].depth;
            let inside = elements[dialog + 1..]
                .iter()
                .take_while(|element| element.depth > depth);
            elements[dialog..=dialog]
                .iter()
                .chain(inside)
                .filter(|element| element.focused)
                .last()
                .map(|element| format!("{} {}", element.role, element.label))
        })
    }
}

#[test]
fn tab_stays_in_each_overlay_and_the_keyboard_goes_back() {
    let mut app = App::start("overlay-tab", &[("notes.txt", "")], None);
    app.edit_notes();
    for (button, name) in [
        ("Repository", "Repository"),
        ("Usage", "Usage"),
        ("Settings", "Settings"),
        ("Open Workspace…", "Open a workspace"),
    ] {
        app.click("AXTextArea", "File contents");
        app.wait_active("AXTextArea", "File contents");
        app.click("AXButton", button);
        app.held_by(name, "opening");
        app.key("tab");
        let first = app.held_by(name, "the first Tab");
        app.key("shift-tab");
        let last = app.held_by(name, "Shift-Tab");
        assert_ne!(first, last, "{name} has one control only");
        app.key("tab");
        assert_eq!(app.held_by(name, "Tab from the end"), first);
        for step in 0..40 {
            app.key(if step < 20 { "tab" } else { "shift-tab" });
            app.held_by(name, &format!("step {step}"));
        }
        app.key("escape");
        app.wait_gone("AXWindow", name);
        app.wait_active("AXTextArea", "File contents");
    }
    app.text("typed");
    app.wait_for("the typed text", |app| {
        app.find("AXTextArea", "File contents")
            .filter(|editor| editor.value.contains("typed"))
    });
}

#[test]
fn tab_closes_a_menu_over_an_overlay_and_stays_in_the_overlay() {
    let mut app = App::start("overlay-menu-tab", &[("notes.txt", "")], None);
    app.click("AXButton", "Repository");
    for key in ["tab", "shift-tab"] {
        app.click("AXButton", "Display");
        app.wait_element("AXMenuItem", "Wrap lines");
        app.key(key);
        app.wait_gone("AXMenu", "Display");
        app.held_by("Repository", "the menu closed");
        app.key("tab");
        app.held_by("Repository", "Tab after the menu");
    }
    app.key("escape");
    app.wait_gone("AXWindow", "Repository");
}

#[test]
fn tab_stays_in_the_palette_and_in_save_as() {
    let mut app = App::start("dialog-tab", &[("notes.txt", "")], None);
    app.edit_notes();
    for (key, name) in [("cmd-k", "Command palette"), ("shift-cmd-s", "Save As")] {
        app.key(key);
        app.held_by(name, "opening");
        for step in 0..8 {
            app.key(if step < 4 { "tab" } else { "shift-tab" });
            app.held_by(name, &format!("step {step}"));
        }
        app.key("escape");
        app.wait_gone("AXWindow", name);
        app.wait_active("AXTextArea", "File contents");
    }
}

#[test]
fn the_tutorial_keeps_the_keyboard_and_return_presses_its_button() {
    let mut app = App::start("tutorial-tab", &[("notes.txt", "")], None);
    // The tour points at a canvas.
    app.key("c");
    app.wait_element("AXRadioButton", "Canvas");
    app.key("cmd-k");
    app.held_by("Command palette", "opening");
    app.text("Show Tutorial");
    app.wait_element("AXStaticText", "Show Tutorial");
    app.key("enter");
    app.wait_element("AXButton", "Skip tour");
    for button in ["Skip tour", "Next", "Skip tour"] {
        app.key("tab");
        app.wait_active("AXButton", button);
    }
    app.key("enter");
    app.wait_gone("AXButton", "Skip tour");
}
