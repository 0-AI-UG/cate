//! The cards of the canvas toolbar that open while the pointer rests.

use super::{App, Element, MouseButton, fs};
use std::{path::Path, process::Command, time::Duration};

/// Longer than a card takes to open or to close.
const REST: Duration = Duration::from_millis(600);
/// Far from the toolbar and every card.
const AWAY: (f64, f64) = (700.0, 200.0);
const WORKTREES: &str = "New Terminal in Worktree";

impl App {
    /// Rests on this button until the card `card` stands still.
    fn wait_card(&mut self, button: &str, card: &str) -> (Element, Element) {
        let trigger = self.wait_element("AXButton", button);
        self.point_at(trigger.center());
        self.wait_for(card, |app| app.find("AXMenu", card));
        self.standing_still("AXMenu", card);
        let card = self.find("AXMenu", card).unwrap();
        (trigger, card)
    }
}

#[test]
fn cards_slide_out_of_the_toolbar_one_at_a_time() {
    let mut app = App::start("hover-cards", &[], None);
    app.key("c");
    let bar = app.wait_element("AXGroup", "Canvas Toolbar");
    for (button, name) in [
        ("Add Terminal", "Start an agent"),
        (WORKTREES, "Worktrees"),
        ("Keep awake: off", "Keep awake duration"),
    ] {
        let (_, card) = app.wait_card(button, name);
        assert_eq!(
            (card.x, card.width),
            (bar.x + 14.0, bar.width - 28.0),
            "{name}"
        );
        assert!(
            (card.y + card.height - bar.y).abs() <= 1.0,
            "{name}: {card:?}"
        );
        // The card speaks for the button.
        std::thread::sleep(REST);
        assert!(app.label().is_none(), "{name} shows a label too");
        let menus = app.elements().into_iter();
        assert_eq!(menus.filter(|element| element.role == "AXMenu").count(), 1);
    }
    app.point_at(AWAY);
    app.wait_gone("AXMenu", "Keep awake duration");
}

#[test]
fn the_worktrees_open_on_rest_and_give_the_keyboard_back() {
    let mut app = App::start("hover-worktrees", &[], None);
    app.key("c");
    app.click("AXButton", "Add Terminal");
    app.wait_element("AXButton", "Focus terminal");
    let focused = app.window().unwrap().focused_element;
    let (_, card) = app.wait_card(WORKTREES, "Worktrees");
    app.wait_active("AXMenu", "Worktrees");
    // The pointer travels into the card and stays there.
    app.point_at((card.x + 30.0, card.y + 10.0));
    std::thread::sleep(REST);
    app.wait_element("AXMenu", "Worktrees");
    app.point_at(AWAY);
    app.wait_gone("AXMenu", "Worktrees");
    assert_eq!(app.window().unwrap().focused_element, focused);
    // A press shows it at once and does not close it; Escape does.
    app.click("AXButton", WORKTREES);
    app.wait_element("AXMenu", "Worktrees");
    app.click("AXButton", WORKTREES);
    std::thread::sleep(REST);
    app.wait_element("AXMenu", "Worktrees");
    app.key("escape");
    app.wait_gone("AXMenu", "Worktrees");
}

#[test]
fn a_menu_and_a_question_from_the_worktrees_hold_them() {
    const DISCARD: &str = "Discard this work\u{2026}";
    let mut app = App::start("hover-hold", &[("notes.txt", "")], None);
    super::open_worktrees_menu(&mut app);
    app.create_worktree("side");
    app.key("escape");
    app.wait_gone("AXMenu", "Worktrees");

    app.point_at(AWAY);
    app.wait_card(WORKTREES, "Worktrees");
    let more = |app: &mut App| {
        app.open_row_menu("side");
        app.wait_element("AXMenuItem", DISCARD)
    };
    more(&mut app);
    // The menu is open, so the pointer may go anywhere.
    app.point_at(AWAY);
    std::thread::sleep(REST);
    app.wait_element("AXMenu", "Worktrees");
    app.key("escape");
    app.wait_gone("AXMenu", "Worktree Actions");
    // The next leave closes the card.
    let card = app.wait_element("AXMenu", "Worktrees");
    app.point_at((card.x + 30.0, card.y + 10.0));
    app.point_at(AWAY);
    app.wait_gone("AXMenu", "Worktrees");

    app.wait_card(WORKTREES, "Worktrees");
    let discard = more(&mut app);
    app.press_at(MouseButton::Left, discard.center());
    app.wait_element("AXButton", "Cancel");
    app.point_at(AWAY);
    std::thread::sleep(REST);
    app.wait_element("AXMenu", "Worktrees");
    app.click("AXButton", "Cancel");
    app.wait_gone("AXButton", "Cancel");
    app.wait_element("AXMenu", "Worktrees");
    app.point_at(AWAY);
    app.wait_gone("AXMenu", "Worktrees");
}

