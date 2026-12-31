//! The Changes of the Repository dialog.

use super::{App, DriverRequest, Element, MouseButton, git, start_engine};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

impl App {
    /// Opens the Repository dialog once it lists this change.
    fn open_changes(&mut self, file: &str) {
        // The dialog is three quarters of the window: in the window a test
        // starts with, its list shows only a few rows.
        self.tall_window();
        self.click("AXButton", "Repository");
        self.wait_element("AXButton", file);
    }

    pub(super) fn tall_window(&mut self) {
        let window = self.window().unwrap().id;
        self.driver
            .send(&DriverRequest::Resize {
                window,
                width: 1400.0,
                height: 900.0,
            })
            .unwrap();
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

    // A deleted file comes back.
    fs::remove_file(project.join("lose.txt")).unwrap();
    app.click("AXButton", "Discard lose.txt");
    app.wait_element("AXWindow", DISCARD);
    app.click("AXButton", "OK");
    app.wait_gone("AXButton", "Discard lose.txt");
    assert_eq!(read("lose.txt"), "staged\n");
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
    git(&project, &["branch", "--quiet", "before", "HEAD^"]);
    fs::write(project.join("new.txt"), "new\n").unwrap();

    app.open_changes("new.txt");
    app.wait_element("Heading", "Changes");
    app.wait_element("AXStaticText", "1 file, +1 −0");
    app.click("AXButton", "History");
    let row = app.wait_element("AXButton", "Second");
    let author = git(&project, &["show", "-s", "--format=%an"]);
    let made = format!("{}, {}, ", &hash[..7], author.trim());
    let age = row.help.strip_prefix(&made).expect(&row.help);
    assert!(age == "just now" || age.ends_with("m ago"), "{age}");
    app.click_settled("Second");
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
    // Nothing of main is missing in topic, and one commit in before.
    app.click_settled("Review branch before");
    app.wait_element("Heading", "before → main");
    app.wait_element("AXButton", "Open a.txt");
    app.wait_element("AXStaticText", "2 files, +2 −2");
    app.click("AXButton", "Working changes");

    app.click("AXButton", "History");
    app.click_settled("Second");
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
    app.click("AXButton", "Changes worktree: main");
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

impl App {
    /// Chooses an entry of the diff's Display menu.
    fn toggle_display(&mut self, entry: &str) {
        self.click("AXButton", "Display");
        self.click("AXMenuItem", entry);
        self.wait_gone("AXMenu", "Display");
    }

    /// Clicks a button that others above it may still move.
    pub(super) fn click_settled(&mut self, label: &str) {
        let at = self.standing_still("AXButton", label);
        self.press_at(MouseButton::Left, at);
    }

    /// Waits for a text whose place is known, such as a line of a diff.
    fn wait_labelled(&mut self, line: &str) -> Element {
        self.wait_for(&format!("the line {line:?}"), |app| {
            app.elements()
                .into_iter()
                .find(|element| element.label == line)
        })
    }
}

/// Adds the checkout `topic` beside the project, on a branch of that name.
fn linked_checkout(project: &Path) -> PathBuf {
    let linked = project.with_file_name("topic");
    let path = linked.to_str().unwrap();
    git(
        project,
        &["worktree", "add", "--quiet", "-b", "topic", path],
    );
    linked
}

#[test]
fn ignore_whitespace_hides_the_whitespace_only_file() {
    let mut app = App::start("repository-whitespace", &[], None);
    let project = app.project();
    commit(&project, &[("space.txt", "a b\n"), ("text.txt", "a\n")]);
    fs::write(project.join("space.txt"), "a   b\n").unwrap();
    fs::write(project.join("text.txt"), "b\n").unwrap();
    app.open_changes("space.txt");
    app.toggle_display("Ignore whitespace");
    app.wait_gone("AXButton", "space.txt");
    app.wait_element("AXButton", "text.txt");
    app.toggle_display("Ignore whitespace");
    app.wait_element("AXButton", "space.txt");
}

#[test]
fn collapse_all_closes_every_expanded_diff() {
    let mut app = App::start("repository-collapse", &[], None);
    let project = app.project();
    commit(&project, &[("a.txt", "a\n"), ("b.txt", "b\n")]);
    fs::write(project.join("a.txt"), "first\n").unwrap();
    fs::write(project.join("b.txt"), "second\n").unwrap();
    app.open_changes("a.txt");
    let collapse = app.find("AXButton", "Collapse all").unwrap();
    assert!(!collapse.enabled);
    app.click_settled("a.txt");
    app.wait_labelled("first");
    app.click_settled("b.txt");
    app.wait_labelled("second");
    app.click_settled("Focus a.txt");
    app.click_settled("Focus b.txt");
    app.wait_element("AXButton", "Focus a.txt");
    app.click("AXButton", "Collapse all");
    app.wait_for("no diff to collapse", |app| {
        let collapse = app.find("AXButton", "Collapse all")?;
        (!collapse.enabled && app.diff().is_none()).then_some(())
    });
    assert!(app.find("AXButton", "Focus a.txt").is_none());
}

#[test]
fn the_display_of_a_diff_changes_how_it_is_laid_out() {
    let mut app = App::start("repository-display", &[], None);
    let project = app.project();
    let text = |word: &str| format!("one {word} three\n{}", numbered("line", 40));
    commit(&project, &[("a.txt", &text("two")), ("b.txt", "b\n")]);
    fs::write(project.join("a.txt"), text("other")).unwrap();
    let long = "a long line that goes on ".repeat(20);
    fs::write(project.join("b.txt"), format!("{long}\nbelow\n")).unwrap();
    app.open_changes("a.txt");
    app.click("AXButton", "a.txt");
    let places = |app: &mut App| {
        let elements = app.elements();
        let place = |line: &str| {
            let element = elements.iter().find(|row| row.label == line)?;
            Some((element.x, element.y))
        };
        Some((place("one two three")?, place("one other three")?))
    };
    let below = |app: &mut App| {
        app.wait_for("one version below the other", |app| {
            let (old, new) = places(app)?;
            (old.0 == new.0 && old.1 < new.1).then_some(())
        });
    };
    below(&mut app);
    app.toggle_display("Side-by-side diff");
    app.wait_for("both versions in one row", |app| {
        let (old, new) = places(app)?;
        (old.0 < new.0 && old.1 == new.1).then_some(())
    });
    app.toggle_display("Side-by-side diff");
    below(&mut app);

    // Lines far from the change show with the whole file.
    let far = |app: &mut App| app.elements().iter().any(|row| row.label == "line 6");
    assert!(!far(&mut app));
    app.toggle_display("Full file context");
    app.wait_for("a line far from the change", |app| far(app).then_some(()));
    app.toggle_display("Full file context");
    app.wait_for("only the lines around the change", |app| {
        (!far(app)).then_some(())
    });

    app.click("AXButton", "Collapse all");
    app.click_settled("b.txt");
    let whole = app.wait_labelled("below").y;
    app.toggle_display("Wrap lines");
    app.wait_for("the long line in several rows", |app| {
        let elements = app.elements();
        let below = elements.iter().find(|row| row.label == "below")?;
        (below.y > whole).then_some(())
    });
    app.toggle_display("Wrap lines");
    app.wait_for("the long line in one row", |app| {
        let elements = app.elements();
        let below = elements.iter().find(|row| row.label == "below")?;
        (below.y == whole).then_some(())
    });
}

#[test]
fn staging_in_a_linked_worktree_keeps_the_primary_index() {
    let mut app = App::start("repository-linked", &[], None);
    let project = app.project();
    commit(&project, &[("a.txt", "a\n")]);
    let linked = linked_checkout(&project);
    fs::write(project.join("a.txt"), "primary\n").unwrap();
    fs::write(linked.join("a.txt"), "linked\n").unwrap();
    app.open_changes("a.txt");
    app.click("AXButton", "Changes worktree: topic");
    app.click("AXButton", "a.txt");
    app.wait_labelled("linked");
    assert!(app.elements().iter().all(|row| row.label != "primary"));
    // Another program goes on writing there.
    fs::write(linked.join("a.txt"), "followed\n").unwrap();
    app.wait_labelled("followed");

    let index = fs::read(project.join(".git/index")).unwrap();
    app.click("AXButton", "Stage a.txt");
    app.wait_element("AXButton", "Unstage a.txt");
    assert_eq!(git(&linked, &["show", ":a.txt"]), "followed\n");
    assert_eq!(fs::read(project.join(".git/index")).unwrap(), index);
    app.click("AXButton", "Unstage a.txt");
    app.wait_element("AXButton", "Stage a.txt");
    assert_eq!(git(&linked, &["show", ":a.txt"]), "a\n");
    assert_eq!(fs::read(project.join(".git/index")).unwrap(), index);
    assert_eq!(
        fs::read_to_string(project.join("a.txt")).unwrap(),
        "primary\n"
    );
}

#[test]
fn a_partly_staged_file_is_one_row_and_all_files_stage_together() {
    let mut app = App::start("repository-partly", &[], None);
    let project = app.project();
    commit(&project, &[("a.txt", "a\n"), ("b.txt", "b\n")]);
    fs::write(project.join("a.txt"), "staged\n").unwrap();
    git(&project, &["add", "a.txt"]);
    fs::write(project.join("a.txt"), "working\n").unwrap();
    fs::write(project.join("b.txt"), "working\n").unwrap();
    app.open_changes("a.txt");
    app.wait_labelled("Partly staged");
    let row = |row: &&Element| row.role == "AXButton" && row.label == "a.txt";
    assert_eq!(app.elements().iter().filter(row).count(), 1);
    let index = |file: &str| git(&project, &["show", &format!(":{file}")]);
    app.click("AXButton", "Stage All");
    app.wait_gone("AXButton", "Stage a.txt");
    app.wait_gone("AXButton", "Stage b.txt");
    assert_eq!(
        (index("a.txt"), index("b.txt")),
        ("working\n".into(), "working\n".into())
    );
    app.click("AXButton", "Unstage All");
    app.wait_gone("AXButton", "Unstage a.txt");
    app.wait_gone("AXButton", "Unstage b.txt");
    assert_eq!(
        (index("a.txt"), index("b.txt")),
        ("a\n".into(), "b\n".into())
    );
    assert_eq!(
        fs::read_to_string(project.join("a.txt")).unwrap(),
        "working\n"
    );
}

#[test]
fn commit_publishes_the_staged_bytes_and_message() {
    let mut app = App::start("repository-commit", &[], None);
    let project = app.project();
    commit(&project, &[("a.txt", "a\n"), ("b.txt", "b\n")]);
    fs::write(project.join("a.txt"), "staged\n").unwrap();
    git(&project, &["add", "a.txt"]);
    fs::write(project.join("a.txt"), "working\n").unwrap();
    fs::write(project.join("b.txt"), "working\n").unwrap();
    app.open_changes("a.txt");
    app.click("AXTextArea", "Commit message");
    app.wait_active("AXTextArea", "Commit message");
    app.text("Say it exactly");
    app.click("AXButton", "Commit");
    app.wait_for("the commit", |_| {
        (git(&project, &["log", "-1", "--format=%B"]).trim() == "Say it exactly").then_some(())
    });
    let changed = git(&project, &["show", "--format=", "--name-only", "HEAD"]);
    assert_eq!(changed.trim(), "a.txt");
    assert_eq!(git(&project, &["show", "HEAD:a.txt"]), "staged\n");
    assert_eq!(
        fs::read_to_string(project.join("a.txt")).unwrap(),
        "working\n"
    );
    app.wait_for("an empty message", |app| {
        app.find("AXTextArea", "Commit message")
            .filter(|message| message.value.is_empty())
    });
    app.wait_element("AXButton", "Stage a.txt");
}

#[test]
fn an_outside_checkout_asks_for_trust_before_its_file_opens() {
    let mut app = App::start("repository-outside", &[], None);
    let project = app.project();
    commit(&project, &[("a.txt", "a\n")]);
    let linked = linked_checkout(&project);
    fs::write(linked.join("a.txt"), "linked\n").unwrap();
    fs::write(project.join("b.txt"), "b\n").unwrap();
    app.open_changes("b.txt");
    app.click("AXButton", "Changes worktree: topic");
    app.wait_element("AXButton", "Stage a.txt");
    let indexes = [".git/index", ".git/worktrees/topic/index"].map(|index| project.join(index));
    let before = indexes.clone().map(|index| fs::read(index).unwrap());
    // The runtime of the other folder, which this test starts itself.
    let mut serve = app.folder_runtime(&linked);
    let _engine = start_engine(&mut serve);
    app.click("AXButton", "Open a.txt");
    app.wait_element("AXButton", "Trust and open");
    assert!(app.find("AXTextArea", "File contents").is_none());
    app.click("AXButton", "Trust and open");
    app.wait_for("the file of the other checkout", |app| {
        app.find("AXTextArea", "File contents")
            .filter(|editor| editor.value == "linked\n")
    });
    assert_eq!(indexes.map(|index| fs::read(index).unwrap()), before);
}

#[test]
fn history_shows_the_files_of_a_commit() {
    let mut app = App::start("repository-history", &[], None);
    let project = app.project();
    // A root commit that has files.
    fs::write(project.join("root.txt"), "root\n").unwrap();
    git(&project, &["add", "--all"]);
    git(
        &project,
        &["commit", "--quiet", "--amend", "-m", "The root"],
    );
    fs::write(project.join("later.txt"), "later\n").unwrap();
    git(&project, &["add", "--all"]);
    git(&project, &["commit", "--quiet", "-m", "The second"]);
    let linked = linked_checkout(&project);
    fs::write(linked.join("there.txt"), "there\n").unwrap();
    fs::write(project.join("here.txt"), "here\n").unwrap();
    app.open_changes("here.txt");
    app.click("AXButton", "Changes worktree: topic");
    app.wait_element("AXButton", "there.txt");
    for (title, file, other, line) in [
        ("The second", "later.txt", "root.txt", "later"),
        ("The root", "root.txt", "later.txt", "root"),
    ] {
        app.click("AXButton", "History");
        app.click_settled(title);
        app.click_settled(file);
        app.wait_labelled(line);
        assert!(app.find("AXButton", other).is_none());
        app.click("AXButton", "Working changes");
        // The changes stay those of the checkout chosen before.
        app.wait_element("AXButton", "there.txt");
        assert!(app.find("AXButton", "here.txt").is_none());
    }
}

/// Answers as `gh` signed in as `cate-fixture`, with one pull request.
fn write_gh(root: &Path) {
    let gh = root.join("bin/gh");
    fs::write(
        &gh,
        r#"#!/bin/sh
case "$1 ${2-}" in
    "--version ") echo "gh version 2.96.0" ;;
    "auth status") exit 0 ;;
    "pr view") exec /bin/cat "$HOME/pull-request.json" ;;
    "pr checkout") exec /usr/bin/git checkout --quiet -b "$5" theirs ;;
    "api user") echo cate-fixture ;;
    "api --hostname"|"api graphql")
        for arg in "$@"; do
            if [ "$arg" = graphql ]; then exec /bin/cat "$HOME/pull-requests.json"; fi
        done
        echo cate-fixture ;;
    *) exit 9 ;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(&gh, fs::Permissions::from_mode(0o700)).unwrap();
    let requests = serde_json::json!({ "data": {
        "viewer": { "login": "cate-fixture" },
        "authored": { "pageInfo": { "hasNextPage": false }, "nodes": [{
            "id": "fixture-pr-42", "number": 42, "title": "Fixture pull request",
            "url": "https://github.com/cate-test/workspace-origin/pull/42",
            "updatedAt": "2026-12-11T12:00:00Z", "additions": 2, "deletions": 1,
            "isDraft": false, "repository": { "nameWithOwner": "cate-test/workspace-origin" },
            "author": { "login": "cate-fixture" }, "commits": { "nodes": [] }
        }] },
        "review": { "pageInfo": { "hasNextPage": false }, "nodes": [] }
    } });
    fs::write(root.join("home/pull-requests.json"), requests.to_string()).unwrap();
}

