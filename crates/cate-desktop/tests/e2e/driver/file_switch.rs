//! A click in the file tree beside an open file.

use super::App;
use std::fs;

impl App {
    pub(super) fn wait_file(&mut self, text: &str) {
        self.wait_for(&format!("the Editor to show {text:?}"), |app| {
            let mut editors = app.elements().into_iter();
            editors.find(|editor| editor.label == "File contents" && editor.value == text)
        });
    }

    fn type_draft(&mut self, text: &str) {
        self.click("AXTextArea", "File contents");
        self.key("cmd-up");
        self.text(text);
    }

    fn tabs(&mut self) -> usize {
        self.elements()
            .iter()
            .filter(|element| element.role == "AXRadioButton")
            .count()
    }
}

#[test]
fn a_click_switches_the_file_in_place_and_asks_about_unsaved_text() {
    const QUESTION: &str = "Save changes to notes.txt?";
    let files = [("notes.txt", "notes\n"), ("other.txt", "other\n")];
    let mut app = App::start("file-switch", &files, None);
    let notes = app.project().join("notes.txt");
    app.edit_notes();
    app.wait_element("AXButton", "other.txt");
    let tabs = app.tabs();

    app.click("AXButton", "other.txt");
    app.wait_file("other\n");
    app.wait_element("AXRadioButton", "other.txt");
    // The keyboard stays in the tree, on the row clicked last.
    app.key("up");
    app.key("enter");
    app.wait_file("notes\n");
    app.click("AXButton", "other.txt");
    app.wait_file("other\n");
    app.click("AXButton", "notes.txt");
    app.wait_file("notes\n");

    app.type_draft("kept ");
    app.wait_file("kept notes\n");
    app.click("AXButton", "other.txt");
    app.wait_for("the question", |app| app.find("AXStaticText", QUESTION));
    app.click("AXButton", "Cancel");
    app.wait_gone("AXStaticText", QUESTION);
    app.wait_file("kept notes\n");
    assert_eq!(fs::read_to_string(&notes).unwrap(), "notes\n");

    app.click("AXButton", "other.txt");
    app.click("AXButton", "Save");
    app.wait_file("other\n");
    assert_eq!(fs::read_to_string(&notes).unwrap(), "kept notes\n");

    app.click("AXButton", "notes.txt");
    app.wait_file("kept notes\n");
    app.type_draft("lost ");
    app.wait_file("lost kept notes\n");
    app.click("AXButton", "other.txt");
    app.click("AXButton", "Don't Save");
    app.wait_file("other\n");
    app.click("AXButton", "notes.txt");
    app.wait_file("kept notes\n");
    assert_eq!(fs::read_to_string(&notes).unwrap(), "kept notes\n");
    assert_eq!(app.tabs(), tabs, "no click opened another tab");
}
