//! Command-S while the typing goes on.

use super::App;
use std::{
    fs,
    time::{Duration, Instant},
};

impl App {
    /// Waits until the Editor shows `text`, unsaved or not. Save is named
    /// among its shortcuts only while there is something to save.
    pub(super) fn wait_shown(&mut self, text: &str, unsaved: bool) {
        self.wait_for(&format!("the Editor to show {text:?}"), |app| {
            let elements = app.elements();
            let value = |label: &str| {
                elements
                    .iter()
                    .find(|element| element.label == label)
                    .map(|element| element.value.as_str())
            };
            (value("File contents") == Some(text)
                && value("Editor shortcuts")?.contains("Save") == unsaved)
                .then_some(())
        });
    }
}

#[test]
fn typing_right_after_command_s_is_not_saved_and_not_lost() {
    let mut app = App::start("typing-after-save", &[("notes.txt", "end\n")], None);
    app.edit_notes();
    app.key("cmd-up");
    let file = app.project().join("notes.txt");
    let mut typed = String::new();
    for (typing, saved, later) in [
        (&["one ", "two "][..], "one ", "two "),
        (&["three ", "four ", "five "][..], "three four ", "five "),
    ] {
        let before = fs::read_to_string(&file).unwrap();
        for (index, text) in typing.iter().enumerate() {
            app.text(text);
            if index + 1 < typing.len() {
                app.key("cmd-s");
            }
        }
        let first = format!("{typed}{}end\n", typing[0]);
        let expected = format!("{typed}{saved}end\n");
        typed = format!("{typed}{saved}{later}");
        app.wait_for("the text of the last Command-S on disk", |_| {
            let found = fs::read_to_string(&file).unwrap();
            assert!(
                [&before, &first, &expected].contains(&&found),
                "the file got {found:?}"
            );
            (found == expected).then_some(())
        });
        app.wait_shown(&format!("{typed}end\n"), true);
        // Nothing saves the later typing by itself.
        let until = Instant::now() + Duration::from_millis(400);
        while Instant::now() < until {
            assert_eq!(fs::read_to_string(&file).unwrap(), expected);
            std::thread::sleep(Duration::from_millis(20));
        }
        app.wait_shown(&format!("{typed}end\n"), true);
    }
    app.key("cmd-s");
    app.wait_shown(&format!("{typed}end\n"), false);
    assert_eq!(fs::read_to_string(&file).unwrap(), format!("{typed}end\n"));
}

#[test]
fn save_as_right_after_typing_takes_the_editor_and_the_keyboard_to_the_copy() {
    let mut app = App::start("save-as-while-typing", &[("notes.txt", "end\n")], None);
    app.edit_notes();
    app.key("cmd-up");
    app.text("one ");
    app.key("cmd-shift-s");
    app.wait_focused("AXTextField File name");
    app.key("cmd-a");
    app.text("copy.txt");
    app.wait_element("AXButton", "Save");
    app.key("enter");
    app.wait_focused("AXTextArea File contents");
    app.text("two ");
    app.wait_shown("one two end\n", true);
    let project = app.project();
    let read = |file: &str| fs::read_to_string(project.join(file)).unwrap();
    assert_eq!(read("copy.txt"), "one end\n");
    assert_eq!(read("notes.txt"), "end\n");
    // The Editor shows the copy now, so Command-S saves the later typing there.
    app.wait_element("AXRadioButton", "copy.txt");
    app.key("cmd-s");
    app.wait_shown("one two end\n", false);
    assert_eq!(read("copy.txt"), "one two end\n");
    assert_eq!(read("notes.txt"), "end\n");
}

#[test]
fn save_to_restore_creates_the_file_and_later_typing_stays_unsaved() {
    let mut app = App::start("save-to-restore", &[("notes.txt", "end\n")], None);
    app.edit_notes();
    app.key("cmd-up");
    app.text("one ");
    app.wait_shown("one end\n", true);
    let file = app.project().join("notes.txt");
    fs::remove_file(&file).unwrap();
    app.wait_element("AXButton", "Save to restore");
    app.click("AXButton", "Save to restore");
    app.click("AXTextArea", "File contents");
    app.key("cmd-up");
    app.text("two ");
    app.wait_shown("two one end\n", true);
    app.wait_for("the restored file", |_| fs::read_to_string(&file).ok());
    assert_eq!(fs::read_to_string(&file).unwrap(), "one end\n");
}
