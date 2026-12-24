//! What an Editor asks before it closes or replaces a file.

use super::{App, DriverRequest, Element, MouseButton, detached::CLOSE};
use std::fs;

const QUESTION: &str = "Save changes to notes.txt?";

impl App {
    /// Every element with this role and name.
    pub(super) fn named(&mut self, role: &str, label: &str) -> Vec<Element> {
        let mut elements = self.elements();
        elements.retain(|element| element.role == role && element.label == label);
        elements
    }
}

#[test]
fn a_saved_editor_closes_without_a_question_and_save_in_the_question_writes_first() {
    let mut app = App::start("editor-close", &[("notes.txt", "first\n")], None);
    let file = app.project().join("notes.txt");
    app.edit_notes();
    app.key("cmd-w");
    // Nobody answers, so a question would keep the Editor open.
    app.wait_element("AXGroup", "Open a surface");
    assert_eq!(fs::read_to_string(&file).unwrap(), "first\n");

    app.edit_notes();
    app.key("cmd-a");
    app.text("draft \u{4e2d}\n");
    app.wait_shown("draft \u{4e2d}\n", true);
    app.key("cmd-w");
    app.wait_element("AXWindow", QUESTION);
    assert_eq!(fs::read_to_string(&file).unwrap(), "first\n");
    app.click("AXButton", "Save");
    app.wait_element("AXGroup", "Open a surface");
    assert_eq!(fs::read_to_string(&file).unwrap(), "draft \u{4e2d}\n");
}

#[test]
fn a_saved_detached_editor_closes_without_asking_to_save() {
    let mut app = App::start("detached-saved", &[("notes.txt", "first\n")], None);
    let file = app.project().join("notes.txt");
    let main = app.window().unwrap().id;
    app.edit_notes();
    app.key("cmd-a");
    app.text("main \u{4e2d}\n");
    app.key("cmd-s");
    app.wait_shown("main \u{4e2d}\n", false);
    assert_eq!(fs::read_to_string(&file).unwrap(), "main \u{4e2d}\n");

    let window = app.detach("Untitled");
    app.click("AXTextArea", "File contents");
    app.key("cmd-a");
    app.text("detached \u{fc}\n");
    app.key("cmd-s");
    app.wait_shown("detached \u{fc}\n", false);
    assert_eq!(fs::read_to_string(&file).unwrap(), "detached \u{fc}\n");
    app.driver.send(&DriverRequest::Close { window }).unwrap();
    app.wait_question(CLOSE, window, main);
    app.click("AXButton", "OK");
    app.wait_closed(window);
}

#[test]
fn save_as_onto_a_taken_name_asks_before_it_replaces() {
    const TAKEN: &str = "\u{201c}taken.txt\u{201d} already exists. Replace it?";
    let files = [("notes.txt", "first\n"), ("taken.txt", "old\n")];
    let mut app = App::start("save-as-taken", &files, None);
    let project = app.project();
    let read = |file: &str| fs::read_to_string(project.join(file)).unwrap();
    app.edit_notes();
    app.key("cmd-shift-s");
    app.wait_focused("AXTextField File name");
    app.key("cmd-a");
    app.text("taken.txt");
    let ask = |app: &mut App| {
        app.click("AXButton", "Save");
        app.wait_element("AXButton", "Replace");
        app.wait_for("the question", |app| {
            app.elements().into_iter().find(|e| e.value == TAKEN)
        });
    };
    ask(&mut app);
    app.click("AXButton", "Cancel");
    app.wait_gone("AXButton", "Replace");
    assert_eq!(read("taken.txt"), "old\n");

    // The file changes after the question, so its answer no longer counts.
    ask(&mut app);
    fs::write(project.join("taken.txt"), "newer\n").unwrap();
    app.click("AXButton", "Replace");
    app.wait_gone("AXButton", "Replace");
    app.wait_element("AXButton", "Save");
    assert_eq!(read("taken.txt"), "newer\n");

    ask(&mut app);
    app.click("AXButton", "Replace");
    app.wait_element("AXRadioButton", "taken.txt");
    app.wait_gone("AXTextField", "File name");
    assert_eq!(read("taken.txt"), "first\n");
    assert_eq!(read("notes.txt"), "first\n");
}

