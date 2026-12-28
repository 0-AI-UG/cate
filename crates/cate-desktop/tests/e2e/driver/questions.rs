//! Questions before work is lost or a workspace is trusted.

use super::{App, Command, MouseButton, fs};
use cate_foundation::paths::{DataPaths, WorkspacePaths};
use std::os::unix::fs::PermissionsExt;

/// Whether the process still runs `sleep`.
pub(super) fn runs(pid: &str) -> bool {
    let output = Command::new("/bin/ps")
        .args(["-o", "comm=", "-p", pid])
        .output()
        .unwrap();
    String::from_utf8_lossy(&output.stdout).contains("sleep")
}

impl App {
    /// Runs `sleep` in the one open terminal and returns its process id.
    pub(super) fn run_program(&mut self) -> String {
        let file = self.fixture.root().join("home/pid");
        self.click("AXButton", "Focus terminal");
        self.text("sh -c 'echo $$ > \"$HOME/pid\"; exec sleep 300'\n");
        self.wait_for("the program in the terminal", |_| {
            let pid = fs::read_to_string(&file).ok()?.trim().to_owned();
            (!pid.is_empty() && runs(&pid)).then_some(pid)
        })
    }

    fn wait_text(&mut self, text: &str) {
        self.wait_for(&format!("the Editor to show {text:?}"), |app| {
            app.find("AXTextArea", "File contents")
                .filter(|editor| editor.value == text)
        });
    }
}

#[test]
fn the_trust_card_starts_on_the_safe_answer() {
    let mut app = App::launch("trust", &[("notes.txt", "")], None, &[], false);
    app.wait_active("AXButton", "Don't open");
    app.key("enter");
    app.wait_element("AXList", "Open a workspace");
    assert!(app.find("AXGroup", "Open a surface").is_none());
}

#[test]
fn the_trust_card_opens_the_workspace_only_after_a_deliberate_pick() {
    let mut app = App::launch("trusted", &[("notes.txt", "")], None, &[], false);
    app.wait_active("AXButton", "Don't open");
    // A digit answers other questions, but not this one.
    for digit in ["1", "2"] {
        app.key(digit);
        // Time for an answer, which must not come.
        std::thread::sleep(std::time::Duration::from_millis(500));
        app.wait_active("AXButton", "Don't open");
    }
    app.key("down");
    app.wait_active("AXButton", "Trust and open");
    app.key("enter");
    app.wait_element("AXGroup", "Open a surface");
}

/// The file also changed on disk the second time, so the Editor is in
/// conflict, which must not change what the question protects.
#[test]
fn closing_an_unsaved_editor_asks_and_undo_brings_it_back() {
    const QUESTION: &str = "Save changes to notes.txt?";
    let mut app = App::start("unsaved-close", &[("notes.txt", "first\n")], None);
    let file = app.project().join("notes.txt");
    app.edit_notes();
    app.text("draft ");
    app.wait_for("the draft", |app| {
        app.find("AXTextArea", "File contents")
            .filter(|editor| editor.value.contains("draft "))
    });
    let draft = app.wait_element("AXTextArea", "File contents").value;

    for conflict in [false, true] {
        if conflict {
            fs::write(&file, "theirs\n").unwrap();
            app.wait_element("AXButton", "Keep mine");
        }
        app.key("cmd-w");
        app.wait_element("AXWindow", QUESTION);
        app.key("escape");
        app.wait_gone("AXWindow", QUESTION);
        app.wait_text(&draft);
    }
    app.key("cmd-w");
    app.wait_element("AXWindow", QUESTION);
    app.click("AXButton", "Don't Save");
    app.wait_element("AXGroup", "Open a surface");
    assert_eq!(fs::read_to_string(&file).unwrap(), "theirs\n");

    app.key("cmd-z");
    app.wait_element("AXRadioButton", "notes.txt");
    app.wait_text("theirs\n");
}

#[test]
fn closing_a_canvas_asks_about_its_running_program_and_undo_restores_it() {
    const CANVAS: &str = "Close this canvas and its 1 panel?";
    const WORK: Option<&str> = Some("Open work: 1 running program.");
    let mut app = App::start("canvas-close", &[], None);
    app.key("c");
    app.click("AXButton", "Add Terminal");
    let pid = app.run_program();
    // The question is asked twice; only the second time is it answered.
    for answer in ["escape", "Close"] {
        let tab = app.wait_element("AXRadioButton", "Canvas").center();
        app.press_at(MouseButton::Right, tab);
        app.click("AXMenuItem", "Close Panel");
        app.wait_choices(CANVAS, WORK, &["Close", "Cancel"]);
        // It ends work, so it starts on Cancel.
        app.wait_active("AXButton", "Cancel");
        assert!(runs(&pid));
        if answer == "escape" {
            app.key("escape");
            app.wait_gone("AXWindow", CANVAS);
            app.wait_element("AXButton", "Focus terminal");
            assert!(runs(&pid));
        } else {
            app.click("AXButton", answer);
        }
    }
    app.wait_element("AXGroup", "Open a surface");
    app.wait_for("the program to end", |_| (!runs(&pid)).then_some(()));
    app.key("cmd-z");
    app.wait_element("AXRadioButton", "Canvas");
    app.wait_element("AXButton", "Focus terminal");
}

