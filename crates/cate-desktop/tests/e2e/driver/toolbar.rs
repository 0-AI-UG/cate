//! The canvas toolbar: its tool button, its popups and what is dragged out of
//! it.

use super::{App, MouseButton, MousePhase};
use std::{process::Command, time::Duration};

/// Longer than a popup takes to open or to close.
const REST: Duration = Duration::from_millis(600);
/// Far from the toolbar and every popup.
const AWAY: (f64, f64) = (700.0, 200.0);
const NAME: &str = "What are you working on?";
const GHOST: &str = "Drop to place";
const LEFT: MouseButton = MouseButton::Left;

impl App {
    /// Presses this button and drags to `at`, without a release.
    fn drag_from(&mut self, button: &str, at: (f64, f64)) {
        let from = self.wait_element("AXButton", button).center();
        self.mouse(MousePhase::Move, LEFT, from, 0);
        self.mouse(MousePhase::Down, LEFT, from, 1);
        self.drag_ghost(at);
    }

    /// The canvas follows the pointer from the frame after the press on.
    fn drag_ghost(&mut self, at: (f64, f64)) {
        self.wait_for("the ghost of a new panel", |app| {
            app.mouse(MousePhase::Drag, LEFT, at, 1);
            app.find("AXImage", GHOST)
        });
    }

    fn release(&mut self, at: (f64, f64)) {
        self.mouse(MousePhase::Up, LEFT, at, 1);
    }

    fn files_panels(&mut self) -> usize {
        let elements = self.elements().into_iter();
        elements
            .filter(|element| element.role == "AXRadioButton" && element.label == "Untitled")
            .count()
    }
}

#[test]
fn one_button_shows_the_tool_in_use_and_takes_the_other() {
    let mut app = App::start("toolbar-tool", &[], None);
    app.key("c");
    for (used, other) in [("Select Tool", "Hand Tool"), ("Hand Tool", "Select Tool")] {
        app.wait_element("AXButton", used);
        assert!(app.find("AXButton", other).is_none());
        app.click("AXButton", used);
        app.wait_element("AXButton", other);
    }
    app.key("ctrl-space");
    app.wait_element("AXButton", "Hand Tool");
}

#[test]
fn a_popup_with_work_in_it_stays_until_another_one_opens() {
    let mut app = App::start("toolbar-pinned", &[], None);
    super::open_worktrees_menu(&mut app);
    app.click("AXButton", "Create new worktree\u{2026}");
    app.wait_active("AXTextField", NAME);
    // Out of the field, on something that is no text.
    app.key("tab");
    app.wait_for("the field without the keyboard", |app| {
        app.find("AXTextField", NAME).filter(|field| !field.focused)
    });
    let card = app.wait_element("AXMenu", "Worktrees");
    app.point_at((card.x + 30.0, card.y + 6.0));
    app.point_at(AWAY);
    std::thread::sleep(REST);
    app.wait_element("AXTextField", NAME);
    // One popup at a time, whatever the first one was doing.
    let terminal = app.wait_element("AXButton", "Add Terminal").center();
    app.point_at(terminal);
    app.wait_element("AXMenu", "Start an agent");
    app.wait_gone("AXMenu", "Worktrees");
}

#[test]
fn a_question_in_a_popup_outlasts_a_press_outside() {
    let mut app = App::start("toolbar-held", &[("notes.txt", "")], None);
    super::open_worktrees_menu(&mut app);
    app.click("AXButton", "Create new worktree\u{2026}");
    app.wait_element("AXTextField", NAME);
    app.text("side");
    app.key("enter");
    app.wait_element("AXGroup", "side");
    let more = app.wait_for("the actions of side", |app| {
        app.find_in("side", "AXButton", "More actions")
    });
    app.press_at(LEFT, more.center());
    app.click("AXMenuItem", "Discard this work\u{2026}");
    app.wait_element("AXButton", "Cancel");
    app.press_at(LEFT, AWAY);
    std::thread::sleep(REST);
    app.click("AXButton", "Cancel");
    app.wait_gone("AXButton", "Cancel");
    app.press_at(LEFT, AWAY);
    app.wait_gone("AXMenu", "Worktrees");
}

