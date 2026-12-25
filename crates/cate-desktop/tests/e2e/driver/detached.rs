//! Questions a detached window asks itself. `find` reads the key window, and
//! the question must not show in the workspace window.

use super::{App, DriverRequest, MouseButton, fs, questions::runs};

pub(super) const CLOSE: &str = "Close this window and its 1 panel?";

impl App {
    /// Waits for this question in the key window `asking`, not in `other`.
    pub(super) fn wait_question(&mut self, question: &str, asking: isize, other: isize) {
        self.wait_for(&format!("the question {question:?}"), |app| {
            app.find("AXStaticText", question)
        });
        assert_eq!(self.window().unwrap().id, asking);
        let others = self.driver.elements(other).unwrap();
        assert!(others.iter().all(|element| element.label != question));
    }

    pub(super) fn wait_closed(&mut self, window: isize) {
        self.wait_for("the detached window to close", |app| {
            let windows = app.driver.windows().unwrap();
            windows.iter().all(|open| open.id != window).then_some(())
        });
    }
}

#[test]
fn a_detached_window_saves_its_file_before_it_closes() {
    let mut app = App::start("detached-save", &[("notes.txt", "first line\n")], None);
    let file = app.project().join("notes.txt");
    let main = app.window().unwrap().id;
    app.edit_notes();
    app.text("draft");
    app.wait_for("the draft", |app| {
        app.find("AXTextArea", "File contents")
            .filter(|editor| editor.value.contains("draft"))
    });
    let window = app.detach("Untitled");
    app.driver.send(&DriverRequest::Close { window }).unwrap();
    app.wait_question(CLOSE, window, main);
    app.click("AXButton", "OK");
    app.click("AXButton", "Save");
    app.wait_closed(window);
    assert!(fs::read_to_string(&file).unwrap().contains("draft"));
}

#[test]
fn a_detached_window_asks_about_its_running_program_itself() {
    let mut app = App::start("detached-program", &[], None);
    app.click("AXButton", "Terminal");
    let main = app.window().unwrap().id;
    let pid = app.run_program();
    // The tab is named after the program.
    let window = app.detach("sleep");

    const RUNNING: &str = "\u{201c}sleep\u{201d} is still running. Close this terminal?";
    for answer in ["Cancel", "Close"] {
        app.driver.send(&DriverRequest::Close { window }).unwrap();
        app.wait_question(CLOSE, window, main);
        app.click("AXButton", "OK");
        app.wait_question(RUNNING, window, main);
        assert!(runs(&pid));
        app.click("AXButton", answer);
        if answer == "Cancel" {
            app.wait_gone("AXStaticText", RUNNING);
            assert!(runs(&pid));
        }
    }
    app.wait_closed(window);
    app.wait_for("the program to end", |_| (!runs(&pid)).then_some(()));
}

/// The menu and the question both open in the window of the tab.
#[test]
fn a_detached_terminal_asks_before_it_moves_to_another_worktree() {
    const SWITCH: &str = "\u{201c}sleep\u{201d} is still running. Switch the worktree anyway?";
    let mut app = App::start("detached-worktree", &[("notes.txt", "")], None);
    super::open_worktrees_menu(&mut app);
    app.click("AXButton", "Create new worktree\u{2026}");
    app.wait_element("AXTextField", "What are you working on?");
    app.text("side");
    app.key("enter");
    app.wait_element("AXGroup", "side");

    // A row's menu leaves the Worktrees menu open, also when Escape closes it.
    let more = app.wait_for("the actions of side", |app| {
        app.find_in("side", "AXButton", "More actions")
    });
    app.press_at(MouseButton::Left, more.center());
    app.wait_element("AXMenuItem", "Update from main");
    app.key("up");
    app.wait_active("AXMenuItem", "Discard this work\u{2026}");
    app.key("escape");
    app.wait_gone("AXMenu", "Worktree Actions");
    app.wait_active("AXMenu", "Worktrees");
    app.key("escape");
    app.wait_gone("AXMenu", "Worktrees");

    app.click("AXButton", "Add Terminal");
    let pid = app.run_program();
    let main = app.window().unwrap().id;
    let window = app.detach("sleep");
    for answer in ["Cancel", "Switch"] {
        app.click("AXButton", "Worktree");
        app.wait_element("AXMenuItem", "side");
        // The current checkout cannot be picked again, so the keys skip it.
        app.key("down");
        app.key("down");
        app.wait_active("AXMenuItem", "side");
        let others = app.driver.elements(main).unwrap();
        assert!(others.iter().all(|element| element.role != "AXMenu"));
        app.key("enter");
        app.wait_question(SWITCH, window, main);
        app.wait_active("AXButton", "Cancel");
        assert!(runs(&pid));
        app.click("AXButton", answer);
        app.wait_gone("AXStaticText", SWITCH);
    }
    app.wait_for("the program to end", |_| (!runs(&pid)).then_some(()));
    app.wait_tab_checkout("side");
    app.click("AXButton", "Worktree");
    app.wait_for("side as the current checkout", |app| {
        app.find("AXMenuItem", "side")
            .filter(|item| item.value == "1")
    });
    app.key("escape");
    app.wait_gone("AXMenu", "Worktree");
    // The terminal has a new shell there.
    app.click("AXButton", "Focus terminal");
    app.text("pwd > \"$HOME/folder\"\n");
    let folder = app.fixture.root().join("home/folder");
    let side = app.wait_for("the new shell's folder", |_| {
        let folder = fs::read_to_string(&folder).ok()?;
        (!folder.is_empty()).then(|| folder.trim().to_owned())
    });
    assert!(side.ends_with("side"), "the new shell is in {side}");
}