#[test]
fn a_pull_request_opens_in_one_worktree_with_one_terminal() {
    const ORIGIN: &str = "https://github.com/cate-test/workspace-origin.git";
    // Every terminal notes the folder it started in.
    let script = "pwd -P >> \"$HOME/terminals\"; exec /bin/sleep 300";
    let mut app = App::start_prepared("repository-pull-request", Some(script), |root, _| {
        write_gh(root);
    });
    let project = app.project();
    let home = app.fixture.root().join("home");
    // The pull request adds theirs.txt. Its base has moved on since, and only
    // the server has that commit. Git reads a folder in place of GitHub.
    commit(&project, &[("a.txt", "a\n")]);
    git(&project, &["remote", "add", "origin", ORIGIN]);
    git(&project, &["checkout", "--quiet", "-b", "theirs"]);
    commit(&project, &[("theirs.txt", "theirs\n")]);
    git(&project, &["checkout", "--quiet", "-b", "newer", "main"]);
    commit(&project, &[("newer.txt", "newer\n")]);
    let base = git(&project, &["rev-parse", "HEAD"]);
    let server = project.with_file_name("server.git");
    let server = server.to_str().unwrap();
    git(
        &project,
        &["init", "--quiet", "--bare", "--template=", server],
    );
    git(&project, &["push", "--quiet", server, "newer:main"]);
    git(&project, &["checkout", "--quiet", "main"]);
    git(&project, &["branch", "--quiet", "-D", "newer"]);
    git(
        &project,
        &["config", &format!("url.{server}.insteadOf"), ORIGIN],
    );
    let request = serde_json::json!({
        "headRefName": "fixture/theirs", "baseRefOid": base.trim()
    });
    fs::write(home.join("pull-request.json"), request.to_string()).unwrap();

    let account = "Authenticated as cate-fixture";
    let shows_account = |app: &mut App| {
        app.wait_for("the GitHub account", |app| {
            let elements = app.elements();
            let shown = |row: &Element| row.label.contains(account) || row.value.contains(account);
            elements.iter().any(shown).then_some(())
        });
    };
    app.open_settings("Source control");
    app.wait_element("AXButton", "Close Settings");
    shows_account(&mut app);
    app.key("escape");
    app.wait_gone("AXButton", "Close Settings");

    for _ in 0..2 {
        app.click("AXButton", "Repository");
        app.click("AXButton", "Pull Requests");
        app.wait_element("AXGroup", "Fixture pull request #42");
        // A pull request is opened from the list, not by its link.
        assert!(app.find("AXButton", "Open Pull Request").is_none());
        app.click("AXButton", "Open in Cate");
        app.wait_labelled("theirs.txt");
        assert!(app.elements().iter().all(|row| row.label != "newer.txt"));
        app.key("escape");
        app.wait_gone("AXWindow", "Repository");
    }
    let checkouts: Vec<_> = fs::read_dir(project.join(".cate/worktrees"))
        .unwrap()
        .map(|entry| entry.unwrap().path().canonicalize().unwrap())
        .collect();
    let [checkout] = checkouts.as_slice() else {
        panic!("one pull request has one worktree: {checkouts:?}");
    };
    assert!(checkout.join("theirs.txt").exists());
    let started = fs::read_to_string(home.join("terminals")).unwrap();
    let there = started
        .lines()
        .filter(|folder| Path::new(folder) == checkout);
    assert_eq!(there.count(), 1, "{started}");

    // The Repository dialog leads to the same account.
    app.click("AXButton", "Repository");
    app.click("AXButton", "GitHub settings");
    app.wait_element("AXButton", "Close Settings");
    shows_account(&mut app);
}
