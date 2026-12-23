//! Menus used by keyboard.

use super::{App, MouseButton, MousePhase};
use std::{fs, os::unix::fs::PermissionsExt, time::Duration};

impl App {
    /// Waits until this element has the keyboard.
    pub(super) fn wait_active(&mut self, role: &str, label: &str) {
        self.wait_for(&format!("the focus on the {role} {label}"), |app| {
            app.find(role, label).filter(|element| element.focused)
        });
    }

    /// Moves the panel of this tab into its own window, which takes the keys.
    pub(super) fn detach(&mut self, tab: &str) -> isize {
        let main = self.window().unwrap().id;
        let at = self.wait_element("AXRadioButton", tab).center();
        self.press_at(MouseButton::Right, at);
        self.click("AXMenuItem", "Move Panel into New Window");
        let window = self.wait_for("the detached window", |app| {
            app.window().filter(|window| window.id != main)
        });
        self.wait_element("AXRadioButton", tab);
        window.id
    }

    /// Where this element is once the canvas no longer moves.
    pub(super) fn standing_still(&mut self, role: &str, label: &str) -> (f64, f64) {
        let mut last = None;
        self.wait_for("the canvas to stand still", |app| {
            std::thread::sleep(Duration::from_millis(150));
            let at = app.find(role, label)?.center();
            (last.replace(at) == Some(at)).then_some(at)
        })
    }

    pub(super) fn wait_gone(&mut self, role: &str, label: &str) {
        self.wait_for(&format!("no {role} named {label}"), |app| {
            app.find(role, label).is_none().then_some(())
        });
    }
}

#[test]
fn files_row_menu_is_used_by_keyboard_and_gives_the_focus_back() {
    let mut app = App::start("files-menu", &[("notes.txt", ""), ("other.txt", "")], None);
    app.click("AXButton", "Files");
    let row = app.wait_element("AXButton", "other.txt");
    // A gap between rows would open the folder's menu instead.
    assert_eq!(row.height, 28.0);
    let at = row.center();
    app.press_at(MouseButton::Right, at);
    app.wait_element("AXMenuItem", "Open");
    app.key("down");
    app.wait_active("AXMenuItem", "Open");
    app.key("escape");
    app.wait_gone("AXMenu", "other.txt Menu");

    app.press_at(MouseButton::Right, at);
    app.wait_element("AXMenuItem", "Delete");
    app.key("up");
    app.wait_active("AXMenuItem", "Delete");
    app.key("up");
    app.wait_active("AXMenuItem", "Copy Name");
    app.key("down");
    app.key("enter");
    app.wait_element("AXButton", "Confirm Delete other.txt");
    app.wait_gone("AXMenu", "other.txt Menu");
    app.click("AXButton", "Cancel Delete");
    app.wait_gone("AXButton", "Cancel Delete");

    // The tree has the keyboard again.
    app.press_at(MouseButton::Right, at);
    app.wait_element("AXMenuItem", "Open");
    app.key("escape");
    app.wait_gone("AXMenu", "other.txt Menu");
    app.key("down");
    app.key("enter");
    app.wait_element("AXTextArea", "File contents");
}

#[test]
fn repository_display_menu_is_used_by_keyboard_above_the_dialog() {
    let mut app = App::start("display-menu", &[("notes.txt", "")], None);
    app.click("AXButton", "Repository");
    app.click("AXButton", "Display");
    app.wait_element("AXMenuItem", "Wrap lines");
    for item in ["Split diff", "Word differences", "Wrap lines"] {
        app.key("down");
        app.wait_active("AXMenuItem", item);
    }
    app.key("enter");
    app.wait_gone("AXMenu", "Display");
    app.click("AXButton", "Display");
    let wrap = app.wait_element("AXMenuItem", "Wrap lines");
    assert_eq!(wrap.value, "1");
    app.key("escape");
    app.wait_gone("AXMenu", "Display");
    app.wait_active("AXWindow", "Repository");
}

