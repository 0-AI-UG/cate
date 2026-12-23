//! Copy and Paste in the file tree.

use super::{App, MouseButton};
use std::fs;

#[test]
fn copy_and_paste_duplicate_files_and_folders_in_the_same_workspace() {
    let mut app = App::start("file-copy", &[("notes.txt", "notes\n")], None);
    let project = app.project().to_owned();
    fs::create_dir(project.join("docs")).unwrap();
    fs::write(project.join("docs/deep.txt"), "deep\n").unwrap();
    app.click("AXButton", "Files");

    app.click("AXButton", "notes.txt");
    app.wait_element("AXTextArea", "File contents");
    let folder = app.wait_element("AXButton", "docs").center();
    app.press_at(MouseButton::Right, folder);
    app.click("AXMenuItem", "Copy");
    app.click("AXButton", "docs");
    app.wait_element("AXButton", "deep.txt");
    let notes = app.wait_element("AXButton", "notes.txt").center();
    app.press_at(MouseButton::Right, notes);
    app.click("AXMenuItem", "Paste");
    app.wait_element("AXButton", "docs copy");
    assert_eq!(
        fs::read_to_string(project.join("docs copy/deep.txt")).unwrap(),
        "deep\n"
    );

    app.click("AXButton", "deep.txt");
    app.key("cmd-c");
    app.key("cmd-v");
    app.wait_element("AXButton", "deep copy.txt");
    app.key("cmd-v");
    app.wait_element("AXButton", "deep copy 2.txt");
    assert_eq!(
        fs::read_to_string(project.join("docs/deep copy 2.txt")).unwrap(),
        "deep\n"
    );
}
