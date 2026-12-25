//! Questions before work is lost or a workspace is trusted.

use super::{App, Command, MouseButton, engines, fs};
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
    app.wait_element("AXRadioButton", "Untitled");
    app.wait_text("theirs\n");
}

#[test]
fn stopping_the_workspace_names_the_running_program_first() {
    let mut app = App::start("stop-workspace", &[], None);
    app.click("AXButton", "Terminal");
    let pid = app.run_program();
    app.click("AXButton", "Settings");
    app.click("AXButton", "Runtime settings");
    for answer in ["Cancel", "Stop workspace"] {
        app.click("AXButton", "Stop Workspace\u{2026}");
        app.wait_for("the question that names the program", |app| {
            app.elements().into_iter().find(|element| {
                element.value == "Still running: sleep. It ends for everyone in the workspace."
            })
        });
        assert!(runs(&pid));
        app.click("AXButton", answer);
        if answer == "Cancel" {
            app.wait_gone("AXGroup", "Stop workspace");
            app.wait_element("AXButton", "Stop Workspace\u{2026}");
            assert!(runs(&pid));
        }
    }
    app.wait_for("the program to end", |_| (!runs(&pid)).then_some(()));
    app.wait_element("AXGroup", "Workspace stopped");
}

#[test]
fn closing_a_canvas_asks_about_its_running_program_and_undo_restores_it() {
    const CANVAS: &str = "Close this canvas?";
    const PROGRAM: &str = "\u{201c}sleep\u{201d} is still running. Close this terminal?";
    let mut app = App::start("canvas-close", &[], None);
    app.key("c");
    app.click("AXButton", "Add Terminal");
    let pid = app.run_program();
    // The question is asked twice; only the second time is it answered.
    for answer in ["escape", "Close"] {
        let tab = app.wait_element("AXRadioButton", "Canvas").center();
        app.press_at(MouseButton::Right, tab);
        app.click("AXMenuItem", "Close Panel");
        app.wait_element("AXWindow", CANVAS);
        app.click("AXButton", "Close");
        // This one ends work, so it starts on Cancel.
        app.wait_element("AXWindow", PROGRAM);
        app.wait_active("AXButton", "Cancel");
        assert!(runs(&pid));
        if answer == "escape" {
            app.key("escape");
            app.wait_gone("AXWindow", PROGRAM);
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

/// Whether the test's own child has ended.
fn ended(pid: u32) -> bool {
    let output = Command::new("/bin/ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    let state = String::from_utf8_lossy(&output.stdout);
    state.trim().is_empty() || state.contains('Z')
}

/// Nothing runs, so nothing is asked. Opening it again shows what was there.
#[test]
fn a_stopped_workspace_opens_again_with_its_canvas() {
    let mut app = App::start_prepared("stop-and-open", None, |root, _| engines::install(root));
    app.click("AXButton", "Terminal");
    app.wait_element("AXButton", "Focus terminal");
    app.click("AXButton", "Settings");
    app.click("AXButton", "Runtime settings");
    app.click("AXButton", "Stop Workspace\u{2026}");
    app.wait_element("AXGroup", "Workspace stopped");
    // The fixture's own runtime is gone; what opens now is another one.
    app.wait_for("the runtime to end", |app| {
        ended(app.engine.id()).then_some(())
    });
    app.click("AXButton", "Open Workspace");
    app.wait_element("AXButton", "Focus terminal");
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
