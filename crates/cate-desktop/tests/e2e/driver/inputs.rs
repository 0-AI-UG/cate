//! Held keys, the middle button, the clipboard, the size and place of a
//! window and what macOS is told about an element.

use super::{App, DriverRequest, Element, MouseButton, MousePhase, fs};
use std::time::Duration;

#[test]
fn a_terminal_program_gets_the_middle_button_and_the_held_keys() {
    let mut app = App::start(
        "held-keys",
        &[],
        Some(concat!(
            "/bin/stty raw -echo || exit 1; printf '\\033[?1000h\\033[?1006hready'; ",
            "exec /bin/cat > \"$HOME/typed\"",
        )),
    );
    app.click("AXButton", "Terminal");
    app.click("AXButton", "Focus terminal");
    let typed = app.fixture.root().join("home/typed");
    let at = app.wait_element("AXButton", "Focus terminal").center();
    for (held, button, code) in [
        ("", MouseButton::Middle, 1),
        ("alt", MouseButton::Left, 8),
        ("alt-ctrl", MouseButton::Middle, 25),
    ] {
        let press = format!("\x1b[<{code};");
        // The program may ask for the mouse only after the first press.
        app.wait_for(&format!("a press with the code {code}"), |app| {
            app.click_with(held, button, at);
            std::thread::sleep(Duration::from_millis(200));
            let bytes = fs::read_to_string(&typed).ok()?;
            bytes.contains(&press).then_some(())
        });
    }
}

#[test]
fn copy_and_paste_use_the_apps_own_clipboard() {
    let mut app = App::start("own-clipboard", &[("notes.txt", "from Cate")], None);
    app.edit_notes();
    app.key("cmd-a");
    app.key("cmd-c");
    app.wait_for("the copied text", |app| {
        (app.driver.clipboard().unwrap() == "from Cate").then_some(())
    });
    let other = "f\u{fc}r Cate\nline two\n";
    app.driver
        .send(&DriverRequest::SetClipboard(other.into()))
        .unwrap();
    app.key("cmd-v");
    app.wait_for("the pasted text", |app| {
        app.find("AXTextArea", "File contents")
            .filter(|editor| editor.value == other)
    });
}

#[test]
fn a_window_takes_a_new_size_and_a_tab_dragged_to_it_from_another_window() {
    let mut app = App::start("window-place", &[("notes.txt", "")], None);
    let main = app.window().unwrap().id;
    app.click("AXButton", "Files");
    app.wait_element("AXTextField", "Filter files");
    app.wait_draft();
    app.click("AXButton", "New Tab");
    app.wait_element("AXGroup", "Open a surface");
    app.key("b");
    app.detach("Browser");
    app.driver
        .send(&DriverRequest::Resize {
            window: main,
            width: 1000.0,
            height: 640.0,
        })
        .unwrap();
    let (from, to) = app.wait_for("the new size", |app| {
        let windows = app.driver.windows().unwrap();
        let main = windows.iter().find(|window| window.id == main)?.clone();
        let from = windows.into_iter().find(|window| window.key)?;
        ((main.width, main.height) == (1000.0, 640.0)).then_some((from, main))
    });
    // Its content follows the window.
    app.wait_for("the content to end at the new right edge", |app| {
        let elements = app.driver.elements(main).unwrap();
        let edge = |element: &Element| element.x + element.width;
        let last = elements.iter().map(edge).fold(0.0, f64::max);
        (last == 1000.0).then_some(())
    });
    let start = app.wait_element("AXRadioButton", "Browser").center();
    // Beside the tab of the first window, seen from the second.
    let elements = app.driver.elements(main).unwrap();
    let tab = super::unique(&elements, "AXRadioButton", "Untitled").unwrap();
    let beside = (tab.x + tab.width + 24.0, tab.center().1);
    let end = (to.x - from.x + beside.0, to.y - from.y + beside.1);
    app.mouse(MousePhase::Move, MouseButton::Left, start, 0);
    app.mouse(MousePhase::Down, MouseButton::Left, start, 1);
    for step in 1..=8 {
        let part = f64::from(step) / 8.0;
        let at = (
            start.0 + (end.0 - start.0) * part,
            start.1 + (end.1 - start.1) * part,
        );
        app.mouse(MousePhase::Drag, MouseButton::Left, at, 1);
    }
    app.mouse(MousePhase::Up, MouseButton::Left, end, 1);
    app.wait_for("the tab in the only window left", |app| {
        let windows = app.driver.windows().unwrap();
        (windows.len() == 1 && windows[0].id == main).then_some(())
    });
    app.wait_element("AXRadioButton", "Browser");
}

#[test]
fn macos_is_told_what_is_a_dialog_what_is_selected_and_what_a_tooltip_adds() {
    let mut app = App::start("told", &[("notes.txt", "")], None);
    let settings = app.wait_element("AXButton", "Settings");
    assert_eq!(settings.help, "Settings");
    app.click("AXButton", "Settings");
    let dialog = app.wait_element("AXWindow", "Settings");
    assert_eq!(dialog.subrole, "AXDialog");
    app.key("escape");
    app.wait_gone("AXWindow", "Settings");

    super::open_worktrees_menu(&mut app);
    app.create_worktree("topic");
    app.standing_still("AXGroup", "topic");
    // On the name: the middle of a row has the buttons it shows under the
    // pointer.
    let topic = app.wait_element("AXGroup", "topic");
    app.press_at(MouseButton::Left, (topic.x + 24.0, topic.center().1));
    for (row, selected) in [("main", false), ("topic", true)] {
        app.wait_for(row, |app| {
            app.find("AXGroup", row)
                .filter(|row| row.selected == selected)
        });
    }
}
