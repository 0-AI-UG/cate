//! A right click in text.

use super::{App, Element, MouseButton};
use std::fs;

impl App {
    /// Right-clicks the first letter of the line, counted from 0.
    fn right_click_line(&mut self, line: f64) {
        let editor = self.wait_element("AXTextArea", "File contents");
        let at = (editor.x + 60.0, editor.y + 10.0 + 20.0 * line);
        self.press_at(MouseButton::Right, at);
        self.wait_for("the menu of the text", |app| {
            app.find("AXMenu", "Text Menu")
        });
    }

    /// The menu's rows that can be picked.
    fn offered(&mut self) -> Vec<String> {
        let rows = self.elements().into_iter();
        rows.filter(|row: &Element| row.role == "AXMenuItem" && row.enabled)
            .map(|row| row.label)
            .collect()
    }
}

#[test]
fn a_right_click_in_the_editor_cuts_copies_and_pastes() {
    let text = "first\nsecond\n";
    let mut app = App::start("text-menu", &[("notes.txt", text)], None);
    app.edit_notes();
    app.right_click_line(0.0);
    assert_eq!(app.offered(), ["Paste", "Select All"]);
    app.click("AXMenuItem", "Select All");
    app.wait_gone("AXMenu", "Text Menu");

    app.right_click_line(1.0);
    assert_eq!(app.offered(), ["Cut", "Copy", "Paste", "Select All"]);
    app.click("AXMenuItem", "Cut");
    app.wait_file("");
    app.right_click_line(0.0);
    app.click("AXMenuItem", "Paste");
    app.wait_file(text);

    // Outside the selection the caret goes to the pointer first.
    app.key("cmd-up");
    app.key("shift-down");
    app.right_click_line(1.0);
    assert_eq!(app.offered(), ["Paste", "Select All"]);
    app.click("AXMenuItem", "Paste");
    app.wait_for("the paste in the second line", |app| {
        let editor = app.find("AXTextArea", "File contents")?;
        (editor.value.starts_with("first\n") && editor.value.len() == 2 * text.len()).then_some(())
    });
}

#[test]
fn the_menu_of_read_only_text_only_copies() {
    let mut app = App::start("text-menu-read-only", &[], None);
    // Not UTF-8, so Cate shows it and does not write it.
    fs::write(app.project().join("latin.txt"), b"caf\xe9 au lait\n").unwrap();
    app.click("AXButton", "Files");
    app.click("AXButton", "latin.txt");
    app.right_click_line(0.0);
    assert_eq!(app.offered(), ["Select All"]);
    app.click("AXMenuItem", "Select All");
    app.wait_gone("AXMenu", "Text Menu");
    app.right_click_line(0.0);
    assert_eq!(app.offered(), ["Copy", "Select All"]);
}

#[test]
fn a_right_click_in_a_plain_field_opens_no_menu() {
    let mut app = App::start("field-menu", &[("notes.txt", "")], None);
    app.click("AXButton", "Files");
    let field = app.wait_element("AXTextField", "Filter files").center();
    app.press_at(MouseButton::Right, field);
    app.wait_active("AXTextField", "Filter files");
    app.text("notes");
    app.wait_for("the field to take text", |app| {
        app.find("AXTextField", "Filter files")
            .filter(|field| field.value == "notes")
    });
    let elements = app.elements();
    assert!(elements.iter().all(|element| element.role != "AXMenu"));
    // The driver opens no native menu and notes the attempt.
    let log = fs::read_to_string(app.fixture.root().join("desktop.log")).unwrap();
    assert!(!log.contains("native menu"), "{log}");
}
