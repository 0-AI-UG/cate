//! The Worktrees menu: its rows, their menus, the form of a new worktree, and
//! what each of them does with Git and the stand-in for `gh`.

use super::{App, Element, MouseButton, checkouts, git, open_worktrees_menu, questions::runs};
use std::{fs, os::unix::fs::PermissionsExt, path::Path};

pub(super) const NEW: &str = "New worktree\u{2026}";
pub(super) const NAME: &str = "Name a new branch, or find a branch or pull request";
const DISCARD: &str = "Discard this work\u{2026}";
const PAGE: &str = "https://github.com/cate-test/workspace/pull/42";

impl App {
    /// Makes a worktree on a new branch in the open Worktrees menu.
    pub(super) fn create_worktree(&mut self, name: &str) {
        self.click("AXMenuItem", NEW);
        self.wait_element("AXTextField", NAME);
        self.text(name);
        self.wait_for("the branches to be known", |app| {
            app.find("AXMenuItem", &format!("Create {name}"))
                .filter(|row| row.enabled)
        });
        self.key("enter");
        self.wait_element("AXGroup", name);
    }

    /// Points at a row, which then shows its buttons, and opens its menu.
    pub(super) fn open_row_menu(&mut self, row: &str) {
        // The card grows upwards while it loads, which moves the row from
        // under the pointer.
        let mut before = None;
        let more = self.wait_for("the row's buttons to stand still", |app| {
            let found = app.find_in(row, "AXButton", "More actions");
            if found.is_none() {
                let at = app.find("AXGroup", row)?;
                app.point_at((at.x + 20.0, at.center().1));
            }
            let at = found.map(|button| button.center());
            let before = std::mem::replace(&mut before, at);
            at.filter(|at| before == Some(*at))
        });
        self.press_at(MouseButton::Left, more);
        self.wait_element("AXMenu", "Worktree Actions");
    }

    /// A row's menu is as of when it opened: opens it until it offers `item`,
    /// which waits for what Git says about the checkout.
    pub(super) fn open_row_menu_with(&mut self, row: &str, item: &str) {
        for _ in 0..50 {
            self.open_row_menu(row);
            if self.find("AXMenuItem", item).is_some() {
                return;
            }
            self.key("escape");
            self.wait_gone("AXMenu", "Worktree Actions");
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        panic!("the menu of {row} never offered {item}");
    }

    /// What the row named `row` says beside its name.
    fn wait_fact(&mut self, row: &str, fact: &str) {
        self.wait_for(&format!("{row} to say {fact:?}"), |app| {
            app.find_in(row, "AXStaticText", fact)
        });
    }

    fn selected_rows(&mut self) -> Vec<String> {
        let rows = self.elements().into_iter();
        rows.filter(|part| part.role == "AXGroup" && part.selected)
            .map(|part| part.label)
            .collect()
    }

    fn wait_selected(&mut self, rows: &[&str]) {
        self.wait_for(&format!("{rows:?} to be selected"), |app| {
            (app.selected_rows() == rows).then_some(())
        });
    }
}

fn commit(folder: &Path, file: &str, text: &str) {
    fs::write(folder.join(file), text).unwrap();
    git(folder, &["add", file]);
    git(folder, &["commit", "--quiet", "-m", file]);
}

/// A linked checkout made outside Cate, on a new branch of the same name.
fn linked(project: &Path, name: &str) -> std::path::PathBuf {
    let folder = project.with_file_name(name);
    let path = folder.to_str().unwrap();
    git(project, &["worktree", "add", "--quiet", "-b", name, path]);
    folder
}

/// Gives the project a remote in a folder of this test, with `main` on it.
fn with_origin(project: &Path) -> std::path::PathBuf {
    let origin = project.with_file_name("origin.git");
    let path = origin.to_str().unwrap();
    git(
        project,
        &[
            "init",
            "--quiet",
            "--bare",
            "-b",
            "main",
            "--template=",
            path,
        ],
    );
    git(project, &["remote", "add", "origin", path]);
    git(project, &["push", "--quiet", "-u", "origin", "main"]);
    git(
        project,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ],
    );
    origin
}

