//! Parts of menus that no menu of the app uses yet, in the sample menus of the
//! app under test (`src/e2e_driver/menu_sample.rs`).

use super::{App, DriverRequest, Element, MouseButton, MousePhase};
use std::time::Duration;

/// Longer than a view or a submenu takes to open or to close.
const REST: Duration = Duration::from_millis(500);
const PARTS: &str = "sample-parts";
const FIND: &str = "sample-find";

impl App {
    fn sample(&mut self, name: &str, (x, y): (f64, f64)) {
        let window = self.window().unwrap().id;
        let name = name.into();
        self.driver
            .send(&DriverRequest::MenuSample { window, name, x, y })
            .unwrap();
    }

    fn item(&mut self, label: &str) -> Element {
        self.wait_element("AXMenuItem", label)
    }

    fn wait_told(&mut self, what: &str) {
        let told = format!("Last: {what}");
        self.wait_for(&told, |app| {
            let mut elements = app.elements().into_iter();
            elements.find(|element| element.label == told || element.value == told)
        });
    }

    /// Whether this row shows a digit: a letter at its right end.
    fn has_digit(&mut self, row: &Element) -> bool {
        let window = self.window().unwrap().id;
        let end = row.x + row.width;
        let letters = self.driver.letters(window).unwrap();
        letters.iter().any(|letter| {
            letter.x > end - 26.0
                && letter.x + letter.width < end - 8.0
                && letter.y > row.y
                && letter.y + letter.height < row.y + row.height
        })
    }

    fn wait_digit(&mut self, label: &str, shown: bool) {
        self.wait_for(&format!("a digit on {label}: {shown}"), |app| {
            let row = app.find("AXMenuItem", label)?;
            (app.has_digit(&row) == shown).then_some(())
        });
    }
}

fn start(name: &'static str, menu: &str) -> App {
    let mut app = App::start(name, &[], None);
    app.sample(menu, (300.0, 100.0));
    app.wait_element("AXMenu", if menu == "find" { FIND } else { PARTS });
    app
}

#[test]
fn a_switch_row_flips_by_digit_enter_and_click_and_leaves_the_menu_open() {
    let mut app = start("menu-switch", "parts");
    let state = |app: &mut App, on: &str| {
        app.wait_for(&format!("the switch at {on}"), |app| {
            app.find("AXMenuItem", "Screen")
                .filter(|row| row.value == on)
        })
    };
    let row = state(&mut app, "0");
    app.wait_digit("Screen", true);
    app.key("2");
    state(&mut app, "1");
    app.wait_active("AXMenuItem", "Screen");
    app.key("enter");
    state(&mut app, "0");
    app.press_at(MouseButton::Left, row.center());
    state(&mut app, "1");
    app.wait_element("AXMenu", PARTS);
    // Any other row still closes it.
    app.key("5");
    app.wait_gone("AXMenu", PARTS);
}

#[test]
fn a_submenu_has_the_keys_as_soon_as_it_opens() {
    let mut app = start("menu-submenu", "parts");
    let row = app.item("Viewport").center();
    app.point_at(row);
    app.item("Small");
    // No row is marked, the digits are its own.
    app.wait_digit("Small", true);
    app.wait_digit("Screen", false);
    assert!(
        app.elements()
            .iter()
            .all(|row| { !(row.focused && ["Small", "Large"].contains(&row.label.as_str())) })
    );
    app.key("left");
    app.wait_gone("AXMenuItem", "Small");
    app.wait_digit("Screen", true);
    app.wait_active("AXMenuItem", "Viewport");
    app.key("right");
    app.wait_active("AXMenuItem", "Small");
    app.key("2");
    app.wait_gone("AXMenu", PARTS);
    app.sample("parts", (300.0, 100.0));
    app.wait_told("Large");
}

#[test]
fn whoever_types_in_a_submenu_keeps_it_and_what_was_typed() {
    let mut app = start("menu-typing", "parts");
    let row = app.item("Viewport").center();
    app.point_at(row);
    app.click("AXTextField", "Size");
    app.wait_active("AXTextField", "Size");
    app.wait_digit("Small", false);
    app.key("cmd-a");
    app.text("42");
    // Over the parent's rows on the way elsewhere.
    let other = app.item("Note").center();
    app.point_at((other.0 + 4.0, other.1));
    std::thread::sleep(REST);
    app.wait_active("AXTextField", "Size");
    // Tab goes on to the next control and round again.
    app.key("tab");
    app.wait_active("AXButton", "Half");
    app.click("AXTextField", "Size");
    app.wait_active("AXTextField", "Size");
    app.press_at(MouseButton::Left, (900.0, 600.0));
    app.wait_gone("AXMenu", PARTS);
    app.sample("parts", (300.0, 100.0));
    app.wait_told("size 42");
}

