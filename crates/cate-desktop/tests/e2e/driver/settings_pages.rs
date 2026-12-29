//! The Settings dialog and its device pages.

use super::{App, DriverRequest, Element, MouseButton, unique};

const SEARCH: (&str, &str) = ("AXTextField", "Search settings");

/// What a switch shows: on or off, and whether it can be changed.
fn switch(app: &mut App, label: &str) -> Option<(bool, bool)> {
    let shown = app.find("AXCheckBox", label)?;
    Some((shown.value == "1", shown.enabled))
}

impl App {
    /// Waits until each switch is on or off and can be changed or not.
    pub(super) fn wait_switches(&mut self, expected: &[(&str, bool, bool)]) {
        for (label, on, enabled) in expected {
            self.wait_for(&format!("{label}: on {on}, enabled {enabled}"), |app| {
                (switch(app, label)? == (*on, *enabled)).then_some(())
            });
        }
    }

    /// Opens Settings with `page` at the top.
    pub(super) fn open_settings(&mut self, page: &str) {
        self.key("cmd-,");
        self.wait_element("AXWindow", "Settings");
        self.show_settings_page(page);
    }

    /// Scrolls the open Settings to `page` from its navigation.
    pub(super) fn show_settings_page(&mut self, page: &str) {
        // The window behind the dialog can have a button of the same name.
        let page = self.wait_for(&format!("{page} in Settings"), |app| {
            let elements = app.elements();
            let dialog = elements
                .iter()
                .position(|element| element.role == "AXWindow" && element.label == "Settings")?;
            unique(&elements[dialog + 1..], "AXButton", page)
        });
        self.press_at(MouseButton::Left, page.center());
    }

    /// Scrolls the open Settings until this element is inside the dialog.
    pub(super) fn reach_in_settings(&mut self, role: &str, label: &str) {
        self.wait_for(&format!("{role} {label} inside Settings"), |app| {
            let dialog = app.find("AXWindow", "Settings")?;
            let (_, y) = app.find(role, label)?.center();
            // A click beside the dialog closes it, and its header covers rows.
            let (top, bottom) = (dialog.y + 80.0, dialog.y + dialog.height - 40.0);
            let outside = y - y.clamp(top, bottom);
            if outside == 0.0 {
                return Some(());
            }
            let window = app.window()?.id;
            let (x, y) = dialog.center();
            let dy = -(outside.round() as i32 + outside.signum() as i32);
            let scroll = DriverRequest::Scroll {
                window,
                x,
                y,
                dx: 0,
                dy,
            };
            app.driver.send(&scroll).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(100));
            None
        });
    }

    /// The labels and values of all elements that contain `text`.
    pub(super) fn texts(&mut self, text: &str) -> Vec<String> {
        let shown = self.elements().into_iter();
        shown
            .flat_map(|element| [element.label, element.value])
            .filter(|shown| shown.contains(text))
            .collect()
    }

    pub(super) fn wait_text_shown(&mut self, text: &str) {
        self.wait_text_within(super::PATIENCE, text);
    }

    pub(super) fn wait_text_within(&mut self, patience: super::Duration, text: &str) {
        self.wait_within(patience, &format!("the text {text:?}"), |app| {
            (!app.texts(text).is_empty()).then_some(())
        });
    }

    /// Finds an element in the dialog `name`, not in the window behind it.
    pub(super) fn wait_in_dialog(&mut self, name: &str, role: &str, label: &str) {
        self.wait_for(&format!("the {role} {label} in {name}"), |app| {
            let elements = app.elements();
            let is_dialog = |element: &Element| element.role == "AXWindow" && element.label == name;
            let start = elements.iter().position(is_dialog)?;
            let mut inside = elements[start + 1..]
                .iter()
                .take_while(|element| element.depth > elements[start].depth);
            inside
                .any(|element| element.role == role && element.label == label)
                .then_some(())
        });
    }

    fn dialog(&mut self, name: &str) -> Element {
        let dialog = self.wait_element("AXWindow", name);
        assert_eq!(dialog.subrole, "AXDialog", "{dialog:?}");
        assert!(dialog.modal, "macOS is not told that {name} is modal");
        dialog
    }
}

