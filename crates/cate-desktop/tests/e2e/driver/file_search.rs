//! Search in the Files sidebar.

use super::App;
use std::fs;

impl App {
    fn wait_status(&mut self, status: &str) {
        self.wait_for(&format!("the search to say {status:?}"), |app| {
            app.elements()
                .into_iter()
                .find(|element| element.value == status)
        });
    }
}

#[test]
fn search_covers_the_whole_workspace_and_keeps_to_the_chosen_files() {
    let many = format!("needle {}\n", "x".repeat(600)).repeat(2500);
    let files = [
        (".gitignore", "*.log\n"),
        ("many.txt", many.as_str()),
        ("other.ts", "one needle\n"),
        ("trace.log", "needle\n"),
    ];
    let mut app = App::start("file-search", &files, None);
    let folder = app.project().join("src/deep");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("inner.ts"), "needle needle\n").unwrap();
    fs::create_dir(app.project().join("docs")).unwrap();
    app.click("AXButton", "Files");
    // The folder opened last is not the one that is searched.
    app.click("AXButton", "docs");
    app.wait_element("AXButton", "src");
    app.click("AXButton", "Search sidebar");
    app.wait_element("AXButton", "Match Case");
    app.text("needle");
    app.wait_status("2000 results in 1 file (truncated)");

    app.click("AXButton", "Toggle search details");
    app.click("AXTextField", "files to include");
    app.text("*.ts, *.log");
    app.wait_status("3 results in 2 files");
    app.wait_element("AXButton", "src/deep/inner.ts, line 1");
    app.click("AXCheckBox", "Use ignore files");
    app.wait_status("4 results in 3 files");
    app.click("AXTextField", "files to exclude");
    app.text("src/**");
    app.wait_status("2 results in 2 files");
}