#[test]
fn the_compact_toolbar_shows_its_cards_and_labels_beside_it() {
    let mut app = App::start("hover-compact", &[], None);
    app.key("c");
    app.resize(620.0, 600.0);
    let (toggle, label) = app.wait_label("Toolbar", "Expand toolbar \u{2325} \u{2318} B");
    assert!(label.x + label.width <= toggle.x - 6.0 + 1.0, "{label:?}");
    // The key of the worktrees opens the column for as long as they are open.
    app.key("alt-cmd-w");
    app.wait_element("AXMenu", "Worktrees");
    app.wait_element("AXButton", "Select Tool");
    app.key("escape");
    app.wait_gone("AXButton", "Select Tool");

    app.click("AXButton", "Toolbar");
    let (tool, label) = app.wait_label("Select Tool", "Select tool \u{2303} SPACE");
    assert!((label.x - (tool.x + tool.width + 6.0)).abs() < 1.0);
    assert!((label.center().1 - tool.center().1).abs() < 1.0);
    for (button, name, width) in [
        ("Add Terminal", "Start an agent", 176.0),
        (WORKTREES, "Worktrees", 236.0),
        ("Keep awake: off", "Keep awake duration", 159.0),
    ] {
        let (trigger, card) = app.wait_card(button, name);
        assert_eq!(card.width, width, "{name}");
        assert!((card.x + width - (trigger.x - 10.0)).abs() < 1.0, "{name}");
        let bottom = trigger.y + trigger.height;
        assert!((card.y + card.height - bottom).abs() <= 1.0, "{name}");
    }
    app.point_at((500.0, 100.0));
    app.wait_gone("AXMenu", "Keep awake duration");
}

/// A picture the system would have marked as a screen capture.
fn take_screenshot(folder: &Path, name: &str) {
    let file = folder.join(name);
    // Written, not copied: a copy keeps the old date, and only new ones count.
    let picture = include_bytes!("../../../../../assets/wallpapers/delta-4k-thumb.webp");
    fs::write(&file, picture).unwrap();
    let marked = Command::new("/usr/bin/xattr")
        .args(["-w", "com.apple.metadata:kMDItemIsScreenCapture", "1"])
        .arg(&file)
        .status();
    assert!(marked.unwrap().success());
}

#[test]
fn recent_screenshots_slide_out_and_open_or_go() {
    const ONE: &str = "Recent screenshot";
    const TWO: &str = "2 recent screenshots";
    const SHELF: &str = "Recent screenshots";
    let mut app = App::start("hover-screenshots", &[], None);
    let captures = app.fixture.root().join("captures");
    fs::create_dir(&captures).unwrap();
    app.key("c");
    let bar = app.wait_element("AXGroup", "Canvas Toolbar");
    take_screenshot(&captures, "first.webp");
    app.wait_element("AXButton", ONE);
    take_screenshot(&captures, "second.webp");
    let button = app.wait_element("AXButton", TWO).center();

    app.point_at(button);
    app.wait_element("AXGroup", SHELF);
    app.standing_still("AXGroup", SHELF);
    let shelf = app.find("AXGroup", SHELF).unwrap();
    let count = |app: &mut App, name| {
        let shown = app.elements().into_iter();
        shown.filter(|element| element.label == name).count()
    };
    assert!((shelf.y + shelf.height - bar.y).abs() <= 1.0, "{shelf:?}");
    assert_eq!(count(&mut app, "Open screenshot preview"), 2);
    assert!(app.label().is_none(), "the card speaks for the button");

    // Dismissing takes one away and leaves the card open.
    let dismiss = |app: &mut App| {
        let mut shown = app.elements().into_iter();
        shown.find(|element| element.label == "Dismiss screenshot preview")
    };
    let at = dismiss(&mut app).unwrap().center();
    // It takes presses once the pointer has come over the picture.
    app.point_at(at);
    std::thread::sleep(REST);
    app.press_at(MouseButton::Left, at);
    app.wait_element("AXButton", ONE);
    assert_eq!(count(&mut app, "Open screenshot preview"), 1);
    app.standing_still("AXGroup", SHELF);
    assert_eq!(count(&mut app, "Close screenshot preview"), 0);

    // Picking the other one shows it and puts the card away.
    app.click("AXButton", "Open screenshot preview");
    app.wait_element("AXButton", "Close screenshot preview");
    app.wait_gone("AXGroup", SHELF);
    // It zooms up to 400% and fits the window again.
    let full = |app: &mut App| {
        app.find("AXButton", "Zoom in")
            .is_some_and(|zoom| !zoom.enabled)
    };
    app.wait_element("AXButton", "Zoom in");
    for _ in 0..12 {
        if full(&mut app) {
            break;
        }
        // The press that reaches the end leaves the button without use.
        let zoom = app.standing_still("AXButton", "Zoom in");
        app.press_at(MouseButton::Left, zoom);
    }
    assert!(full(&mut app), "the zoom has no end");
    app.click("AXButton", "Fit to window");
    app.wait_for("the fitted picture", |app| (!full(app)).then_some(()));
    app.key("escape");
    app.wait_gone("AXButton", "Close screenshot preview");
}