/// Answers for pull request 42, whose page is in `$HOME/view.json`, and notes
/// what it was asked.
fn write_gh(root: &Path) {
    let gh = root.join("bin/gh");
    let script = r#"#!/bin/sh
echo "$*" >> "$HOME/gh.log"
case "$1 ${2-}" in
    "--version ") echo "gh version 2.96.0" ;;
    "auth status") exit 0 ;;
    "pr list") exec /bin/cat "$HOME/list.json" ;;
    "pr view")
        if [ -f "$HOME/view.json" ]; then exec /bin/cat "$HOME/view.json"; fi
        echo "no pull requests found for branch" >&2; exit 1 ;;
    "pr checkout") exec /usr/bin/git checkout --quiet -b "$5" theirs ;;
    *) exit 9 ;;
esac
"#;
    fs::write(&gh, script).unwrap();
    fs::set_permissions(&gh, fs::Permissions::from_mode(0o700)).unwrap();
    let list = serde_json::json!([{
        "number": 42, "title": "Fixture pull request", "headRefName": "fixture/theirs",
        "author": { "login": "ada" }, "isCrossRepository": true,
    }]);
    fs::write(root.join("home/list.json"), list.to_string()).unwrap();
}

#[test]
fn a_row_is_one_line_that_shows_its_buttons_only_while_pointed_at() {
    let mut app = App::start("wt-rows", &[("a.txt", "a\n")], None);
    let project = app.project();
    let topic = linked(&project, "topic");
    fs::write(topic.join("a.txt"), "changed\n").unwrap();
    fs::write(topic.join("new.txt"), "new\n").unwrap();
    open_worktrees_menu(&mut app);
    app.wait_fact("topic", "2 uncommitted");
    app.wait_fact("main", "base");
    let row = app.wait_element("AXGroup", "topic");
    let other = app.wait_element("AXGroup", "main");
    assert_eq!(row.height, other.height);
    assert!(app.find_in("topic", "AXButton", "More actions").is_none());

    app.point_at((row.x + 20.0, row.center().1));
    let buttons = |app: &mut App, row: &str| {
        let label = format!("New Terminal in {row}");
        app.find_in(row, "AXButton", &label)
    };
    app.wait_for("the buttons of topic", |app| buttons(app, "topic"));
    assert!(
        app.find_in("topic", "AXStaticText", "2 uncommitted")
            .is_none()
    );
    assert_eq!(app.wait_element("AXGroup", "topic").height, row.height);
    app.point_at((other.x + 20.0, other.center().1));
    app.wait_fact("topic", "2 uncommitted");
    assert!(buttons(&mut app, "topic").is_none());
}

#[test]
fn shift_click_extends_the_worktree_selection() {
    let mut app = App::start("wt-select", &[], None);
    let project = app.project();
    for name in ["alpha", "beta"] {
        linked(&project, name);
    }
    open_worktrees_menu(&mut app);
    let at = |app: &mut App, row: &str| -> (f64, f64) {
        let row: Element = app.wait_element("AXGroup", row);
        (row.x + 20.0, row.center().1)
    };
    // All are listed before any place is taken: the card grows upwards.
    app.wait_element("AXGroup", "alpha");
    app.wait_element("AXGroup", "beta");
    app.standing_still("AXMenu", "Worktrees");
    let [main, alpha, beta] = ["main", "alpha", "beta"].map(|row| at(&mut app, row));
    app.press_at(MouseButton::Left, main);
    app.wait_selected(&["main"]);
    app.click_with("shift", MouseButton::Left, beta);
    app.wait_selected(&["main", "alpha", "beta"]);
    app.press_at(MouseButton::Left, alpha);
    app.wait_selected(&["alpha"]);
    app.press_at(MouseButton::Left, alpha);
    app.wait_selected(&[]);
    // Its digit does the same without the pointer.
    app.key("2");
    app.wait_selected(&["alpha"]);
}

#[test]
fn the_field_of_a_new_worktree_gets_what_is_typed_and_escape_goes_back() {
    let mut app = App::start("wt-form", &[], None);
    open_worktrees_menu(&mut app);
    app.click("AXMenuItem", NEW);
    let field = app.wait_element("AXTextField", NAME);
    assert!(!field.focused, "the digits pick first");
    app.text("wor");
    app.wait_for("the text in the field", |app| {
        app.find("AXTextField", NAME)
            .filter(|field| field.focused && field.value == "wor")
    });
    app.wait_element("AXMenuItem", "Create wor");
    app.key("escape");
    app.wait_gone("AXTextField", NAME);
    app.wait_element("AXMenuItem", NEW);
    app.key("escape");
    app.wait_gone("AXMenu", "Worktrees");
}

