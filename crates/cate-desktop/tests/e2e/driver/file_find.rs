//! Find and Replace in the Editor.

use super::App;

#[test]
fn find_and_replace_take_whole_words_and_regular_expressions() {
    let mut app = App::start("file-find", &[("notes.txt", "cat cats\nDog dogs\n")], None);
    app.click("AXButton", "Files");
    app.click("AXButton", "notes.txt");
    app.wait_file("cat cats\nDog dogs\n");
    app.click("AXTextArea", "File contents");
    app.key("cmd-f");
    app.wait_element("AXCheckBox", "Match Whole Word");
    app.text("cat");
    app.wait_found("1/2");
    app.click("AXCheckBox", "Match Whole Word");
    app.wait_found("1/1");
    app.click("AXCheckBox", "Match Whole Word");
    app.wait_found("1/2");

    app.click("AXCheckBox", "Use Regular Expression");
    app.key("cmd-a");
    app.text("^(\\w+) \\w+$");
    app.wait_found("1/2");
    app.key("cmd-alt-f");
    app.wait_element("AXButton", "Replace All");
    app.text("$1!");
    app.click("AXButton", "Replace All");
    app.wait_file("cat!\nDog!\n");
}

impl App {
    fn wait_found(&mut self, count: &str) {
        self.wait_for(&format!("Find to count {count}"), |app| {
            app.elements()
                .into_iter()
                .find(|element| element.label == count || element.value == count)
        });
    }
}
