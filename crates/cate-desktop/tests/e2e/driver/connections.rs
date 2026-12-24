//! A workspace whose connection breaks, and how it comes back.

use super::{App, MouseButton, start_desktop, start_engine};
use std::{
    fs,
    process::Command,
    time::{Duration, Instant},
};

#[test]
fn a_dropped_workspace_cannot_be_used_until_it_is_back_and_says_so_in_one_line() {
    let mut app = App::start("dropped-workspace", &[("notes.txt", "end\n")], None);
    app.edit_notes();
    app.key("cmd-up");
    app.text("kept ");
    app.key("cmd-s");
    app.wait_shown("kept end\n", false);
    let editor = app.wait_element("AXTextArea", "File contents");
    // Beside the card, which lies in the middle.
    let corner = (editor.x + 20.0, editor.y + 10.0);

    app.engine.kill().unwrap();
    app.wait_element("AXGroup", "Reconnecting");
    app.wait_element("AXStaticText", "Last connected just now.");
    // One quiet line, with what helps.
    app.wait_element("AXButton", "Try again");
    app.wait_element("AXButton", "Close Workspace");

    // Neither the keyboard nor the pointer reaches the Editor.
    app.text("lost");
    app.press_at(MouseButton::Left, corner);
    app.text("lost");
    // Long enough for the app to have tried to start the runtime itself.
    let until = Instant::now() + Duration::from_millis(2500);
    while Instant::now() < until {
        let text = app.find("AXTextArea", "File contents").unwrap();
        assert_eq!(text.value, "kept end\n");
        assert!(!text.focused, "the covered Editor has the keyboard");
        std::thread::sleep(Duration::from_millis(20));
    }

    app.engine = start_engine(&mut app.serve);
    app.wait_for("the workspace to be back", |app| {
        app.find("AXGroup", "Reconnecting").is_none().then_some(())
    });
    // The Editor has the keyboard again without a click.
    app.wait_focused("AXTextArea File contents");
    app.text("on ");
    app.wait_shown("kept on end\n", true);
}

/// The main window has what helps; a detached one only says what happens.
#[test]
fn a_detached_window_of_a_dropped_workspace_cannot_be_used_either() {
    let mut app = App::start("dropped-detached", &[("notes.txt", "end\n")], None);
    let main = app.window().unwrap().id;
    app.edit_notes();
    app.key("cmd-up");
    app.detach("Untitled");
    app.click("AXTextArea", "File contents");
    app.key("cmd-up");

    app.engine.kill().unwrap();
    app.wait_element("AXGroup", "Reconnecting");
    app.wait_element("AXStaticText", "Last connected just now.");
    assert!(app.find("AXButton", "Try again").is_none());
    let others = app.driver.elements(main).unwrap();
    assert!(others.iter().any(|element| element.label == "Try again"));
    app.text("lost");
    let until = Instant::now() + Duration::from_millis(500);
    while Instant::now() < until {
        let text = app.find("AXTextArea", "File contents").unwrap();
        assert_eq!(text.value, "end\n");
        std::thread::sleep(Duration::from_millis(20));
    }

    app.engine = start_engine(&mut app.serve);
    app.wait_for("the workspace to be back", |app| {
        app.find("AXGroup", "Reconnecting").is_none().then_some(())
    });
    app.wait_focused("AXTextArea File contents");
    app.text("on ");
    app.wait_shown("on end\n", true);
}

/// Its runtime ran on, so the next launch connects to it again by itself.
#[test]
fn a_launch_connects_again_to_a_listed_workspace_that_runs() {
    let mut app = App::start("launch-connects", &[], None);
    let project = app.project();
    let other = app.fixture.root().join("other");
    fs::create_dir(&other).unwrap();
    let mut serve = Command::new(app.serve.get_program());
    serve
        .env_clear()
        .current_dir(app.fixture.root())
        .args(app.serve.get_args().map(|arg| {
            if arg == project.as_os_str() {
                other.as_os_str()
            } else {
                arg
            }
        }));
    let mut runtime = start_engine(&mut serve);
    app.wait_for("the running folder", |app| {
        app.find_in("Running in background", "AXButton", "Open other")
    });
    app.click("AXButton", "Open other");
    app.click("AXButton", "Trust and open");
    let listed = |app: &mut App, section: &str| {
        let elements = app.elements();
        let start = elements.iter().position(|e| e.label == section)?;
        elements[start + 1..]
            .iter()
            .take_while(|e| e.depth > elements[start].depth)
            .any(|e| e.label.ends_with("/other"))
            .then_some(())
    };
    app.wait_for("the opened folder", |app| listed(app, "Workspaces"));

    // The app dies, so it leaves no workspace.
    app.desktop.kill().unwrap();
    app.desktop.wait().unwrap();
    (app.driver, app.desktop) = start_desktop(app.fixture.root(), true);
    app.wait_element("AXButton", "Settings");
    app.wait_for("the workspace to be in use again", |app| {
        listed(app, "Workspaces")
    });
    assert!(listed(&mut app, "Not open").is_none());
    runtime.kill().unwrap();
}
