//! The preview of a Markdown file.

use super::{App, MouseButton};

#[test]
fn a_markdown_file_opens_as_a_preview_with_its_source_and_a_relative_link() {
    const PAGE: &str = "[Linked file](notes.txt)\n";
    let files = [("page.md", PAGE), ("notes.txt", "linked\n")];
    let mut app = App::start("markdown-link", &files, None);
    app.click("AXButton", "Files");
    app.click("AXButton", "page.md");
    let source = app.wait_element("AXButton", "Source");
    assert!(app.find("AXTextArea", "File contents").is_none());
    app.click("AXButton", "Source");
    app.wait_file(PAGE);
    app.click("AXButton", "Preview");
    app.wait_gone("AXTextArea", "File contents");

    // The only line starts in the corner below the bar with the button.
    let pane = app.wait_element("AXGroup", "Canvas Files");
    let at = (pane.x + 40.0, source.y + source.height + 32.0);
    app.press_at(MouseButton::Left, at);
    app.wait_file("linked\n");
    assert!(app.find("AXButton", "Preview").is_none());
}

#[test]
fn copy_code_keeps_the_bytes_of_a_plain_a_listed_and_a_quoted_block() {
    const PLAIN: &str = "cate panel list\n  echo \"Gr\u{fc}\u{df}e <>&\"  \n\n\tend\n";
    let long = "long-argument ".repeat(30);
    let (listed, quoted) = (format!("list {long}\n"), format!("quote {long}\n"));
    let page = format!(
        "~~~sh\n{PLAIN}~~~\n\n- item\n\n  ```\n  {listed}  ```\n\n> ```\n> {quoted}> ```\n"
    );
    let mut app = App::start("markdown-copy", &[("page.md", &page)], None);
    app.click("AXButton", "Files");
    app.click("AXButton", "page.md");
    for (block, code) in [PLAIN, &listed, &quoted].into_iter().enumerate() {
        let copy = app.wait_for("a Copy code button in every block", |app| {
            let buttons = app.named("AXButton", "Copy code");
            (buttons.len() == 3).then(|| buttons[block].center())
        });
        app.press_at(MouseButton::Left, copy);
        // Only the pressed button says so, and only for a moment.
        let copied = app.wait_element("AXButton", "Copied").center();
        assert!((copied.1 - copy.1).abs() < 1.0, "{copied:?} {copy:?}");
        assert_eq!(app.driver.clipboard().unwrap(), code);
    }
}