#[test]
fn a_press_on_a_button_or_a_gap_leaves_the_keys_with_the_list() {
    let mut app = start("menu-press", "parts");
    let row = app.item("Viewport").center();
    app.point_at(row);
    app.click("AXButton", "Half");
    app.wait_digit("Small", true);
    app.key("down");
    app.wait_active("AXMenuItem", "Small");
    app.key("escape");
    app.wait_gone("AXMenu", PARTS);
    // A slider takes the press and says its value in words.
    app.sample("parts", (300.0, 100.0));
    let slider = app.wait_element("AXSlider", "Spots");
    app.press_at(
        MouseButton::Left,
        (slider.x + slider.width * 0.27, slider.center().1),
    );
    let words = |app: &mut App, words: &str| {
        app.wait_for(words, |app| {
            app.elements()
                .into_iter()
                .find(|element| element.label == words || element.value == words)
        })
    };
    let shown = words(&mut app, "Best spot");
    assert!(shown.x + shown.width <= slider.x, "beside the track");
    // The gap at the end of the list gives the keys back to it.
    let note = app.item("Note");
    app.press_at(MouseButton::Left, (note.x + 5.0, note.y - 4.0));
    app.wait_digit("Note", true);
}

#[test]
fn a_group_opens_in_place_by_key_and_click_and_its_rows_have_digits() {
    let mut app = start("menu-group", "parts");
    app.wait_digit("Repository", true);
    for _ in 0..4 {
        app.key("down");
    }
    app.wait_active("AXMenuItem", "Repository");
    let note = app.item("Note");
    app.key("right");
    app.item("alpha");
    app.wait_active("AXMenuItem", "Repository");
    app.wait_digit("alpha", true);
    app.standing_still_menu();
    let alpha = app.item("alpha");
    let group = app.item("Repository");
    assert!(
        (alpha.y - group.y - group.height).abs() < 1.0,
        "right under it"
    );
    assert!(app.item("Note").y > note.y);
    // The list remembers it, as its rows change.
    app.key("2");
    app.wait_told("flipped");
    app.item("alpha");
    app.click("AXMenuItem", "Repository");
    app.wait_gone("AXMenuItem", "alpha");
    app.key("4");
    app.item("alpha");
    app.key("left");
    app.wait_gone("AXMenuItem", "alpha");
    app.key("left");
    app.wait_element("AXMenu", PARTS);
}

#[test]
fn rows_have_menus_of_their_own_and_a_grip_to_drag_them() {
    let mut app = start("menu-actions", "parts");
    app.click("AXMenuItem", "Repository");
    app.item("alpha");
    app.standing_still_menu();
    let alpha = app.item("alpha");
    // The grip is before the icon and the label.
    let window = app.window().unwrap().id;
    let marks = app.driver.letters(window).unwrap();
    let beta = app.item("beta");
    let first = |row: &Element| {
        let inside = marks
            .iter()
            .filter(|mark| mark.y >= row.y && mark.y + mark.height <= row.y + row.height);
        inside.map(|mark| mark.x - row.x).fold(f64::MAX, f64::min)
    };
    assert!(first(&alpha) < first(&beta), "alpha has a grip");
    app.mouse(MousePhase::Down, MouseButton::Left, alpha.center(), 1);
    app.wait_told("pressed alpha");
    app.mouse(MousePhase::Up, MouseButton::Left, (900.0, 600.0), 1);

    app.press_at(MouseButton::Right, alpha.center());
    app.wait_element("AXMenu", "alpha actions");
    app.key("escape");
    app.wait_gone("AXMenu", "alpha actions");
    app.sample("parts", (300.0, 100.0));
    app.click("AXButton", "Repository actions");
    app.wait_element("AXMenu", "Repository actions");
    app.key("1");
    app.wait_gone("AXMenu", "Repository actions");
    app.sample("parts", (300.0, 100.0));
    app.wait_told("Refresh");
}