#[test]
fn a_branch_found_by_typing_opens_in_a_worktree_by_keyboard() {
    let mut app = App::start("wt-branch", &[], None);
    let project = app.project();
    let tree = git(&project, &["rev-parse", "HEAD^{tree}"]);
    let made = git(
        &project,
        &["commit-tree", "-p", "HEAD", "-m", "T", tree.trim()],
    );
    git(&project, &["branch", "topic", made.trim()]);
    open_worktrees_menu(&mut app);
    app.click("AXMenuItem", NEW);
    // The branch of the workspace is open already.
    app.wait_element("AXMenuItem", "topic");
    assert!(app.find("AXMenuItem", "main").is_none());
    app.text("topi");
    app.wait_element("AXMenuItem", "Create topi");
    app.text("c");
    app.wait_labelled_part("Existing branch");
    assert!(app.find("AXMenuItem", "Create topic").is_none());
    app.key("enter");
    app.wait_element("AXGroup", "topic");
    let expected = ("topic".to_owned(), made.trim().to_owned());
    assert!(checkouts(&project).contains(&expected));

    // Naming it again goes to its worktree instead, once Git told its branch.
    app.open_row_menu_with("topic", "New worktree from this branch\u{2026}");
    app.key("escape");
    app.wait_gone("AXMenu", "Worktree Actions");
    app.click("AXMenuItem", NEW);
    app.wait_element("AXTextField", NAME);
    app.text("topic");
    app.wait_labelled_part("Existing branch");
    app.key("enter");
    app.wait_selected(&["topic"]);
    assert_eq!(checkouts(&project).len(), 2);
}

#[test]
fn a_new_worktree_starts_from_the_branch_of_a_row() {
    let mut app = App::start("wt-from-row", &[("a.txt", "a\n")], None);
    let project = app.project();
    let topic = linked(&project, "topic");
    commit(&topic, "topic.txt", "topic\n");
    let tip = git(&topic, &["rev-parse", "HEAD"]);
    open_worktrees_menu(&mut app);
    app.open_row_menu_with("topic", "New worktree from this branch\u{2026}");
    app.click("AXMenuItem", "New worktree from this branch\u{2026}");
    let field = "Name a branch from topic";
    app.wait_active("AXTextField", field);
    app.wait_labelled_part("Type a name for the new branch");
    app.text("next step");
    app.wait_labelled_part("New branch from topic");
    app.key("enter");
    app.wait_element("AXGroup", "next step");
    let expected = ("next-step".to_owned(), tip.trim().to_owned());
    assert!(checkouts(&project).contains(&expected));
}

#[test]
fn a_pull_request_opens_in_a_worktree_and_its_row_says_so() {
    let mut app = App::start_prepared("wt-pull", None, |root, _| write_gh(root));
    let project = app.project();
    let home = app.fixture.root().join("home");
    git(&project, &["checkout", "--quiet", "-b", "theirs"]);
    commit(&project, "theirs.txt", "theirs\n");
    let head = git(&project, &["rev-parse", "HEAD"]);
    git(&project, &["checkout", "--quiet", "main"]);
    let view = serde_json::json!({
        "number": 42, "state": "OPEN", "url": PAGE, "isDraft": false,
        "statusCheckRollup": [], "headRefOid": head.trim(),
    });
    fs::write(home.join("view.json"), view.to_string()).unwrap();
    open_worktrees_menu(&mut app);
    app.click("AXMenuItem", NEW);
    app.wait_element("AXMenuItem", "#42 Fixture pull request");
    app.text("#42");
    app.wait_labelled_part("Pull request");
    app.key("enter");
    let row = "#42 fixture/theirs";
    app.wait_element("AXGroup", row);
    // A row under the pointer shows its buttons instead.
    let other = app.wait_element("AXGroup", "main");
    app.point_at((other.x + 20.0, other.center().1));
    app.wait_fact(row, "#42 open");
    let made = checkouts(&project);
    let made = made.iter().filter(|(_, commit)| commit == head.trim());
    assert_eq!(made.count(), 1);

    app.open_row_menu(row);
    app.wait_element("AXStaticText", "#42 \u{b7} open");
    // It has its pull request, and lands through it.
    for other in ["Create pull request", "Publish branch"] {
        assert!(app.find("AXMenuItem", other).is_none(), "{other}");
    }
    app.click("AXMenuItem", "Open #42 on GitHub");
    app.expect_outside(&format!("open {PAGE}"));
}