#[test]
fn a_popup_closes_when_its_button_is_disabled() {
    let mut app = App::start("toolbar-disabled", &[], None);
    app.key("c");
    let button = app.wait_element("AXButton", "Add Terminal").center();
    app.point_at(button);
    app.wait_element("AXMenu", "Start an agent");
    app.engine.kill().unwrap();
    app.wait_gone("AXMenu", "Start an agent");
}

#[test]
fn dragging_a_panel_out_of_a_popup_closes_it_and_selecting_text_does_not() {
    let mut app = App::start("toolbar-drag-out", &[], None);
    super::open_worktrees_menu(&mut app);
    let launch = app.wait_for("New Terminal in …", |app| {
        let mut elements = app.elements().into_iter();
        elements.find(|element| {
            element.label.starts_with("New Terminal in ")
                && element.label != "New Terminal in Worktree"
        })
    });
    app.mouse(MousePhase::Move, LEFT, launch.center(), 0);
    app.mouse(MousePhase::Down, LEFT, launch.center(), 1);
    app.mouse(
        MousePhase::Drag,
        LEFT,
        (launch.center().0 - 9.0, launch.center().1),
        1,
    );
    app.wait_element("AXMenu", "Worktrees");
    app.mouse(MousePhase::Drag, LEFT, AWAY, 1);
    // The button is still down.
    app.wait_gone("AXMenu", "Worktrees");
    app.drag_ghost(AWAY);
    app.release(AWAY);
    app.wait_element("AXButton", "Focus terminal");

    app.key("alt-cmd-w");
    app.wait_element("AXMenu", "Worktrees");
    app.standing_still("AXMenu", "Worktrees");
    app.click("AXButton", "Create new worktree\u{2026}");
    let field = app.wait_element("AXTextField", NAME);
    app.text("some words");
    app.mouse(MousePhase::Down, LEFT, field.center(), 1);
    app.mouse(MousePhase::Drag, LEFT, (field.x + 4.0, field.center().1), 1);
    app.mouse(MousePhase::Drag, LEFT, AWAY, 1);
    app.release(AWAY);
    std::thread::sleep(REST);
    app.wait_element("AXTextField", NAME);
}

#[test]
fn the_narrow_toolbar_stays_out_while_a_popup_is_open() {
    let mut app = App::start("toolbar-narrow", &[], None);
    app.key("c");
    app.resize(620.0, 600.0);
    app.wait_gone("AXButton", "Select Tool");
    app.key("alt-cmd-w");
    app.wait_element("AXMenu", "Worktrees");
    app.wait_element("AXButton", "Select Tool");
    app.key("escape");
    app.wait_gone("AXMenu", "Worktrees");
    app.wait_gone("AXButton", "Select Tool");
}

#[test]
fn a_long_popup_scrolls_at_the_height_the_window_has_for_it() {
    let mut app = App::start_prepared("toolbar-long", None, |root, _| {
        for number in 0..24 {
            let made = Command::new("/usr/bin/git")
                .current_dir(root.join("project"))
                .args(["branch", &format!("side-{number}")])
                .status();
            assert!(made.unwrap().success());
        }
    });
    app.resize(1100.0, 480.0);
    super::open_worktrees_menu(&mut app);
    app.click("AXButton", "Create new worktree\u{2026}");
    app.wait_element("AXTextField", NAME);
    app.standing_still("AXMenu", "Worktrees");
    let base = app.wait_for("the base of the worktree", |app| {
        let mut elements = app.elements().into_iter();
        elements.find(|element| element.label.starts_with("based on "))
    });
    app.press_at(LEFT, base.center());
    for height in [480.0, 440.0] {
        app.resize(1100.0, height);
        app.wait_for("a popup of 60 percent", |app| {
            app.find("AXMenu", "Worktrees")
                .filter(|card| (card.height - height * 0.6).abs() < 1.0)
        });
    }
}

