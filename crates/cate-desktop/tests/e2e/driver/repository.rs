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
    let line = app.wait_for("a line in the middle of the diff", |app| {
        let list = app.find("AXGroup", "Changed files")?;
        app.elements().into_iter().find(|element| {
            let number = element.label.strip_prefix("a line that is long enough ");
            number.is_some_and(|number| (100..1_900).contains(&number.parse().unwrap()))
                && element.center().1 > list.y + list.height / 3.0
        })
    });
    // Keys move the diff, and the list goes with it.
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

/// Commits `file` with `lines` lines in `folder`.
fn commit_lines(folder: &Path, file: &str, lines: usize) {
    fs::write(folder.join(file), numbered(file, lines)).unwrap();
    git(folder, &["add", file]);
    git(folder, &["commit", "--quiet", "-m", file]);
}

#[test]
fn the_changes_tell_how_the_branch_stands_and_fetch_pull_and_push() {
    let mut app = App::start("repository-remote", &[], None);
    let project = app.project();
    // The remote and another person's clone are folders of this test.
    let beside = project.parent().unwrap().to_owned();
    let (origin, other) = (beside.join("origin.git"), beside.join("other"));
    let at = |path: &Path| path.to_str().unwrap().to_owned();
    git(
        &beside,
        &[
            "init",
            "--quiet",
            "--bare",
            "--template=",
            "-b",
            "main",
            "origin.git",
        ],
    );
    git(&project, &["remote", "add", "origin", &at(&origin)]);
    git(&project, &["push", "--quiet", "-u", "origin", "main"]);
    git(
        &beside,
        &["clone", "--quiet", "--template=", &at(&origin), "other"],
    );
    commit_lines(&project, "mine-1.txt", 1);
    commit_lines(&project, "mine-2.txt", 1);
    fs::write(project.join("new.txt"), "new\n").unwrap();

    app.open_changes("new.txt");
    app.wait_element("AXStaticText", "Branch main");
    app.wait_element("AXStaticText", "1 file changed");
    app.wait_element("AXStaticText", "↑2");
    app.wait_element("AXButton", "Refresh");
    for gone in ["Working Tree", "Staged"] {
        assert!(app.find("AXButton", gone).is_none(), "{gone}");
    }
    app.click("AXButton", "Push (2)");
    app.wait_element("AXButton", "Push");
    app.wait_gone("AXStaticText", "↑2");
    let head = |folder: &Path| git(folder, &["rev-parse", "main"]);
    assert_eq!(head(&origin), head(&project));

    git(&other, &["pull", "--quiet", "--ff-only"]);
    commit_lines(&other, "theirs.txt", 1);
    git(&other, &["push", "--quiet"]);
    app.click("AXButton", "Fetch");
    app.wait_element("AXStaticText", "↓1");
    assert!(!project.join("theirs.txt").exists());
    app.click("AXButton", "Pull");
    app.wait_gone("AXStaticText", "↓1");
    assert_eq!(head(&project), head(&other));
    // The list stays, with the file nobody committed.
    app.wait_element("AXButton", "new.txt");
}

#[test]
fn a_rename_is_staged_and_unstaged_as_one() {
    let mut app = App::start("repository-rename", &[], None);
    let project = app.project();
    let contents = numbered("line", 40);
    commit(
        &project,
        &[("before.txt", &contents), ("other.txt", "other\n")],
    );
    fs::rename(project.join("before.txt"), project.join("after.txt")).unwrap();
    fs::write(project.join("other.txt"), "changed\n").unwrap();
    let staged = |project: &Path| git(project, &["diff", "--cached", "--name-status", "-M"]);

    app.open_changes("after.txt");
    app.click("AXButton", "Stage after.txt");
    app.wait_element("AXButton", "Unstage after.txt");
    app.wait_gone("AXButton", "Stage after.txt");
    assert_eq!(staged(&project), "R100\tbefore.txt\tafter.txt\n");
    app.click("AXButton", "Unstage after.txt");
    app.wait_element("AXButton", "Stage after.txt");
    assert_eq!(staged(&project), "");
    let indexed = git(&project, &["ls-files", "before.txt", "after.txt"]);
    assert_eq!(indexed, "before.txt\n");
    assert_eq!(
        fs::read_to_string(project.join("after.txt")).unwrap(),
        contents
    );
}