#[test]
fn a_folder_inside_an_open_workspace_closes_it_only_after_asking() {
    const OPEN: &str = "project is open";
    const WHY: &str = "This folder is inside project. Only one of them can be open at a time.";
    const ANSWERS: &[&str] = &["Close project and Open This", "Open project", "Cancel"];
    let mut app = App::start("overlap", &[], None);
    app.key("c");
    app.click("AXButton", "Add Terminal");
    let pid = app.run_program();
    let project = app.project();
    let inner = project.join("inner");
    fs::create_dir(&inner).unwrap();

    app.open_folder(&inner);
    app.wait_choices(OPEN, Some(WHY), ANSWERS);
    app.wait_active("AXButton", "Cancel");
    app.click("AXButton", "Close project and Open This");
    // Closing would end the program, so that is asked too.
    app.wait_choices("Close project?", None, &["Close", "Cancel"]);
    app.wait_active("AXButton", "Cancel");
    app.click("AXButton", "Cancel");
    app.wait_gone("AXWindow", "Close project?");
    app.wait_element("AXButton", "Focus terminal");
    assert!(runs(&pid));

    app.open_folder(&inner);
    app.wait_choices(OPEN, Some(WHY), ANSWERS);
    app.click("AXButton", "Close project and Open This");
    app.wait_choices("Close project?", None, &["Close", "Cancel"]);
    app.click("AXButton", "Close");
    app.wait_active("AXButton", "Don't open");
    app.wait_for("the program to end", |_| (!runs(&pid)).then_some(()));
}

/// The document of a workspace from before windows were lists. What says so is
/// a notification of macOS, which the driver cannot see.
#[test]
fn a_document_of_an_older_cate_is_kept_and_the_workspace_starts_empty() {
    let old = include_str!("../../../../../fixtures/workspace/document-format-1.json");
    let mut app = App::start("older-document", &[], None);
    let data = DataPaths::new(app.fixture.root()).unwrap();
    let paths = WorkspacePaths::new(&app.project(), &data).unwrap();
    app.engine.kill().unwrap();
    let document = paths.directory().join("document.json");
    fs::write(&document, old).unwrap();
    fs::set_permissions(&document, fs::Permissions::from_mode(0o600)).unwrap();
    app.restart_engine();
    app.restart_desktop();
    // Empty and editable: the first panel opens.
    app.click("AXButton", "Files");
    app.wait_element("AXTextField", "Filter files");
    assert!(app.find("AXRadioButton", "Canvas").is_none());
    let kept = paths.directory().join("document.json.format-1");
    assert_eq!(fs::read_to_string(kept).unwrap(), old);
}

#[test]
fn a_damaged_document_is_kept_and_blocks_layout_edits() {
    const DAMAGED: &[u8] = b"{ damaged\n";
    let mut app = App::start("damaged", &[], None);
    let data = DataPaths::new(app.fixture.root()).unwrap();
    let paths = WorkspacePaths::new(&app.project(), &data).unwrap();
    app.engine.kill().unwrap();
    let document = paths.directory().join("document.json");
    fs::write(&document, DAMAGED).unwrap();
    fs::set_permissions(&document, fs::Permissions::from_mode(0o600)).unwrap();
    app.restart_engine();
    app.restart_desktop();
    // What says so is a notification of macOS, which the driver cannot see.
    app.wait_for("the choices of panels to be off", |app| {
        let choices = ["Files", "Terminal", "Browser", "Canvas"];
        let off = |name| app.find("AXButton", name).is_some_and(|it| !it.enabled);
        choices.into_iter().all(off).then_some(())
    });
    let files = fs::read_dir(paths.directory()).unwrap();
    let mut kept = files.map(|file| file.unwrap().path()).filter(|path| {
        let name = path.file_name().unwrap().to_string_lossy();
        name.starts_with("document.json.corrupt-")
    });
    assert_eq!(fs::read(kept.next().unwrap()).unwrap(), DAMAGED);
}
