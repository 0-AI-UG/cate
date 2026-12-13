//! How panels are moved, shown side by side and found again.

use super::{App, Element, MouseButton, MousePhase, fs};
use std::time::Duration;

/// The canvas with one Files panel.
fn canvas_with_files(name: &'static str, files: &[(&str, &str)]) -> App {
    let mut app = App::start(name, files, None);
    app.key("c");
    app.click("AXButton", "Add Files Panel");
    app.wait_element("AXTextField", "Filter files");
    app.standing_still("AXRadioButton", "Untitled");
    app
}

impl App {
    fn drag(&mut self, from: (f64, f64), to: (f64, f64)) {
        self.mouse(MousePhase::Move, MouseButton::Left, from, 0);
        self.mouse(MousePhase::Down, MouseButton::Left, from, 1);
        for step in 1..=10 {
            let part = f64::from(step) / 10.0;
            let at = (
                from.0 + (to.0 - from.0) * part,
                from.1 + (to.1 - from.1) * part,
            );
            self.mouse(MousePhase::Drag, MouseButton::Left, at, 1);
        }
        self.mouse(MousePhase::Up, MouseButton::Left, to, 1);
    }

    /// Elements of this role and name, in the key window.
    fn all(&mut self, role: &str, label: &str) -> Vec<Element> {
        let mut elements = self.elements();
        elements.retain(|element| element.role == role && element.label == label);
        elements
    }

    /// The settings row's switch, whichever role macOS gives it.
    fn switch(&mut self, label: &str) -> Element {
        self.wait_for(label, |app| {
            app.elements()
                .into_iter()
                .find(|element| element.label == label && element.role != "AXStaticText")
        })
    }
}

#[test]
fn undo_moves_a_panel_back_while_a_terminal_has_the_keyboard() {
    let mut app = App::start("undo-in-terminal", &[], None);
    app.key("c");
    app.click("AXButton", "Add Terminal");
    app.wait_element("AXButton", "Focus terminal");
    let start = app.standing_still("AXRadioButton", "Terminal");
    app.drag(start, (start.0 + 90.0, start.1 + 60.0));
    let moved = app.standing_still("AXRadioButton", "Terminal");
    assert!(moved.0 - start.0 > 40.0, "from {start:?} to {moved:?}");
    app.click("AXButton", "Focus terminal");
    for (key, place) in [("cmd-z", start), ("shift-cmd-z", moved)] {
        app.key(key);
        app.wait_for(&format!("{key} to move the panel"), |app| {
            let at = app.find("AXRadioButton", "Terminal")?.center();
            ((at.0 - place.0).abs() < 1.0 && (at.1 - place.1).abs() < 1.0).then_some(())
        });
    }
}

/// Electron: the first click only activates, and a drag on the content moves.
#[test]
fn an_unfocused_panel_moves_by_its_body_and_its_first_click_activates_it() {
    let mut app = canvas_with_files("unfocused-body", &[("notes.txt", "first line\n")]);
    let empty = (290.0, 300.0);
    app.press_at(MouseButton::Left, empty);
    std::thread::sleep(Duration::from_millis(200));
    let row = app.wait_element("AXButton", "notes.txt").center();
    let tab = app.standing_still("AXRadioButton", "Untitled");
    app.drag(row, (row.0 + 80.0, row.1 + 60.0));
    let moved = app.standing_still("AXRadioButton", "Untitled");
    assert!(
        moved.0 - tab.0 > 40.0 && moved.1 - tab.1 > 20.0,
        "from {tab:?} to {moved:?}"
    );

    app.press_at(MouseButton::Left, empty);
    std::thread::sleep(Duration::from_millis(200));
    app.click("AXButton", "notes.txt");
    // Time for a wrong open to show.
    std::thread::sleep(Duration::from_millis(400));
    assert!(app.find("AXTextArea", "File contents").is_none());
    app.click("AXButton", "notes.txt");
    app.wait_element("AXTextArea", "File contents");
}

#[test]
fn a_file_row_dropped_on_the_canvas_opens_there() {
    let mut app = canvas_with_files("file-row-drop", &[("notes.txt", "first line\n")]);
    let row = app.wait_element("AXButton", "notes.txt").center();
    app.drag(row, (300.0, 560.0));
    app.wait_element("AXTextArea", "File contents");
    // The tree keeps its panel.
    app.wait_element("AXTextField", "Filter files");
}