#[test]
fn a_row_turns_into_its_view_on_rest_and_back_on_another_row() {
    let mut app = start("menu-view", "parts");
    let closed = app.wait_element("AXMenu", PARTS);
    let row = app.item("Skills").center();
    app.point_at(row);
    app.wait_element("AXMenu", "Skill list");
    app.wait_gone("AXMenuItem", "Skills");
    let open = app.standing_still_menu();
    assert!(open.height > closed.height + 100.0, "{open:?} {closed:?}");
    // The keys are the view's, whose list reads its own digits.
    app.wait_digit("Review", true);
    app.wait_digit("Screen", false);
    // Crossing another row on the way back does not close it.
    let screen = app.item("Screen").center();
    let review = app.item("Review").center();
    app.point_at(screen);
    app.point_at(review);
    std::thread::sleep(REST);
    app.wait_element("AXMenu", "Skill list");
    app.point_at(screen);
    app.wait_gone("AXMenu", "Skill list");
    assert!((app.standing_still_menu().height - closed.height).abs() < 1.0);
    // Someone who types in it keeps it.
    app.key("1");
    app.wait_element("AXMenu", "Skill list");
    app.standing_still_menu();
    app.click("AXTextField", "Skill name");
    app.wait_active("AXTextField", "Skill name");
    let note = app.item("Note").center();
    app.point_at(note);
    std::thread::sleep(REST);
    app.wait_active("AXTextField", "Skill name");
    app.key("left");
    app.wait_element("AXMenu", "Skill list");
}

impl App {
    /// The sample menu once its height no longer changes.
    fn standing_still_menu(&mut self) -> Element {
        self.standing_still("AXMenu", PARTS);
        self.find("AXMenu", PARTS).unwrap()
    }
}

#[test]
fn a_view_opens_and_closes_by_key_and_a_pinned_one_is_alone() {
    let mut app = start("menu-view-keys", "parts");
    for open in ["1", "enter", "right"] {
        app.key(open);
        app.wait_element("AXMenu", "Skill list");
        app.key("left");
        app.wait_gone("AXMenu", "Skill list");
        app.wait_active("AXMenuItem", "Skills");
    }
    app.key("1");
    app.wait_element("AXMenu", "Skill list");
    app.standing_still_menu();
    app.click("AXButton", "Pin");
    app.wait_gone("AXMenuItem", "Screen");
    app.key("left");
    std::thread::sleep(REST);
    app.wait_element("AXMenu", "Skill list");
    app.standing_still_menu();
    app.click("AXButton", "Pin");
    app.item("Screen");
    app.key("2");
    app.wait_told("Commit");
    app.key("escape");
    app.wait_gone("AXMenu", PARTS);
}

#[test]
fn typing_and_pasting_on_a_list_go_to_its_field() {
    let mut app = start("menu-field", "find");
    let value = |app: &mut App, value: &str| {
        app.wait_for(&format!("the field at {value:?}"), |app| {
            app.find("AXTextField", "Find a branch")
                .filter(|field| field.value == value)
        });
    };
    app.wait_digit("branch 1", true);
    app.text("h");
    value(&mut app, "h");
    app.wait_active("AXTextField", "Find a branch");
    app.wait_digit("branch 1", false);
    // From the field back to the rows.
    app.key("down");
    app.wait_digit("branch 1", true);
    app.key("backspace");
    value(&mut app, "");
    app.key("down");
    let clipboard = DriverRequest::SetClipboard("branch 33".into());
    app.driver.send(&clipboard).unwrap();
    app.key("cmd-v");
    value(&mut app, "branch 33");
    app.wait_gone("AXMenuItem", "branch 1");
    app.key("enter");
    app.wait_gone("AXMenu", FIND);
    app.sample("parts", (300.0, 100.0));
    app.wait_told("branch 33");
}

#[test]
fn last_rows_stay_in_view_while_the_others_scroll() {
    let mut app = start("menu-tail", "find");
    let menu = app.wait_element("AXMenu", FIND);
    let window = app.window().unwrap();
    assert!(menu.y + menu.height <= window.height, "{menu:?}");
    let (back, field) = (
        app.item("Back"),
        app.wait_element("AXTextField", "Find a branch"),
    );
    assert!(back.y + back.height <= menu.y + menu.height);
    app.key("end");
    app.wait_active("AXMenuItem", "Back");
    app.key("up");
    let last = app.wait_for("the last branch in view", |app| {
        app.find("AXMenuItem", "branch 40")
            .filter(|row| row.focused && row.y + row.height <= back.y + 1.0)
    });
    assert!(last.y > menu.y);
    assert_eq!(app.item("Back").y, back.y);
    assert_eq!(app.wait_element("AXTextField", "Find a branch").y, field.y);
}
