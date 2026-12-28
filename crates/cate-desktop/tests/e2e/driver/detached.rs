//! Questions a detached window asks itself. `find` reads the key window, and
//! the question must not show in the workspace window.

use super::{App, DriverRequest, MouseButton, MousePhase, fs, questions::runs};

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
    let window = app.detach("notes.txt");
    app.driver.send(&DriverRequest::Close { window }).unwrap();
    app.wait_question(CLOSE, window, main);
    app.click("AXButton", "Save and Close");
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

    const WORK: Option<&str> = Some("Open work: 1 running program.");
    for answer in ["Cancel", "Close"] {
        app.driver.send(&DriverRequest::Close { window }).unwrap();
        app.wait_question(CLOSE, window, main);
        app.wait_choices(CLOSE, WORK, &["Close", "Cancel"]);
        assert!(runs(&pid));
        app.click("AXButton", answer);
        if answer == "Cancel" {
            app.wait_gone("AXStaticText", CLOSE);
            assert!(runs(&pid));
        }
    }
    app.wait_closed(window);
    app.wait_for("the program to end", |_| (!runs(&pid)).then_some(()));
}

/// The menu and the question both open in the window of the tab.
#[test]
fn a_detached_terminal_asks_before_it_moves_to_another_worktree() {
    const SWITCH: &str = "sleep is running in Terminal 1. Switch the worktree anyway?";
    let mut app = App::start("detached-worktree", &[("notes.txt", "")], None);
    super::open_worktrees_menu(&mut app);
    app.create_worktree("side");

    // A row's menu leaves the Worktrees menu open, also when Escape closes it.
    app.open_row_menu_with("side", "Publish branch");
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

#[test]
fn the_divider_of_a_split_detached_window_takes_a_drag() {
    let mut app = App::start("detached-divider", &[("notes.txt", "")], None);
    let main = app.window().unwrap().id;
    app.click("AXButton", "Files");
    app.wait_element("AXTextField", "Filter files");
    app.click("AXButton", "New Tab");
    app.wait_element("AXGroup", "Open a surface");
    app.key("b");
    let detached = app.detach("Browser");
    let windows = app.driver.windows().unwrap();
    let find = |id| windows.iter().find(|window| window.id == id).unwrap();
    let (from, to) = (find(main).clone(), find(detached).clone());
    // Onto the right edge of the detached window, seen from the first one.
    let elements = app.driver.elements(main).unwrap();
    let start = super::unique(&elements, "AXRadioButton", "Untitled")
        .unwrap()
        .center();
    let end = (
        to.x - from.x + to.width - 30.0,
        to.y - from.y + to.height / 2.0,
    );
    let send = |app: &mut App, window, phase, (x, y): (f64, f64)| {
        app.driver
            .send(&DriverRequest::Mouse {
                window,
                phase,
                button: MouseButton::Left,
                x,
                y,
                clicks: isize::from(phase != MousePhase::Move),
                held: String::new(),
            })
            .unwrap();
    };
    send(&mut app, main, MousePhase::Move, start);
    send(&mut app, main, MousePhase::Down, start);
    for step in 1..=8 {
        let part = f64::from(step) / 8.0;
        let at = (
            start.0 + (end.0 - start.0) * part,
            start.1 + (end.1 - start.1) * part,
        );
        send(&mut app, main, MousePhase::Drag, at);
    }
    send(&mut app, main, MousePhase::Up, end);
    // Room for both panes' smallest widths, and some to give.
    app.driver
        .send(&DriverRequest::Resize {
            window: detached,
            width: 1000.0,
            height: 640.0,
        })
        .unwrap();
    let right = |app: &mut App| {
        let elements = app.driver.elements(detached).unwrap();
        let tab = super::unique(&elements, "AXRadioButton", "Untitled")?;
        Some(tab.x)
    };
    let before = app.wait_for("the split", |app| right(app).filter(|x| *x > 450.0));
    let divider = (500.0, 320.0);
    let moved = (divider.0 - 60.0, divider.1);
    for (phase, at) in [
        (MousePhase::Move, divider),
        (MousePhase::Down, divider),
        (MousePhase::Drag, (divider.0 - 30.0, divider.1)),
        (MousePhase::Drag, moved),
        (MousePhase::Up, moved),
    ] {
        send(&mut app, detached, phase, at);
    }
    app.wait_for("the divider to move", |app| {
        right(app).filter(|x| *x < before - 30.0)
    });
}