#[test]
fn discard_asks_and_restores_only_that_file() {
    const DISCARD: &str = "Discard working changes to lose.txt? Staged changes will be preserved.";
    let mut app = App::start("repository-discard", &[], None);
    let project = app.project();
    commit(&project, &[("keep.txt", "old\n"), ("lose.txt", "old\n")]);
    let write = |file: &str, text: &str| fs::write(project.join(file), text).unwrap();
    let read = |file: &str| fs::read_to_string(project.join(file)).unwrap();
    write("lose.txt", "staged\n");
    git(&project, &["add", "lose.txt"]);
    write("lose.txt", "working\n");
    write("keep.txt", "working\n");
    write("new.txt", "new\n");

    app.open_changes("lose.txt");
    // An untracked file has no older version, and Cancel keeps it.
    app.click("AXButton", "Discard new.txt");
    app.wait_element("AXWindow", "Delete untracked file new.txt?");
    app.click("AXButton", "Cancel");
    app.wait_gone("AXWindow", "Delete untracked file new.txt?");
    app.click("AXButton", "Discard lose.txt");
    app.wait_element("AXWindow", DISCARD);
    assert_eq!(read("lose.txt"), "working\n");
    // Another file may change while the question is open.
    write("keep.txt", "later\n");
    app.click("AXButton", "OK");
    app.wait_gone("AXButton", "Discard lose.txt");
    app.wait_element("AXButton", "Unstage lose.txt");
    assert_eq!(read("lose.txt"), "staged\n");
    assert_eq!(read("keep.txt"), "later\n");
    assert_eq!(read("new.txt"), "new\n");
    assert_eq!(git(&project, &["show", ":lose.txt"]), "staged\n");
    assert_eq!(git(&project, &["show", ":keep.txt"]), "old\n");

    // The file changed after the question was asked: it stays.
    app.click("AXButton", "Discard keep.txt");
    let question = DISCARD.replace("lose.txt", "keep.txt");
    app.wait_element("AXWindow", &question);
    write("keep.txt", "newer\n");
    app.click("AXButton", "OK");
    app.click("AXButton", "Dismiss");
    app.wait_gone("AXButton", "Dismiss");
    assert_eq!(read("keep.txt"), "newer\n");
}

#[test]
fn a_commit_tells_its_counts_and_opens_the_working_file() {
    let mut app = App::start("repository-commit-view", &[], None);
    let project = app.project();
    commit(&project, &[("a.txt", "1\n2\n"), ("b.txt", "b\n")]);
    fs::write(project.join("a.txt"), "1\nthree\nfour\n").unwrap();
    fs::remove_file(project.join("b.txt")).unwrap();
    git(&project, &["add", "--all"]);
    git(&project, &["commit", "--quiet", "-m", "Second"]);
    let hash = git(&project, &["rev-parse", "HEAD"]);
    git(&project, &["checkout", "--quiet", "-b", "topic"]);
    commit(&project, &[("c.txt", "c\n")]);
    git(&project, &["checkout", "--quiet", "main"]);
    fs::write(project.join("new.txt"), "new\n").unwrap();

    app.open_changes("new.txt");
    app.wait_element("Heading", "Changes");
    app.wait_element("AXStaticText", "1 file, +1 −0");
    app.click("AXButton", "History");
    app.click("AXButton", "Second");
    app.wait_element("Heading", &format!("Commit {}", &hash[..8]));
    app.wait_element("AXStaticText", "2 files, +2 −2");
    let row = app.wait_element("AXButton", "a.txt");
    assert!(row.help.contains("+2 −1"), "{}", row.help);
    assert!(app.find("AXButton", "Open b.txt").is_none());
    app.click("AXButton", "Working changes");
    app.wait_element("Heading", "Changes");
    app.wait_element("AXButton", "new.txt");
    assert!(app.find("AXButton", "Working changes").is_none());

    app.click("AXButton", "Branches");
    app.click("AXButton", "topic");
    app.wait_element("Heading", "main → topic");
    app.wait_element("AXButton", "Open c.txt");
    app.wait_element("AXStaticText", "1 file, +1 −0");
    app.click("AXButton", "Working changes");

    app.click("AXButton", "History");
    app.click("AXButton", "Second");
    app.click("AXButton", "Open a.txt");
    app.wait_gone("AXWindow", "Repository");
    app.wait_for("the working file in the Editor", |app| {
        app.find("AXTextArea", "File contents")
            .filter(|editor| editor.value == "1\nthree\nfour\n")
    });
}

#[test]
fn the_dialog_names_the_repository_and_its_checkouts() {
    let mut app = App::start("repository-checkouts", &[], None);
    let project = app.project();
    commit(&project, &[("a.txt", "a\n")]);
    let linked = project.with_file_name("topic");
    let path = linked.to_str().unwrap().to_owned();
    git(
        &project,
        &["worktree", "add", "--quiet", "-b", "topic", &path],
    );
    fs::write(project.join("here.txt"), "here\n").unwrap();
    fs::write(linked.join("there.txt"), "there\n").unwrap();

    app.open_changes("here.txt");
    let name = project.file_name().unwrap().to_str().unwrap().to_owned();
    app.wait_element("Heading", &name);
    // The commit area stands beside the files.
    let files = app.wait_element("AXGroup", "Changed files");
    let area = app.wait_element("AXGroup", "Commit area");
    assert!(area.x >= files.x + files.width);
    app.click("AXButton", "Changes worktree: topic");
    app.wait_element("AXButton", "there.txt");
    assert!(app.find("AXButton", "here.txt").is_none());
    app.click("AXButton", "Changes worktree: Primary checkout");
    app.wait_element("AXButton", "here.txt");

    // The pull request list has its way to the GitHub settings, too.
    app.click("AXButton", "Pull Requests");
    app.wait_element("AXTextField", "Search pull requests");
    let settings = |element: &Element| element.label == "GitHub settings";
    assert_eq!(
        app.elements().iter().filter(|&row| settings(row)).count(),
        2
    );
}
