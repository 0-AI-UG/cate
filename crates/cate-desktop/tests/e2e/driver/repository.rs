//! The Changes of the Repository dialog.

use super::{App, DriverRequest, Element, MouseButton, git};
use std::{fs, path::Path};

impl App {
    /// Opens the Repository dialog once it lists this change.
    fn open_changes(&mut self, file: &str) {
        self.click("AXButton", "Repository");
        self.wait_element("AXButton", file);
    }

    /// Turns the wheel over the list of changed files.
    fn scroll_changes(&mut self, dy: i32) {
        let list = self.wait_element("AXGroup", "Changed files");
        let (x, y) = list.center();
        let window = self.window().unwrap().id;
        self.driver
            .send(&DriverRequest::Scroll {
                window,
                x,
                y,
                dx: 0,
                dy,
            })
            .unwrap();
    }

    /// Clicks an element of the list, scrolling it into view as a person would.
    fn click_change(&mut self, role: &str, label: &str) {
        let at = self.wait_for(&format!("{label} in view"), |app| {
            let list = app.find("AXGroup", "Changed files")?;
            let (x, y) = app.find(role, label)?.center();
            if y > list.y + list.height {
                app.scroll_changes(-100);
            } else if y < list.y {
                app.scroll_changes(100);
            } else {
                return Some((x, y));
            }
            None
        });
        self.press_at(MouseButton::Left, at);
    }

    fn diff(&mut self) -> Option<Element> {
        self.elements()
            .into_iter()
            .find(|element| element.label.starts_with("Diff"))
    }
}

fn numbered(name: &str, lines: usize) -> String {
    (0..lines).map(|line| format!("{name} {line}\n")).collect()
}

/// Commits `files` in place of the fixture's empty commit.
fn commit(project: &Path, files: &[(&str, &str)]) {
    for (file, contents) in files {
        fs::write(project.join(file), contents).unwrap();
    }
    git(project, &["add", "--all"]);
    git(project, &["commit", "--quiet", "-m", "Files"]);
}

#[test]
fn a_large_diff_is_loaded_on_demand_and_scrolls_with_the_list() {
    let mut app = App::start("repository-large", &[], None);
    let project = app.project();
    commit(
        &project,
        &[("a.txt", ""), ("b.txt", "b\n"), ("c.txt", "c\n")],
    );
    // More than one reply carried before, and more than shows by itself.
    let long = numbered("a line that is long enough", 2_000);
    fs::write(project.join("a.txt"), &long).unwrap();
    fs::write(project.join("b.txt"), numbered("many", 20_001)).unwrap();
    fs::write(project.join("c.txt"), "changed\n").unwrap();

    app.open_changes("a.txt");
    app.click("AXButton", "a.txt");
    app.wait_for("the diff of a.txt", |app| app.diff());
    // The next file follows the last line of the diff, in the same list.
    app.wait_gone("AXButton", "b.txt");
    app.scroll_changes(-10_000);
    app.wait_for("a line in the middle of the diff", |app| {
        app.find("AXStaticText", "a line that is long enough 650")
    });
    // Keys move the diff, and the list goes with it.
    let line = app.wait_element("AXStaticText", "a line that is long enough 650");
    app.press_at(MouseButton::Left, line.center());
    app.key("home");
    app.wait_element("AXStaticText", "a line that is long enough 0");
    app.key("end");
    app.wait_element("AXStaticText", "a line that is long enough 1999");
    app.scroll_changes(-1_000_000);
    app.click_change("AXButton", "b.txt");
    app.click_change("AXButton", "Load large diff");
    app.wait_gone("AXButton", "Load large diff");
    app.wait_for("the diff of b.txt", |app| app.diff());
    app.scroll_changes(-10_000_000);
    app.wait_element("AXButton", "c.txt");
}

#[test]
fn a_change_of_hundreds_of_files_lists_every_file_with_its_counts() {
    let mut app = App::start("repository-many", &[], None);
    let project = app.project();
    for index in 0..900 {
        let lines = numbered("new", if index == 899 { 7 } else { 1 });
        fs::write(project.join(format!("file-{index:03}.txt")), lines).unwrap();
    }
    app.open_changes("file-000.txt");
    app.click("AXButton", "Changes");
    let counted = |file: &'static str, lines: &'static str| {
        move |app: &mut App| {
            app.find("AXButton", file)
                .filter(|row| row.help.contains(lines))
        }
    };
    app.wait_for(
        "the counts of the first file",
        counted("file-000.txt", "+1"),
    );
    app.scroll_changes(-1_000_000);
    app.wait_for("the counts of the last file", counted("file-899.txt", "+7"));
    assert!(app.find("AXButton", "file-000.txt").is_none());
}
