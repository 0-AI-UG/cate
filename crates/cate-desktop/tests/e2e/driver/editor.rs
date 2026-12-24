//! Keys of the text in the Editor.

use super::App;
use std::fs;

impl App {
    /// Presses `key` until the Editor shows `text`: typed text goes back in
    /// several steps.
    fn step_to(&mut self, key: &str, text: &str) {
        self.wait_for(&format!("{key} to reach {text:?}"), |app| {
            if app.wait_element("AXTextArea", "File contents").value == text {
                return Some(());
            }
            app.key(key);
            std::thread::sleep(std::time::Duration::from_millis(100));
            None
        });
    }
}

#[test]
fn a_draft_stays_when_its_file_opens_again_and_undo_and_redo_move_through_it() {
    let mut app = App::start("editor-history", &[("notes.txt", "first\n")], None);
    let file = app.project().join("notes.txt");
    app.edit_notes();
    app.key("cmd-a");
    app.text("CATE edit\n");
    app.wait_shown("CATE edit\n", true);
    // The row of the shown file again: the draft and its history stay.
    let reopen = |app: &mut App| {
        app.click("AXButton", "notes.txt");
        app.click("AXTextArea", "File contents");
    };
    reopen(&mut app);
    app.wait_shown("CATE edit\n", true);
    app.step_to("cmd-z", "first\n");
    app.wait_shown("first\n", false);
    reopen(&mut app);
    app.wait_shown("first\n", false);
    app.step_to("cmd-shift-z", "CATE edit\n");
    app.wait_shown("CATE edit\n", true);

    // Every e or E, as Monaco matches without Match Case.
    app.key("cmd-f");
    app.wait_element("AXCheckBox", "Match Whole Word");
    app.text("e");
    app.key("cmd-alt-f");
    app.wait_element("AXButton", "Replace All");
    app.text("X");
    app.click("AXButton", "Replace All");
    app.wait_shown("CATX Xdit\n", true);
    app.click("AXTextArea", "File contents");
    app.key("cmd-z");
    app.wait_shown("CATE edit\n", true);

    app.restart_desktop();
    app.wait_shown("CATE edit\n", true);
    assert_eq!(fs::read_to_string(&file).unwrap(), "first\n");
}

#[test]
fn go_to_line_opens_cancels_and_jumps() {
    let mut app = App::start("go-to-line", &[("notes.txt", "one\ntwo\nthree\n")], None);
    app.edit_notes();
    app.key("ctrl-g");
    app.wait_active("AXTextField", "Go to Line");
    app.text("3");
    app.key("escape");
    app.wait_gone("AXTextField", "Go to Line");
    app.wait_active("AXTextArea", "File contents");
    app.key("cmd-up");
    app.text("a");
    app.wait_shown("aone\ntwo\nthree\n", true);

    app.key("ctrl-g");
    app.wait_active("AXTextField", "Go to Line");
    app.text("3:2");
    app.key("enter");
    app.wait_gone("AXTextField", "Go to Line");
    app.wait_active("AXTextArea", "File contents");
    app.text("b");
    app.wait_shown("aone\ntwo\ntbhree\n", true);
}