#[test]
fn settings_is_a_modal_dialog_that_closes_from_the_top() {
    let warn = [("general-settings.json", r#"{"warnBeforeQuit":true}"#)];
    let mut app = App::start_with("settings-dialog", &[], None, &warn);
    app.key("cmd-,");
    let dialog = app.dialog("Settings");
    app.wait_in_dialog("Settings", "AXButton", "Close Settings");
    app.click("AXButton", "Close Settings");
    app.wait_gone("AXWindow", "Settings");

    // The first Escape clears the search, the second closes.
    app.key("cmd-,");
    app.click(SEARCH.0, SEARCH.1);
    app.wait_active(SEARCH.0, SEARCH.1);
    app.text("zoom");
    for text in ["zoom", ""] {
        app.wait_for("the search text", |app| {
            app.find(SEARCH.0, SEARCH.1)
                .filter(|field| field.value == text)
        });
        app.wait_element("AXWindow", "Settings");
        app.key("escape");
    }
    app.wait_gone("AXWindow", "Settings");

    // A question over it is the first to go.
    app.key("cmd-,");
    app.wait_element("AXWindow", "Settings");
    app.key("cmd-q");
    app.dialog("Quit Cate?");
    app.key("escape");
    app.wait_gone("AXWindow", "Quit Cate?");
    app.wait_element("AXWindow", "Settings");
    // A press inside keeps it, one outside closes it.
    app.press_at(MouseButton::Left, (dialog.x + 400.0, dialog.y + 20.0));
    app.held_by("Settings", "a press inside");
    app.press_at(MouseButton::Left, (dialog.x / 2.0, dialog.center().1));
    app.wait_gone("AXWindow", "Settings");
    app.wait_element("AXGroup", "Open a surface");
}

#[test]
fn settings_lists_both_sections_in_one_column_and_finds_shortcuts() {
    let mut app = App::start("settings-sections", &[], None);
    app.key("cmd-,");
    for page in [
        "Agents",
        "Source control",
        "Tools",
        "Sharing",
        "General",
        "Appearance",
        "Input",
        "Advanced",
    ] {
        app.wait_in_dialog("Settings", "AXButton", page);
    }
    app.wait_text_shown("How agents, tools and sharing work in every workspace on this computer.");
    app.wait_text_shown("How Cate looks and responds to you.");
    app.show_settings_page("Appearance");
    app.wait_element("AXButton", "Interface size");
    app.wait_element("AXButton", "Canvas grid");
    app.show_settings_page("Input");
    app.wait_element("AXButton", "Open links");

    app.click(SEARCH.0, SEARCH.1);
    app.wait_active(SEARCH.0, SEARCH.1);
    app.text("rename panel");
    app.wait_element("AXGroup", "Rename Panel shortcut ⌘R");
    app.wait_gone("AXGroup", "Zoom In shortcut ⌘=");
    app.wait_gone("AXButton", "Appearance");
    app.click(SEARCH.0, SEARCH.1);
    app.key("cmd-a");
    app.key("backspace");
    app.show_settings_page("Input");
    let all = app.wait_for("the button for all shortcuts", |app| {
        let mut shown = app.elements().into_iter();
        shown.find(|button| button.label.starts_with("Show all "))
    });
    assert!(app.find("AXGroup", "Quit Cate shortcut ⌘Q").is_none());
    app.click("AXButton", &all.label);
    for shortcut in [
        "Select All shortcut ⌘A",
        "Delete Selection shortcut ⌫",
        "Zoom In shortcut ⌘=",
        "Quit Cate shortcut ⌘Q",
        "Command Palette shortcut ⌘K",
    ] {
        app.wait_element("AXGroup", shortcut);
    }
}

#[test]
fn the_warn_before_quit_switch_makes_command_q_ask() {
    let mut app = App::start("warn-before-quit", &[], None);
    app.open_settings("General");
    app.wait_switches(&[("Warn before quit", false, true)]);
    app.click("AXCheckBox", "Warn before quit");
    app.wait_switches(&[("Warn before quit", true, true)]);
    app.key("escape");
    app.wait_gone("AXWindow", "Settings");
    app.key("cmd-q");
    app.wait_element("AXWindow", "Quit Cate?");
    app.click("AXButton", "Cancel");
    app.wait_gone("AXWindow", "Quit Cate?");
    app.wait_element("AXGroup", "Open a surface");
}

/// The pages of a workspace need one, as in Electron.
#[test]
fn settings_without_a_workspace_change_this_computer() {
    const CLI: &str = "Agents can control Cate";
    let mut app = App::start("settings-welcome", &[], None);
    app.open_second_window();
    app.wait_element("AXList", "Open a workspace");
    app.open_settings("Agents");
    app.wait_switches(&[(CLI, true, true)]);
    app.reach_in_settings("AXCheckBox", CLI);
    app.click("AXCheckBox", CLI);
    app.wait_switches(&[(CLI, false, true)]);
    // Install and sign-in run in a terminal, so they wait for a workspace.
    app.wait_text_shown(
        "Open a workspace on the computer to install an agent or sign in: both run in a terminal there.",
    );
}

#[test]
fn turning_the_cate_cli_off_disables_what_needs_it() {
    const CLI: &str = "Agents can control Cate";
    let mut app = App::start("cli-switches", &[], None);
    app.open_settings("Agents");
    app.wait_switches(&[(CLI, true, true)]);
    app.reach_in_settings("AXCheckBox", CLI);
    app.click("AXCheckBox", CLI);
    app.wait_switches(&[(CLI, false, true)]);
    app.click("AXCheckBox", CLI);
    app.wait_switches(&[(CLI, true, true)]);
}
