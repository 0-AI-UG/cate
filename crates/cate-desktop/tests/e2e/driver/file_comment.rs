//! Commenting lines and indenting in the Editor.

use super::App;

#[test]
fn comments_toggle_in_one_step_and_tab_follows_the_file() {
    let source = "fn a() {\n\tb();\n}\n";
    let mut app = App::start("file-comment", &[("main.rs", source)], None);
    app.click("AXButton", "Files");
    app.click("AXButton", "main.rs");
    app.wait_file(source);
    app.click("AXTextArea", "File contents");
    app.key("cmd-a");
    app.key("cmd-/");
    app.wait_file("// fn a() {\n// \tb();\n// }\n");
    app.wait_for("the edit to be undoable", |app| {
        app.find("AXStaticText", "Editor shortcuts")
            .filter(|shortcuts| shortcuts.value.contains("Undo"))
    });
    app.key("cmd-z");
    app.wait_file(source);
    app.key("cmd-a");
    app.key("cmd-/");
    app.wait_file("// fn a() {\n// \tb();\n// }\n");
    app.key("cmd-/");
    app.wait_file(source);

    app.key("cmd-up");
    app.key("tab");
    app.wait_file("\tfn a() {\n\tb();\n}\n");
}