#[test]
fn closing_a_canvas_asks_for_each_unsaved_file_and_undo_restores_them() {
    const CANVAS: &str = "Close this canvas?";
    const FILES: [&str; 2] = ["one.txt", "two.txt"];
    let files = [("one.txt", "one\n"), ("two.txt", "two\n")];
    let mut app = App::start("canvas-unsaved", &files, None);
    let project = app.project();
    let texts = |app: &mut App| {
        let mut texts: Vec<_> = app
            .named("AXTextArea", "File contents")
            .into_iter()
            .map(|editor| editor.value)
            .collect();
        texts.sort();
        texts
    };
    app.key("c");
    app.click("AXButton", "Add Files Panel");
    app.click("AXButton", "one.txt");
    app.wait_file("one\n");
    app.click("AXTextArea", "File contents");
    app.key("cmd-a");
    app.text("draft one\n");
    app.wait_shown("draft one\n", true);
    app.click("AXButton", "Add Files Panel");
    app.wait_element("AXButton", "Create new files at position 1");
    app.key("enter");
    // The camera moves to the new panel, whose list is then the upper one.
    let mut last = None;
    let row = app.wait_for("the list of the second panel", |app| {
        std::thread::sleep(std::time::Duration::from_millis(150));
        let rows = app.named("AXButton", "two.txt");
        let row = rows.iter().map(Element::center);
        let row = row.min_by(|a, b| a.1.total_cmp(&b.1))?;
        (last.replace(row) == Some(row) && rows.len() == 2).then_some(row)
    });
    app.press_at(MouseButton::Left, row);
    let editor = app.wait_for("the second file", |app| {
        let editors = app.named("AXTextArea", "File contents");
        editors.into_iter().find(|editor| editor.value == "two\n")
    });
    app.press_at(MouseButton::Left, editor.center());
    app.key("cmd-a");
    app.text("draft two\n");
    let drafts = ["draft one\n", "draft two\n"];
    app.wait_for("both drafts", |app| (texts(app) == drafts).then_some(()));

    // The last answer decides: Cancel keeps both, Don't Save closes both.
    for last in ["Cancel", "Don't Save"] {
        let tab = app.wait_element("AXRadioButton", "Canvas").center();
        app.press_at(MouseButton::Right, tab);
        app.click("AXMenuItem", "Close Panel");
        app.wait_element("AXWindow", CANVAS);
        app.click("AXButton", "Close");
        let mut asked = Vec::new();
        for answer in ["Don't Save", last] {
            let question = app.wait_for("the question about a file", |app| {
                FILES
                    .map(|file| format!("Save changes to {file}?"))
                    .into_iter()
                    .find(|question| {
                        !asked.contains(question) && app.find("AXWindow", question).is_some()
                    })
            });
            app.click("AXButton", answer);
            app.wait_gone("AXWindow", &question);
            asked.push(question);
        }
        if last == "Cancel" {
            app.wait_for("both drafts", |app| (texts(app) == drafts).then_some(()));
        }
    }
    app.wait_element("AXGroup", "Open a surface");
    app.key("cmd-z");
    app.wait_for("both files", |app| {
        (texts(app) == ["one\n", "two\n"]).then_some(())
    });
    for (file, text) in files {
        assert_eq!(fs::read_to_string(project.join(file)).unwrap(), text);
    }
}

/// Not built yet: the Editor has no such button for an HTML file.
#[test]
#[ignore = "gap: editor-html-browser-handoff"]
fn escape_from_open_in_browser_keeps_the_editor() {
    const PLACE: &str = "Create new browser at position 1";
    const PAGE: &str = "<!doctype html><p>page</p>\n";
    let mut app = App::start("open-in-browser", &[("page.html", PAGE)], None);
    app.key("c");
    app.click("AXButton", "Add Files Panel");
    app.click("AXButton", "page.html");
    app.wait_file(PAGE);
    app.click("AXButton", "Open in browser");
    app.wait_element("AXButton", PLACE);
    app.key("escape");
    app.wait_gone("AXButton", PLACE);
    app.wait_file(PAGE);
    assert!(app.find("AXTextField", "Web address").is_none());
}
