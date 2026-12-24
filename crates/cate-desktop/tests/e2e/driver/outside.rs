//! What Cate asks of the rest of the Mac. The driver records it, and a test
//! that does not expect a request fails when its app closes.

use super::{App, MouseButton, fs};
use cate_foundation::{
    JsonStore,
    paths::{DataPaths, WorkspacePaths},
    prepare_private_directory,
};
use cate_protocol::browser_data_rpc::BrowserDownload;

#[test]
fn open_folder_asks_for_a_folder_and_cancel_changes_nothing() {
    let mut app = App::launch("open-folder", &[("notes.txt", "")], None, &[], false);
    app.wait_active("AXButton", "Don't open");
    app.key("enter");
    let window = app.window().unwrap().id;
    app.click("AXButton", "Open Folder\u{2026}");
    // One picker at a time.
    app.wait_for("the button to wait for the picker", |app| {
        app.find("AXButton", "Open Folder\u{2026}")
            .filter(|button| !button.enabled)
    });
    app.answer_panel("open panel Open Workspace", &[]);
    app.wait_element("AXButton", "Open Folder\u{2026}");
    assert_eq!(app.window().unwrap().id, window);

    app.click("AXButton", "Open Folder\u{2026}");
    let project = app.project();
    app.answer_panel("open panel Open Workspace", &[&project]);
    app.wait_active("AXButton", "Don't open");
}

#[test]
fn show_in_folder_saves_the_exact_bytes_and_then_reveals_them() {
    let mut app = App::start("show-in-folder", &[], None);
    let bytes = b"Cate download\n\x00\xff\r\n".repeat(60_000);
    app.keep_download("report.bin", &bytes);
    app.click("AXButton", "Browser");
    app.click("AXButton", "Downloads");
    app.click("AXButton", "Show report.bin in folder");
    let folder = app.fixture.root().join("home");
    let saved = folder.join("saved.bin");
    app.answer_panel("save panel report.bin", &[&saved]);
    app.expect_outside(&format!("reveal {}", saved.display()));
    assert!(fs::read(&saved).unwrap() == bytes, "other bytes were saved");
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
}

impl App {
    /// A finished download of the workspace, as a page leaves one behind.
    fn keep_download(&mut self, name: &str, bytes: &[u8]) {
        let data = DataPaths::new(self.fixture.root()).unwrap();
        let paths = WorkspacePaths::new(&self.project(), &data).unwrap();
        let mut folder = paths.directory().to_path_buf();
        for name in ["browser", "downloads", ".new"] {
            folder.push(name);
            prepare_private_directory(&folder).unwrap();
        }
        let (length, sha256) = cate_foundation::sha256_reader(bytes).unwrap();
        let record = BrowserDownload {
            id: "0123456789abcdef".repeat(2),
            url: "https://fixture.invalid/download".into(),
            filename: name.into(),
            length,
            sha256,
            origin: None,
            completed_at: 1,
        };
        fs::write(folder.join("payload"), bytes).unwrap();
        let file = folder.join("record.json");
        let mut store = JsonStore::new(&file, 16 * 1024, BrowserDownload::valid).unwrap();
        store.load_strict().unwrap();
        store.save(&record).unwrap();
        drop(store);
        fs::rename(&folder, folder.with_file_name(&record.id)).unwrap();
    }
}

#[test]
fn windows_stay_where_they_are_and_programs_of_a_terminal_open_nothing() {
    let mut app = App::start("stays-put", &[], None);
    app.key("cmd-m");
    app.expect_outside("minimize");
    // The bar over the sidebar, beside its buttons.
    app.press_at(MouseButton::Left, (200.0, 10.0));
    app.expect_outside("move the window");
    app.click("AXButton", "Terminal");
    app.click("AXButton", "Focus terminal");
    app.text("open https://cate.invalid; printf x | pbcopy\n");
    app.expect_outside("open https://cate.invalid");
    app.expect_outside("pbcopy ");
}

#[test]
#[should_panic(expected = "unexpected requests to the rest of the Mac: minimize")]
fn a_request_no_step_expects_fails_the_test() {
    let mut app = App::start("unexpected", &[], None);
    app.key("cmd-m");
}
