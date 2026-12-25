//! The Settings dialog and its device pages.

use super::{App, Element, MouseButton, fs, unique};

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

    pub(super) fn open_settings(&mut self, group: &str, page: &str) {
        self.key("cmd-,");
        self.wait_element("AXWindow", "Settings");
        self.click("AXButton", group);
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
    app.wait_in_dialog("Settings", "AXButton", "Hide Appearance");
    app.click("AXButton", "Hide Appearance");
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
fn settings_shows_the_pages_of_the_open_group_and_finds_shortcuts() {
    let mut app = App::start("settings-groups", &[], None);
    app.key("cmd-,");
    app.wait_element("AXButton", "Hide Appearance");
    app.wait_element("AXButton", "Runtime settings");
    assert!(app.find("AXButton", "Power").is_none());
    app.click("AXButton", "Device Tools settings");
    app.wait_element("AXButton", "Hide Editor Settings");
    app.wait_element("AXButton", "Editor font size");
    app.wait_element("AXTextField", "Editor font family");
    app.wait_gone("AXButton", "Appearance");
    app.click("AXButton", "Browser Settings");
    app.wait_element("AXButton", "Hide Browser Settings");
    app.wait_element("AXButton", "Open links");

    app.click(SEARCH.0, SEARCH.1);
    app.wait_active(SEARCH.0, SEARCH.1);
    app.text("rename panel");
    app.click("AXButton", "Shortcuts");
    app.wait_element("AXButton", "Hide Shortcuts");
    app.wait_element("AXGroup", "Rename Panel shortcut ⌘R");
    app.wait_gone("AXGroup", "Zoom In shortcut ⌘=");
    app.click(SEARCH.0, SEARCH.1);
    app.key("cmd-a");
    app.key("backspace");
    let all = app.wait_for("the button for all shortcuts", |app| {
        let mut shown = app.elements().into_iter();
        shown.find(|button| button.label.starts_with("Show all "))
    });
    assert!(app.find("AXGroup", "Quit Cate shortcut ⌘Q").is_none());
    app.click("AXButton", &all.label);
    for shortcut in [
        "Select All Panels shortcut ⌘A",
        "Delete Selected Panels shortcut ⌫",
        "Zoom In shortcut ⌘=",
        "Quit Cate shortcut ⌘Q",
        "Command Palette shortcut ⌘K",
    ] {
        app.wait_element("AXGroup", shortcut);
    }
    app.click("AXButton", "Device General settings");
    app.click("AXButton", "Notifications");
    app.wait_element("AXButton", "Hide Notifications");
}

#[test]
fn the_warn_before_quit_switch_makes_command_q_ask() {
    let mut app = App::start("warn-before-quit", &[], None);
    app.open_settings("Device General settings", "General");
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
fn settings_without_a_workspace_shows_only_the_pages_of_the_device() {
    let mut app = App::start("settings-welcome", &[], None);
    app.open_second_window();
    app.wait_element("AXList", "Open a workspace");
    app.key("cmd-,");
    app.wait_element("AXWindow", "Settings");
    app.wait_element("AXButton", "Device General settings");
    let elements = app.elements();
    let groups: Vec<_> = elements
        .iter()
        .filter(|element| element.role == "AXButton" && element.label.ends_with(" settings"))
        .collect();
    assert!(
        groups
            .iter()
            .all(|group| group.label.starts_with("Device ")),
        "{groups:?}"
    );
    assert!(elements.iter().all(|element| element.role != "AXTabGroup"));
    // The page of the agents is not found either, nor its hook modes.
    app.click(SEARCH.0, SEARCH.1);
    app.wait_active(SEARCH.0, SEARCH.1);
    app.text("providers");
    app.wait_text_shown("No settings match.");
    for label in ["Agents", "Agents settings", "Auto", "On", "Off"] {
        assert!(app.find("AXButton", label).is_none(), "{label}");
    }
}

#[test]
fn turning_the_cate_cli_off_disables_what_needs_it() {
    const CLI: &str = "Command-line control (cate CLI)";
    const CONTROL: &str = "Allow control";
    const SKILL: &str = "Install cate CLI skill";
    let mut app = App::start("cli-switches", &[], None);
    app.open_settings("Agents settings", "CLI");
    let all_on = [
        (CLI, true, true),
        (CONTROL, true, true),
        (SKILL, true, true),
    ];
    app.wait_switches(&all_on);
    app.click("AXCheckBox", CLI);
    app.wait_switches(&[
        (CLI, false, true),
        (CONTROL, true, false),
        (SKILL, true, true),
    ]);
    app.click("AXCheckBox", CLI);
    app.wait_switches(&all_on);
    app.click("AXCheckBox", CONTROL);
    app.wait_switches(&[(CLI, true, true), (CONTROL, false, true)]);
    app.click("AXCheckBox", CONTROL);
    app.wait_switches(&all_on);
}

#[test]
fn applied_scrollback_lines_are_saved_and_can_be_changed_back() {
    const LINES: (&str, &str) = ("AXTextField", "Scrollback lines");
    let mut app = App::start("scrollback", &[], None);
    let saved = |app: &App| {
        let workspaces = fs::read_dir(app.fixture.root().join("workspaces")).unwrap();
        workspaces.flatten().find_map(|folder| {
            let text = fs::read_to_string(folder.path().join("workspace-settings.json")).ok()?;
            let settings: serde_json::Value = serde_json::from_str(&text).ok()?;
            settings.get("terminalScrollback")?.as_u64()
        })
    };
    app.open_settings("Tools settings", "Terminal Settings");
    let default = app.wait_element(LINES.0, LINES.1).value;
    for lines in ["250", &default] {
        app.click(LINES.0, LINES.1);
        app.wait_active(LINES.0, LINES.1);
        app.key("cmd-a");
        app.text(lines);
        let field = app.wait_element(LINES.0, LINES.1);
        // The shell path above has an Apply button too.
        let apply = app.wait_for("the Apply button of the lines", |app| {
            let mut shown = app.elements().into_iter();
            shown.find(|button| {
                button.role == "AXButton"
                    && button.label == "Apply"
                    && button.enabled
                    && (button.center().1 - field.center().1).abs() < 8.0
            })
        });
        app.press_at(MouseButton::Left, apply.center());
        app.wait_for(&format!("{lines} lines in the file"), |app| {
            (saved(app)?.to_string() == lines).then_some(())
        });
    }
}