#[test]
fn status_line_menu_of_a_connected_panel_disconnects_it() {
    let mut app = App::start("status-menu", &[("notes.txt", "")], None);
    app.key("c");
    app.click("AXButton", "Add Terminal");
    app.wait_element("AXButton", "Focus terminal");
    app.click("AXButton", "Add Files Panel");
    app.wait_element("AXButton", "Create new files at position 1");
    app.key("enter");
    app.wait_element("AXTextField", "Filter files");
    let terminal = app.standing_still("AXRadioButton", "Terminal");
    app.press_at(MouseButton::Right, terminal);
    app.click("AXMenuItem", "Connect to");
    app.click("AXMenuItem", "Untitled");

    const PANEL: &str = "Insert reference to Untitled";
    app.click("AXButton", "Reveal Terminal");
    let panel = app.standing_still("AXButton", PANEL);
    app.press_at(MouseButton::Right, panel);
    app.wait_element("AXMenuItem", "Disconnect");
    for item in ["Insert reference", "Reveal panel", "Disconnect"] {
        app.key("down");
        app.wait_active("AXMenuItem", item);
    }
    app.key("enter");
    app.wait_gone("AXMenu", "Connected panel");
    app.wait_gone("AXButton", PANEL);
}

/// One view draws the panels of every window, so a menu could open in the
/// window that was drawn last.
#[test]
fn review_options_open_in_the_detached_window_that_asked() {
    let mut app = App::start("review-menu", &[("notes.txt", "")], None);
    let main = app.window().unwrap().id;
    app.click("AXButton", "Review");
    app.detach("Review");
    for wrap in ["0", "1"] {
        app.click("AXButton", "More review options");
        let item = app.wait_element("AXMenuItem", "Wrap lines");
        assert_eq!(item.value, wrap);
        let others = app.driver.elements(main).unwrap();
        assert!(others.iter().all(|element| element.role != "AXMenu"));
        app.key("3");
        app.wait_gone("AXMenu", "More review options");
    }
}

/// Like Electron: resting on New terminal shows the agents in a row over it,
/// which takes the keyboard and gives it back.
#[test]
fn agents_menu_of_the_toolbar_is_used_by_pointer_and_keyboard() {
    let mut app = App::start("agents-menu", &[], None);
    // An agent CLI installed meanwhile appears.
    let claude = app.fixture.root().join("bin/claude");
    fs::write(&claude, "#!/bin/sh\nexec /bin/cat\n").unwrap();
    fs::set_permissions(&claude, fs::Permissions::from_mode(0o700)).unwrap();
    app.key("c");
    let button = app.wait_element("AXButton", "Add Terminal").center();
    let rest = |app: &mut App, at| app.mouse(MousePhase::Move, MouseButton::Left, at, 0);
    rest(&mut app, button);
    app.wait_active("AXMenuItem", "New Claude Code");
    let agent = app.wait_element("AXMenuItem", "New Claude Code");
    let setup = app.wait_element("AXMenuItem", "Set up agents");
    assert_eq!(agent.y, setup.y, "the agents stand side by side");
    assert!(setup.y < button.1, "over the button");
    for (key, item) in [
        ("right", "Set up agents"),
        ("left", "New Claude Code"),
        ("right", "Set up agents"),
        ("right", "New Claude Code"),
        // Only a column counts its rows.
        ("2", "New Claude Code"),
    ] {
        app.key(key);
        app.wait_active("AXMenuItem", item);
    }
    app.key("escape");
    app.wait_gone("AXMenu", "Start an agent");

    // It stays while the pointer is on it and goes when the pointer leaves.
    rest(&mut app, (button.0, button.1 - 300.0));
    rest(&mut app, button);
    app.wait_element("AXMenuItem", "Set up agents");
    rest(&mut app, setup.center());
    app.wait_active("AXMenuItem", "Set up agents");
    rest(&mut app, (button.0, button.1 - 300.0));
    app.wait_gone("AXMenu", "Start an agent");

    rest(&mut app, button);
    app.wait_active("AXMenuItem", "New Claude Code");
    app.key("right");
    app.key("enter");
    app.wait_element("AXWindow", "Settings");
    app.key("escape");
    app.wait_gone("AXWindow", "Settings");

    rest(&mut app, (button.0, button.1 - 300.0));
    rest(&mut app, button);
    app.wait_active("AXMenuItem", "New Claude Code");
    app.key("enter");
    app.wait_gone("AXMenu", "Start an agent");
    app.wait_element("AXButton", "Focus terminal");
}