#[test]
fn two_canvases_stand_side_by_side_and_both_take_the_pointer() {
    let mut app = App::start("two-canvases", &[], None);
    app.key("c");
    app.wait_element("AXButton", "Add Files Panel");
    let tab = app.standing_still("AXRadioButton", "Canvas");
    app.press_at(MouseButton::Right, tab);
    app.click("AXMenuItem", "Split Right");
    app.wait_element("AXGroup", "Open a surface");
    app.key("c");
    let pair = app.wait_for("both canvases' toolbars", |app| {
        let add = app.all("AXButton", "Add Files Panel");
        (add.len() == 2).then_some(add)
    });
    let left = pair.iter().min_by(|a, b| a.x.total_cmp(&b.x)).unwrap();
    let right = pair.iter().max_by(|a, b| a.x.total_cmp(&b.x)).unwrap();
    assert!(right.x - left.x > 200.0, "{left:?} {right:?}");
    for (number, at) in [(1, left.center()), (2, right.center())] {
        app.press_at(MouseButton::Left, at);
        // The first press may only make that canvas the active one.
        app.wait_for(&format!("{number} Files panels"), |app| {
            let shown = app.all("AXTextField", "Filter files").len();
            if shown < number {
                std::thread::sleep(Duration::from_millis(500));
                if app.all("AXTextField", "Filter files").len() < number {
                    app.press_at(MouseButton::Left, at);
                }
            }
            (shown == number).then_some(())
        });
    }
}

#[test]
fn the_canvas_place_is_kept_on_this_device() {
    let mut app = App::start("kept-camera", &[], None);
    app.key("c");
    app.click("AXButton", "Zoom Out");
    app.click("AXButton", "Zoom Out");
    let stored = app.fixture.root().join("device/workspace-views.json");
    app.wait_for("the stored zoom", |_| {
        fs::read_to_string(&stored)
            .ok()
            .filter(|text| text.contains("\"zoom\":0.8"))
    });
}

#[test]
fn a_detached_window_resizes_its_split_and_maximizes_a_pane() {
    let mut app = App::start("detached-split", &[], None);
    app.click("AXButton", "Files");
    app.wait_element("AXTextField", "Filter files");
    app.detach("Untitled");
    let tab = app.standing_still("AXRadioButton", "Untitled");
    app.press_at(MouseButton::Right, tab);
    app.click("AXMenuItem", "Split Right");
    let pane = app.wait_element("AXGroup", "Open a surface");
    let divider = (pane.x - 1.0, pane.y + pane.height / 2.0);
    app.drag(divider, (divider.0 - 60.0, divider.1));
    app.wait_for("a wider right pane", |app| {
        let now = app.find("AXGroup", "Open a surface")?;
        (pane.x - now.x > 30.0).then_some(())
    });
    let maximize = app.wait_for("both maximize buttons", |app| {
        let buttons = app.all("AXButton", "Maximize");
        (buttons.len() == 2).then(|| buttons[0].center())
    });
    app.press_at(MouseButton::Left, maximize);
    app.wait_element("AXButton", "Restore");
    app.wait_gone("AXGroup", "Open a surface");
    app.click("AXButton", "Restore");
    app.wait_element("AXGroup", "Open a surface");
}

#[test]
fn the_tint_switch_is_stored_and_updates_without_a_beta_feed_say_so() {
    let mut app = App::start("tint-and-updates", &[], None);
    app.click("AXButton", "Settings");
    app.click("AXButton", "General settings");
    app.click("AXButton", "Appearance");
    let switch = app.switch("Tint panels with worktree color");
    app.press_at(MouseButton::Left, switch.center());
    let device = app.fixture.root().join("device");
    app.wait_for("the stored tint", |_| {
        fs::read_dir(&device)
            .ok()?
            .filter_map(|entry| fs::read_to_string(entry.ok()?.path()).ok())
            .any(|text| text.contains("\"worktreeTint\":true"))
            .then_some(())
    });
    app.click("AXButton", "Updates");
    assert!(!app.switch("Receive beta builds").enabled);
}