#[test]
fn a_row_tells_when_github_could_not_be_asked() {
    let mut app = App::start_prepared("wt-unknown", None, |root, _| {
        write_gh(root);
        fs::write(root.join("home/view.json"), "not json").unwrap();
    });
    let project = app.project();
    with_origin(&project);
    let topic = linked(&project, "topic");
    git(&topic, &["push", "--quiet", "-u", "origin", "topic"]);
    open_worktrees_menu(&mut app);
    app.wait_fact("topic", "PR unknown");
    fs::remove_file(app.fixture.root().join("home/view.json")).unwrap();
    app.open_row_menu("topic");
    app.click("AXMenuItem", "Check pull request again");
    app.wait_for("the row to say nothing", |app| {
        let fact = app.find_in("topic", "AXStaticText", "PR unknown");
        fact.is_none().then_some(())
    });
    app.open_row_menu("topic");
    app.wait_element("AXMenuItem", "Create pull request");
}

#[test]
fn the_worktrees_menu_initializes_a_repository() {
    let mut app = App::start_prepared("wt-init", None, |root, _| {
        fs::remove_dir_all(root.join("project/.git")).unwrap();
    });
    app.key("c");
    app.key("alt-cmd-w");
    app.click("AXButton", "Initialize git repository");
    let git = app.project().join(".git");
    app.wait_for("the repository", |_| git.is_dir().then_some(()));
    // The card shrinks from under the pointer, which may close it.
    app.key("escape");
    app.wait_gone("AXMenu", "Worktrees");
    app.key("alt-cmd-w");
    let row = app.wait_element("AXMenuItem", NEW);
    assert!(row.enabled);
}

#[test]
fn publishing_a_branch_pushes_it_to_the_remote() {
    let mut app = App::start("wt-publish", &[("a.txt", "a\n")], None);
    let project = app.project();
    let origin = with_origin(&project);
    let topic = linked(&project, "topic");
    commit(&topic, "topic.txt", "topic\n");
    let tip = git(&topic, &["rev-parse", "HEAD"]);
    open_worktrees_menu(&mut app);
    app.wait_fact("topic", "not published");
    app.open_row_menu("topic");
    app.click("AXMenuItem", "Publish branch");
    app.wait_for("the row to have nothing to publish", |app| {
        let row = app.find("AXGroup", "topic")?;
        let fact = app.find_in("topic", "AXStaticText", "not published");
        (fact.is_none() && row.enabled).then_some(())
    });
    app.wait_for("the branch on the remote", |_| {
        let found = git(
            &origin,
            &["for-each-ref", "--format=%(objectname)", "refs/heads/topic"],
        );
        (found == tip).then_some(())
    });
    commit(&topic, "more.txt", "more\n");
    app.key("escape");
    app.wait_gone("AXMenu", "Worktrees");
    app.key("alt-cmd-w");
    app.wait_fact("topic", "1 to push");
}

#[test]
fn opening_the_menu_fetches_and_says_when_the_remote_is_gone() {
    let mut app = App::start("wt-fetch", &[("a.txt", "a\n")], None);
    let project = app.project();
    let origin = with_origin(&project);
    let away = origin.with_file_name("away.git");
    fs::rename(&origin, &away).unwrap();
    open_worktrees_menu(&mut app);
    app.wait_labelled_part("Couldn\u{2019}t fetch from the remote");

    // Another person's commit arrives with the next try.
    fs::rename(&away, &origin).unwrap();
    let path = origin.to_str().unwrap();
    let beside = project.parent().unwrap().to_owned();
    git(&beside, &["clone", "--quiet", "--template=", path, "other"]);
    let other = beside.join("other");
    commit(&other, "theirs.txt", "theirs\n");
    git(&other, &["push", "--quiet"]);
    app.click("AXButton", "Retry");
    app.wait_fact("main", "1 to pull");
    app.open_row_menu("main");
    app.click("AXMenuItem", "Pull origin/main");
    app.wait_for("the pulled file", |_| {
        project.join("theirs.txt").exists().then_some(())
    });
}