#[test]
fn a_new_panel_lands_where_its_ghost_shows_and_nowhere_else() {
    let mut app = App::start("toolbar-drop", &[], None);
    app.open_settings("Device Layout settings", "Canvas");
    app.click("AXCheckBox", "Snap to grid");
    app.wait_switches(&[("Snap to grid", true, true)]);
    app.key("escape");
    app.wait_gone("AXButton", "Device Layout settings");
    app.key("c");
    let button = app.wait_element("AXButton", "Add Files Panel").center();
    // Snapped to the grid: a few points further show the same place.
    app.drag_from("Add Files Panel", (603.0, 304.0));
    let ghost = |app: &mut App| app.wait_element("AXImage", GHOST);
    let first = ghost(&mut app);
    app.mouse(MousePhase::Drag, LEFT, (605.0, 306.0), 1);
    std::thread::sleep(REST);
    assert_eq!((ghost(&mut app).x, ghost(&mut app).y), (first.x, first.y));

    // Escape takes it back; neither the release nor its click makes a panel.
    app.key("escape");
    app.wait_gone("AXImage", GHOST);
    app.mouse(MousePhase::Drag, LEFT, button, 1);
    app.release(button);
    std::thread::sleep(REST);
    assert_eq!(app.files_panels(), 0, "after Escape");
    // Nor does one on the toolbar, or one off the canvas.
    let bar = app.wait_element("AXGroup", "Canvas Toolbar");
    for (place, at) in [
        ("on the toolbar", (bar.x + 3.0, bar.center().1)),
        ("on its own button", button),
        ("off the canvas", (600.0, 2.0)),
    ] {
        app.drag_from("Add Files Panel", (600.0, 300.0));
        ghost(&mut app);
        app.mouse(MousePhase::Drag, LEFT, at, 1);
        app.release(at);
        app.wait_gone("AXImage", GHOST);
        std::thread::sleep(REST);
        assert_eq!(app.files_panels(), 0, "{place}");
    }

    app.drag_from("Add Files Panel", (603.0, 304.0));
    let shown = ghost(&mut app);
    app.release((603.0, 304.0));
    let tab = app.wait_element("AXRadioButton", "Untitled");
    // The tab stands in the node's upper left corner.
    let (right, down) = (tab.x - shown.x, tab.y - shown.y);
    assert!(
        (0.0..5.0).contains(&right) && (0.0..5.0).contains(&down),
        "{tab:?} {shown:?}"
    );
}

/// Like everything on the canvas, the ghost is drawn at its zoom.
#[test]
fn a_ghost_looks_like_a_node_at_every_zoom() {
    let mut app = App::start("toolbar-ghost", &[], None);
    app.key("c");
    let mut sizes = Vec::new();
    for steps in [0..0, 0..5] {
        for step in steps {
            let zoom = format!("{}%", 100 - 10 * step);
            app.wait_for(&zoom, |app| {
                app.find("AXButton", "Reset Zoom")
                    .filter(|reset| reset.value == zoom)
            });
            app.click("AXButton", "Zoom Out");
        }
        std::thread::sleep(REST);
        app.drag_from("Add Files Panel", (600.0, 300.0));
        let ghost = app.wait_element("AXImage", GHOST);
        let window = app.window().unwrap().id;
        let letters = app.driver.letters(window).unwrap();
        let title = letters
            .iter()
            .filter(|letter| {
                letter.x >= ghost.x
                    && letter.x + letter.width <= ghost.x + ghost.width
                    && letter.y >= ghost.y
                    && letter.y + letter.height <= ghost.y + ghost.height
            })
            .map(|letter| letter.height)
            .fold(0.0, f64::max);
        sizes.push((ghost.width, title));
        app.key("escape");
        app.release((600.0, 300.0));
        app.wait_gone("AXImage", GHOST);
    }
    let [(width, title), (small, small_title)] = sizes[..] else {
        panic!("{sizes:?}")
    };
    assert!((small * 2.0 - width).abs() < 2.0, "{sizes:?}");
    assert!((small_title * 2.0 - title).abs() <= 2.0, "{sizes:?}");
}
