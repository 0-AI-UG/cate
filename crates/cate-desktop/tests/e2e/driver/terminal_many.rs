//! More terminals than a person usually opens.

use super::App;
use std::{fs, time::Duration};

const COUNT: usize = 12;

/// Every terminal on the canvas runs and has the size of its panel, which
/// only a shown terminal gets.
#[test]
fn twelve_terminals_on_a_canvas_all_run_and_are_shown() {
    let mut app = App::start(
        "terminal-many",
        &[],
        Some(
            "size() { /bin/stty size > \"$HOME/size-$$\"; }; trap size WINCH; \
             : > \"$HOME/runs-$$\"; while :; do /bin/sleep 0.05; done",
        ),
    );
    let home = app.fixture.root().join("home");
    let named = |start: &str| {
        fs::read_dir(&home)
            .unwrap()
            .filter(|entry| {
                let name = entry.as_ref().unwrap().file_name();
                name.to_string_lossy().starts_with(start)
            })
            .count()
    };
    app.key("c");
    for count in 1..=COUNT {
        app.click("AXButton", "Add Terminal");
        // Beside another panel it asks where.
        if count > 1 {
            app.wait_element("AXButton", "Create new terminal at position 1");
            app.key("1");
        }
        app.wait_for("the terminal to run", |_| {
            (named("runs-") >= count).then_some(())
        });
        std::thread::sleep(Duration::from_millis(300));
    }
    app.wait_for("every terminal to take its panel's size", |_| {
        (named("size-") == COUNT).then_some(())
    });
    assert_eq!(named("runs-"), COUNT);
}
