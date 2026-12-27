//! Several windows of workspaces.

use super::{App, DriverRequest, DriverWindow};

const QUIT: &str = "Quit Cate?";

impl App {
    pub(super) fn open_second_window(&mut self) -> DriverWindow {
        let first = self.window().unwrap().id;
        self.key("shift-cmd-n");
        self.wait_for("the second window", |app| {
            app.window().filter(|window| window.id != first)
        })
    }

    fn wait_windows(&mut self, expected: &[isize]) {
        self.wait_for(&format!("only the windows {expected:?}"), |app| {
            let windows = app.driver.windows().unwrap();
            let open = windows.iter().map(|window| window.id).collect::<Vec<_>>();
            (open == expected).then_some(())
        });
    }
}

#[test]
fn closing_the_first_of_two_windows_keeps_cate_running() {
    let mut app = App::start("two-windows", &[], None);
    let first = app.window().unwrap().id;
    let second = app.open_second_window().id;
    app.driver
        .send(&DriverRequest::Close { window: first })
        .unwrap();
    app.wait_windows(&[second]);
    app.wait_element("AXList", "Open a workspace");
}

/// Closing the window that asks counts as Cancel, and the other window asks
/// the next time.
#[test]
fn the_window_that_asks_to_quit_can_be_closed() {
    let warn = [("general-settings.json", r#"{"warnBeforeQuit":true}"#)];
    for menu in [false, true] {
        let mut app = App::start_with("quit-window", &[], None, &warn);
        let first = app.window().unwrap().id;
        let second = app.open_second_window().id;
        app.key("cmd-q");
        app.wait_element("AXWindow", QUIT);
        // The frontmost main window asks.
        assert_eq!(app.window().unwrap().id, second);
        if menu {
            app.key("shift-cmd-w");
        } else {
            app.driver
                .send(&DriverRequest::Close { window: second })
                .unwrap();
        }
        app.wait_windows(&[first]);
        app.wait_element("AXGroup", "Open a surface");
        assert!(app.find("AXWindow", QUIT).is_none());

        app.key("cmd-q");
        app.wait_element("AXWindow", QUIT);
        app.key("escape");
        app.wait_gone("AXWindow", QUIT);
        app.wait_windows(&[first]);
    }
}

#[test]
fn starting_without_a_workspace_shows_welcome() {
    let mut app = App::launch("windows-welcome", &[], None, &[], false);
    app.wait_active("AXButton", "Don't open");
    app.key("enter");
    app.wait_element("AXList", "Open a workspace");
    app.wait_element(
        "AXStaticText",
        "An infinite canvas for your terminals, editors and browsers.",
    );
    // Its list has the keyboard at once, on the folder its computer lists.
    app.wait_active("AXButton", "project");
}
