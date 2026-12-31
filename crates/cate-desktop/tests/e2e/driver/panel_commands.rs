//! The editor's sidebar-only view and the New Canvas command.

use super::App;

#[test]
fn an_editor_can_show_its_sidebar_alone_and_bring_the_text_back() {
    let mut app = App::start("tree-only", &[("notes.txt", "one\n")], None);
    app.click("AXButton", "Files");
    app.click("AXButton", "notes.txt");
    app.wait_file("one\n");
    app.click("AXButton", "Show sidebar only");
    app.wait_gone("AXTextArea", "File contents");
    app.wait_element("AXButton", "notes.txt");
    app.click("AXButton", "Show editor");
    app.wait_file("one\n");
}

#[test]
fn the_new_canvas_key_opens_a_canvas_in_a_tab_of_its_own() {
    let mut app = App::start("new-canvas-key", &[], None);
    app.key("c");
    app.wait_element("AXRadioButton", "Canvas");
    app.key("shift-cmd-c");
    app.wait_for("a second canvas", |app| {
        (app.document().canvases.len() == 2).then_some(())
    });
}