#[test]
fn browser_menu_has_submenus_a_zoom_row_and_size_fields() {
    let mut app = App::start("browser-menu", &[], None);
    app.click("AXButton", "Browser");
    app.wait_active("AXTextField", "Web address");
    app.click("AXButton", "Browser menu");
    // No bookmark yet, and the zoom row takes no keys.
    for item in ["New Tab", "History", "Passwords and autofill", "Viewport"] {
        app.key("down");
        app.wait_active("AXMenuItem", item);
    }
    app.click("AXButton", "Zoom in");
    app.wait_for("the new zoom in the open menu", |app| {
        app.find("AXButton", "Reset zoom")
            .filter(|button| button.value == "110%")
    });
    app.key("right");
    app.wait_active("AXMenuItem", "Fit panel");
    assert_eq!(app.wait_element("AXMenuItem", "Fit panel").value, "1");
    assert!(app.find("AXTextField", "Width").is_none());
    app.key("down");
    app.key("enter");
    app.wait_gone("AXMenu", "Browser menu");

    app.click("AXButton", "Browser menu");
    let width = app.wait_element("AXTextField", "Width").center();
    app.press_at(MouseButton::Left, width);
    app.wait_active("AXTextField", "Width");
    app.key("cmd-a");
    // Digits are typed here, not picked.
    app.text("7");
    app.text("2");
    app.text("1");
    app.wait_for("the typed width", |app| {
        app.find("AXTextField", "Width")
            .filter(|field| field.value == "721")
    });
    app.key("enter");
    app.key("escape");
    app.wait_gone("AXMenu", "Browser menu");
    app.click("AXButton", "Browser menu");
    app.wait_for("the applied width", |app| {
        app.find("AXTextField", "Width")
            .filter(|field| field.value == "721")
    });
    app.click("AXMenuItem", "Browser settings…");
    app.wait_element("AXButton", "Open links");
}

/// An agent that waits has its own short menu, which goes with its card.
#[test]
fn menu_of_a_waiting_agent_renames_dismisses_and_closes_with_its_card() {
    const CARD: &str = "Terminal, project";
    let mut app = App::start("agent-card", &[], None);
    let root = app.fixture.root().to_owned();
    let claude = root.join("bin/claude");
    let done = root.join("done");
    let script = format!(
        "#!/bin/sh\nwhile [ ! -f {} ]; do /bin/sleep 0.05; done\n",
        done.display()
    );
    fs::write(&claude, script).unwrap();
    fs::set_permissions(&claude, fs::Permissions::from_mode(0o700)).unwrap();
    let start = |app: &mut App| {
        let button = app.wait_element("AXButton", "Add Terminal").center();
        let away = (button.0, button.1 - 300.0);
        app.mouse(MousePhase::Move, MouseButton::Left, away, 0);
        app.mouse(MousePhase::Move, MouseButton::Left, button, 0);
        app.wait_active("AXMenuItem", "New Claude Code");
        app.key("enter");
        app.wait_gone("AXMenu", "Start an agent");
    };
    let open = |app: &mut App, card: &str| {
        let card = app.standing_still("AXButton", card);
        app.press_at(MouseButton::Right, card);
        app.wait_element("AXMenu", "Agent Menu");
    };
    app.key("c");
    start(&mut app);
    open(&mut app, CARD);
    for item in ["Dismiss", "Rename…", "Close Agent"] {
        app.key("down");
        app.wait_active("AXMenuItem", item);
    }
    assert!(app.find("AXMenuItem", "Copy Path").is_none());
    app.key("up");
    app.key("enter");
    app.wait_active("AXTextField", "Panel title");
    app.text("Reviewer");
    app.key("enter");

    // Its agent ends while the menu is open.
    open(&mut app, "Reviewer, project");
    fs::write(&done, "").unwrap();
    app.wait_gone("AXMenu", "Agent Menu");
    app.wait_gone("AXButton", "Reviewer, project");
    fs::remove_file(&done).unwrap();

    start(&mut app);
    app.wait_element("AXButton", "Create new terminal at position 1");
    app.key("enter");
    open(&mut app, CARD);
    app.click("AXMenuItem", "Dismiss");
    app.wait_gone("AXButton", CARD);
    app.wait_element("AXRadioButton", "Claude Code");

    start(&mut app);
    app.wait_element("AXButton", "Create new terminal at position 1");
    app.key("enter");
    open(&mut app, CARD);
    app.click("AXMenuItem", "Close Agent");
    app.click("AXButton", "Close");
    app.wait_gone("AXButton", CARD);
}