#[test]
fn a_row_shows_the_changes_of_its_branch_in_the_repository_view() {
    let mut app = App::start_prepared("wt-review", None, |root, _| write_gh(root));
    let project = app.project();
    let topic = linked(&project, "topic");
    commit(&topic, "topic.txt", "topic\n");
    let head = git(&topic, &["rev-parse", "HEAD"]);
    let view = serde_json::json!({
        "number": 42, "state": "OPEN", "url": PAGE, "isDraft": false,
        "statusCheckRollup": [], "headRefOid": head.trim(),
    });
    fs::write(app.fixture.root().join("home/view.json"), view.to_string()).unwrap();
    open_worktrees_menu(&mut app);
    app.wait_fact("topic", "#42 open");
    app.open_row_menu("topic");
    app.click("AXMenuItem", "Review changes in Cate");
    app.wait_element("AXButton", "topic.txt");
}

#[test]
fn a_worktree_is_named_colored_and_its_path_copied_from_its_row() {
    let mut app = App::start("wt-name", &[], None);
    let project = app.project();
    let topic = linked(&project, "topic");
    open_worktrees_menu(&mut app);
    app.open_row_menu("topic");
    app.click("AXMenuItem", "Copy path");
    let path = topic.canonicalize().unwrap();
    app.wait_for("the path on the clipboard", |app| {
        let copied = app.driver.clipboard().unwrap();
        (copied == path.to_str().unwrap()).then_some(())
    });
    app.open_row_menu("topic");
    app.click("AXCheckBox", "red");
    app.wait_gone("AXMenu", "Worktree Actions");
    // Until the document has it, the menu still shows the old color.
    for attempt in 0.. {
        app.open_row_menu("topic");
        if app
            .find("AXCheckBox", "red")
            .is_some_and(|swatch| swatch.value == "1")
        {
            break;
        }
        assert!(attempt < 50, "red never became the color");
        app.key("escape");
        app.wait_gone("AXMenu", "Worktree Actions");
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    app.click("AXMenuItem", "Rename\u{2026}");
    app.wait_active("AXTextField", "Worktree name");
    app.key("cmd-a");
    app.text("Payments");
    app.key("enter");
    app.wait_element("AXGroup", "Payments");
    app.wait_active("AXMenu", "Worktrees");
}

#[test]
fn merged_worktrees_collapse_and_are_cleaned_up_together() {
    let mut app = App::start_prepared("wt-merged", None, |root, _| write_gh(root));
    let project = app.project();
    with_origin(&project);
    let topic = linked(&project, "topic");
    commit(&topic, "topic.txt", "topic\n");
    git(&topic, &["push", "--quiet", "-u", "origin", "topic"]);
    let head = git(&topic, &["rev-parse", "HEAD"]);
    let view = serde_json::json!({
        "number": 42, "state": "MERGED", "url": PAGE, "isDraft": false,
        "statusCheckRollup": [], "headRefOid": head.trim(),
    });
    fs::write(app.fixture.root().join("home/view.json"), view.to_string()).unwrap();
    open_worktrees_menu(&mut app);
    app.click("AXButton", "1 merged (#42)");
    app.wait_fact("topic", "#42 merged");
    app.click("AXButton", "1 merged (#42)");
    app.wait_gone("AXGroup", "topic");
    app.click("AXButton", "Remove merged worktrees");
    app.click("AXButton", "Cancel");
    app.wait_gone("AXButton", "Cancel");
    assert!(topic.exists());
    // The pointer left the card for the question, which closes it.
    app.key("escape");
    app.wait_gone("AXMenu", "Worktrees");
    app.key("alt-cmd-w");
    app.wait_element("AXButton", "Remove merged worktrees");
    app.standing_still("AXMenu", "Worktrees");
    app.click("AXButton", "Remove merged worktrees");
    app.click("AXButton", "Discard");
    app.wait_gone("AXButton", "1 merged (#42)");
    app.wait_for("the worktree to be removed", |_| {
        (!topic.exists()).then_some(())
    });
}

#[test]
fn work_that_came_after_the_question_stops_a_discard() {
    let mut app = App::start("wt-late", &[("a.txt", "a\n")], None);
    let project = app.project();
    let topic = linked(&project, "topic");
    open_worktrees_menu(&mut app);
    app.open_row_menu("topic");
    app.click("AXMenuItem", DISCARD);
    app.wait_element("AXButton", "Cancel");
    fs::write(topic.join("late.txt"), "late\n").unwrap();
    app.click("AXButton", "Discard");
    // The refusal is said in the error dialog.
    app.click("AXButton", "OK");
    app.wait_gone("AXButton", "OK");
    assert_eq!(
        fs::read_to_string(topic.join("late.txt")).unwrap(),
        "late\n"
    );
    git(&project, &["rev-parse", "--verify", "refs/heads/topic"]);
    if app.find("AXMenu", "Worktrees").is_none() {
        app.key("alt-cmd-w");
    }
    app.wait_element("AXGroup", "topic");
}

/// A branch name below an existing one cannot be made.
#[test]
fn a_worktree_that_cannot_be_made_keeps_what_was_typed() {
    let mut app = App::start("wt-refused", &[("a.txt", "a\n")], None);
    let project = app.project();
    git(&project, &["branch", "topic"]);
    let before = git(&project, &["for-each-ref"]);
    open_worktrees_menu(&mut app);
    app.click("AXMenuItem", NEW);
    app.wait_element("AXTextField", NAME);
    app.text("topic/more");
    app.wait_for("the branches to be known", |app| {
        app.find("AXMenuItem", "Create topic/more")
            .filter(|row| row.enabled)
    });
    app.key("enter");
    app.wait_for("the reason", |app| {
        let parts = app.elements().into_iter();
        parts
            .filter(|part| part.label.contains("topic/more"))
            .find(|part| part.role == "AXStaticText")
    });
    app.click("AXButton", "OK");
    app.wait_gone("AXButton", "OK");
    let field = app.wait_element("AXTextField", NAME);
    assert_eq!(field.value, "topic/more");
    assert_eq!(git(&project, &["for-each-ref"]), before);
    assert_eq!(checkouts(&project).len(), 1);
}

/// The question about unsaved text names the file; Cancel keeps the text, the
/// worktree and its branch.
#[test]
fn discarding_a_worktree_asks_about_unsaved_text_first() {
    const QUESTION: &str = "Discard \u{201c}topic\u{201d}?";
    const LOST: &str = "WARNING: 1 editor with unsaved edits will be lost.";
    let mut app = App::start("wt-draft", &[("shared.txt", "PRIMARY\n")], None);
    let project = app.project();
    // An Editor shows only files below the workspace folder.
    let topic = project.join("inside");
    let path = topic.to_str().unwrap();
    git(
        &project,
        &["worktree", "add", "--quiet", "-b", "topic", path],
    );
    let refs = git(&project, &["for-each-ref"]);
    app.wait_checkout("topic");
    app.click("AXButton", "Add Files Panel");
    app.click("AXButton", "shared.txt");
    app.wait_for("the file", |app| {
        app.find("AXTextArea", "File contents")
            .filter(|editor| editor.focused && editor.value.contains("PRIMARY"))
    });
    app.click("AXButton", "Worktree");
    app.click("AXMenuItem", "topic");
    app.wait_tab_checkout("topic");
    app.click("AXTextArea", "File contents");
    app.text("draft ");
    let drafted = |app: &mut App| {
        app.find("AXTextArea", "File contents")
            .filter(|editor| editor.value.contains("draft "))
    };
    app.wait_for("the draft", drafted);
    for agreed in [false, true] {
        app.key("alt-cmd-w");
        app.open_row_menu("topic");
        app.click("AXMenuItem", DISCARD);
        app.wait_element("AXWindow", QUESTION);
        app.wait_labelled_part(LOST);
        if agreed {
            app.click("AXButton", "Discard");
            app.wait_gone("AXGroup", "topic");
            app.wait_for("the checkout to go", |_| (!topic.exists()).then_some(()));
        } else {
            app.click("AXButton", "Cancel");
            app.wait_gone("AXWindow", QUESTION);
            app.key("escape");
            app.wait_gone("AXMenu", "Worktrees");
            app.wait_for("the draft to stay", drafted);
            assert!(topic.exists());
            assert_eq!(git(&project, &["for-each-ref"]), refs);
        }
    }
    assert_eq!(
        fs::read_to_string(project.join("shared.txt")).unwrap(),
        "PRIMARY\n"
    );
}

/// One question names the program: Cancel keeps it and the worktree, agreeing
/// takes both.
#[test]
fn discarding_a_worktree_closes_its_terminal() {
    const LOST: &str = "WARNING: 1 running program will be lost.";
    let mut app = App::start("wt-discard", &[("a.txt", "a\n")], None);
    let project = app.project();
    let topic = linked(&project, "topic");
    open_worktrees_menu(&mut app);
    let row = app.wait_element("AXGroup", "topic");
    app.point_at((row.x + 20.0, row.center().1));
    app.click("AXButton", "New Terminal in topic");
    let pid = app.run_program();
    for agreed in [false, true] {
        app.key("alt-cmd-w");
        app.open_row_menu("topic");
        app.click("AXMenuItem", DISCARD);
        app.wait_element("AXWindow", "Discard \u{201c}topic\u{201d}?");
        app.wait_labelled_part(LOST);
        if agreed {
            app.click("AXButton", "Discard");
            app.wait_gone("AXGroup", "topic");
            app.wait_for("the program to end", |_| (!runs(&pid)).then_some(()));
            assert!(!topic.exists());
        } else {
            app.click("AXButton", "Cancel");
            app.wait_gone("AXButton", "Cancel");
            app.key("escape");
            app.wait_gone("AXMenu", "Worktrees");
            assert!(runs(&pid) && topic.exists());
        }
    }
    app.key("escape");
    app.key("cmd-z");
    app.wait_gone("AXButton", "Focus terminal");
    assert!(!topic.exists());
}

/// The canvas color at half strength lies over the panel of another checkout,
/// which itself is drawn as ever.
#[test]
fn a_focused_worktree_covers_other_panels_until_one_moves_there() {
    let mut app = App::start("wt-lens", &[("a.txt", "a\n")], None);
    let project = app.project();
    linked(&project, "topic");
    open_worktrees_menu(&mut app);
    app.wait_element("AXGroup", "topic");
    app.key("escape");
    app.wait_gone("AXMenu", "Worktrees");
    app.click("AXButton", "Add Terminal");
    app.wait_element("AXButton", "Focus terminal");
    let covered = |app: &mut App| {
        let window = app.window().unwrap().id;
        let shapes = app.driver.shapes(window).unwrap().into_iter();
        shapes
            .filter(|shape| shape.width > 200.0 && shape.height > 150.0)
            .filter(|shape| shape.color.ends_with("7f") || shape.color.ends_with("80"))
            .count()
    };
    assert_eq!(covered(&mut app), 0);
    // Resting on a toolbar button would open its card in place of this one.
    app.point_at((700.0, 200.0));
    app.key("alt-cmd-w");
    app.wait_element("AXGroup", "topic");
    app.standing_still("AXMenu", "Worktrees");
    app.click("AXGroup", "topic");
    app.wait_selected(&["topic"]);
    app.key("escape");
    app.wait_gone("AXMenu", "Worktrees");
    app.wait_for("the terminal to be covered", |app| {
        (covered(app) == 1).then_some(())
    });
    // Pointing at the checkout of a tab outlines what works in it.
    let shapes = |app: &mut App| {
        let window = app.window().unwrap().id;
        let shapes = app.driver.shapes(window).unwrap().into_iter();
        let large = shapes.filter(|shape| shape.width > 200.0 && shape.height > 150.0);
        large.map(|shape| shape.color).collect::<Vec<_>>()
    };
    let before = shapes(&mut app);
    let at = app.wait_element("AXButton", "Worktree").center();
    app.point_at(at);
    app.wait_for("the outline of the checkout", |app| {
        (shapes(app) != before).then_some(())
    });
    // Moving it to any checkout but the focused one ends the lens; so does
    // moving on from the focused one.
    app.click("AXButton", "Worktree");
    app.click("AXMenuItem", "topic");
    app.wait_tab_checkout("topic");
    app.wait_for("the terminal to be uncovered", |app| {
        (covered(app) == 0).then_some(())
    });
    app.click("AXButton", "Worktree");
    app.click("AXMenuItem", "main (primary)");
    app.wait_tab_checkout("main");
    app.wait_for("the terminal to stay uncovered", |app| {
        (covered(app) == 0).then_some(())
    });
    app.key("alt-cmd-w");
    app.wait_element("AXGroup", "topic");
    app.wait_selected(&[]);
}
