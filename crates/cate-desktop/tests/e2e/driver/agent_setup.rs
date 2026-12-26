//! Setting up agents from the canvas and from Settings.

use super::{App, Element, MouseButton, MousePhase, fs};
use std::os::unix::fs::PermissionsExt;

#[test]
fn without_an_agent_the_launcher_leads_to_a_row_of_modes_for_each_agent() {
    let mut app = App::start("no-agents", &[], None);
    app.key("c");
    let button = app.wait_element("AXButton", "Add Terminal").center();
    app.mouse(MousePhase::Move, MouseButton::Left, button, 0);
    app.wait_active("AXMenuItem", "Set up agents");
    let agents = ["Claude Code", "Codex", "OpenCode", "Pi"];
    for agent in agents {
        let item = format!("New {agent}");
        assert!(app.find("AXMenuItem", &item).is_none(), "{item}");
    }
    app.key("enter");
    app.wait_element("AXWindow", "Settings");
    app.wait_element("AXButton", "Hide Agents");
    app.wait_text_shown("No agent CLI was found on this workspace's terminal PATH.");

    let elements = app.elements();
    let toggles = agents.map(|agent| {
        let label = format!("{agent} Cate integration");
        let mut shown = elements.iter();
        let toggle = shown.find(|element| element.role == "AXCheckBox" && element.label == label);
        toggle
            .unwrap_or_else(|| panic!("no toggle of {agent}"))
            .clone()
    });
    let names = agents.map(|agent| {
        let mut shown = elements.iter();
        let name = shown.find(|element| [&element.label, &element.value].contains(&&agent.into()));
        name.unwrap_or_else(|| panic!("no row of {agent}")).y
    });
    let captions = elements
        .iter()
        .filter(|element| {
            let caption = "Not found on this workspace's terminal PATH";
            element.label == caption || element.value == caption
        })
        .count();
    assert_eq!(captions, agents.len(), "one caption for each agent");
    for (row, toggle) in toggles.iter().enumerate() {
        assert_eq!(toggle.value, "1", "{}: on unless turned off", agents[row]);
        assert!(
            names[row] < toggle.y + toggle.height,
            "{} is above",
            agents[row]
        );
        assert!(names.get(row + 1).is_none_or(|next| toggle.y < *next));
    }
}

#[test]
fn sign_in_waits_behind_settings_until_its_terminal_is_opened() {
    let mut app = App::start_prepared("agent-sign-in", None, |root, _| {
        let claude = root.join("bin/claude");
        let script = "#!/bin/sh\ncase \"$*\" in\n\
             --version) echo '2.1.311 (Claude Code)' ;;\n\
             'auth status --json') echo '{\"loggedIn\":false}' ;;\n\
             'auth login') touch \"$HOME/asked\"; read -r answer; echo \"$answer\" > \"$HOME/answer\"; exec sleep 300 ;;\n\
             *) exit 21 ;;\nesac\n";
        fs::write(&claude, script).unwrap();
        fs::set_permissions(&claude, fs::Permissions::from_mode(0o700)).unwrap();
    });
    let home = app.fixture.root().join("home");
    app.open_settings("Agents settings", "Agents");
    app.wait_element("AXButton", "Hide Agents");
    app.click("AXButton", "Sign in");
    app.wait_for("the program that signs in", |_| {
        home.join("asked").exists().then_some(())
    });
    app.wait_element("AXButton", "Open setup terminal");
    app.held_by("Settings", "the start of the terminal");
    // Something else shows by the time its terminal is asked for.
    app.key("escape");
    app.wait_gone("AXWindow", "Settings");
    app.click("AXButton", "New Tab");
    app.wait_element("AXGroup", "Open a surface");
    app.open_settings("Agents settings", "Agents");
    app.click("AXButton", "Open setup terminal");
    app.wait_gone("AXWindow", "Settings");
    app.wait_for("the terminal to show", |app| {
        app.find("AXRadioButton", "Sign in to Claude Code")
            .filter(|tab| tab.value == "1")
    });
    app.standing_still("AXButton", "Focus terminal");
    app.text("z\n");
    app.wait_for("the typed answer in the terminal", |_| {
        let answer = fs::read_to_string(home.join("answer")).ok()?;
        (answer == "z\n").then_some(())
    });
}
