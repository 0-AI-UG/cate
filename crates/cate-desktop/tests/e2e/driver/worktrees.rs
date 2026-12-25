//! Work in linked checkouts: where terminals and files open, and merges.

use super::{App, MouseButton, git, open_worktrees_menu};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

/// A checkout on the branch `topic`, in a folder of another name.
fn linked_checkout(project: &Path) -> PathBuf {
    let linked = project.with_file_name("beside");
    let path = linked.to_str().unwrap();
    git(
        project,
        &["worktree", "add", "--quiet", "-b", "topic", path],
    );
    linked
}

fn commit(folder: &Path, file: &str, text: &str) {
    fs::write(folder.join(file), text).unwrap();
    git(folder, &["add", file]);
    git(folder, &["commit", "--quiet", "-m", file]);
}

impl App {
    /// Waits until Cate has the checkout, which its menu then lists.
    fn wait_checkout(&mut self, name: &str) {
        open_worktrees_menu(self);
        self.wait_element("AXGroup", name);
        self.key("escape");
        self.wait_gone("AXMenu", "Worktrees");
    }

    /// Waits until the panel's tab names this checkout.
    pub(super) fn wait_tab_checkout(&mut self, name: &str) {
        let help = format!("Worktree: {name}");
        self.wait_for(&help, |app| {
            app.find("AXButton", "Worktree")
                .filter(|button| button.help == help)
        });
    }

    /// The folder the focused shell is in.
    fn shell_folder(&mut self, receipt: &str) -> PathBuf {
        let file = self.fixture.root().join("home").join(receipt);
        self.wait_for("the shell to tell its folder", |app| {
            app.text(&format!("pwd -P > \"$HOME/{receipt}\"\n"));
            std::thread::sleep(std::time::Duration::from_millis(300));
            let folder = fs::read_to_string(&file).ok()?;
            (!folder.is_empty()).then(|| PathBuf::from(folder.trim()))
        })
    }

    fn wait_contents(&mut self, text: &str) {
        self.wait_for(&format!("the Editor to show {text:?}"), |app| {
            app.find("AXTextArea", "File contents")
                .filter(|editor| editor.value == text)
        });
    }
}

#[test]
fn the_palette_opens_a_terminal_in_a_named_worktree() {
    let mut app = App::start("worktree-palette", &[("a.txt", "a\n")], None);
    let project = app.project();
    let linked = linked_checkout(&project);
    app.wait_checkout("topic");
    app.key("cmd-k");
    app.wait_element("AXWindow", "Command palette");
    app.text("New Terminal in");
    app.wait_element("AXStaticText", "New Terminal in main (primary)");
    app.text(" topic");
    app.wait_gone("AXStaticText", "New Terminal in main (primary)");
    app.wait_element("AXStaticText", "New Terminal in topic");
    app.key("enter");
    app.wait_gone("AXWindow", "Command palette");
    app.click("AXButton", "Focus terminal");
    let folder = app.shell_folder("palette");
    assert_eq!(folder, linked.canonicalize().unwrap());
}

#[test]
fn an_idle_terminal_moves_to_another_worktree_without_a_question() {
    let mut app = App::start("worktree-idle", &[("a.txt", "a\n")], None);
    let project = app.project();
    let linked = linked_checkout(&project);
    app.wait_checkout("topic");
    app.click("AXButton", "Add Terminal");
    app.click("AXButton", "Focus terminal");
    let folder = app.shell_folder("first");
    assert_eq!(folder, project.canonicalize().unwrap());
    app.click("AXButton", "Worktree");
    app.click("AXMenuItem", "topic");
    app.wait_tab_checkout("topic");
    app.click("AXButton", "Focus terminal");
    let folder = app.shell_folder("second");
    assert_eq!(folder, linked.canonicalize().unwrap());
}

#[test]
fn a_files_tab_shows_the_other_checkout() {
    let mut app = App::start("worktree-files", &[("shared.txt", "PRIMARY\n")], None);
    let project = app.project();
    // An Editor shows only files below the workspace folder.
    let linked = project.join("inside");
    let path = linked.to_str().unwrap();
    git(
        &project,
        &["worktree", "add", "--quiet", "-b", "topic", path],
    );
    fs::write(linked.join("shared.txt"), "TOPIC\n").unwrap();
    app.wait_checkout("topic");
    app.click("AXButton", "Add Files Panel");
    app.click("AXButton", "shared.txt");
    app.wait_contents("PRIMARY\n");
    app.click("AXButton", "Worktree");
    app.click("AXMenuItem", "topic");
    app.wait_contents("TOPIC\n");
    let tree = app.elements();
    let editors = tree.iter().filter(|part| part.label == "File contents");
    assert_eq!(editors.count(), 1);
}

#[test]
fn removing_missing_worktrees_keeps_the_moved_folder() {
    let mut app = App::start("worktree-missing", &[("a.txt", "a\n")], None);
    let project = app.project();
    let linked = linked_checkout(&project);
    commit(&linked, "topic.txt", "TOPIC\n");
    open_worktrees_menu(&mut app);
    app.wait_element("AXGroup", "topic");
    let moved = project.with_file_name("moved");
    fs::rename(&linked, &moved).unwrap();
    git(&project, &["worktree", "prune", "--expire=now"]);
    app.click("AXButton", "Remove missing worktrees");
    app.wait_gone("AXButton", "Remove missing worktrees");
    app.wait_gone("AXGroup", "beside");
    assert_eq!(
        fs::read_to_string(moved.join("topic.txt")).unwrap(),
        "TOPIC\n"
    );
    git(&project, &["rev-parse", "--verify", "refs/heads/topic"]);
}

/// The hook waits for this test, the app does not wait for the hook.
#[test]
fn the_app_stays_usable_while_a_merge_hook_waits() {
    let mut app = App::start("worktree-hook", &[("notes.txt", "PRIMARY\n")], None);
    let project = app.project();
    let linked = linked_checkout(&project);
    commit(&project, "primary.txt", "primary\n");
    commit(&linked, "topic.txt", "topic\n");
    let commits = |names: &[&str]| git(&project, &[&["rev-parse"], names].concat());
    let parents = commits(&["main", "topic"]);
    let home = app.fixture.root().join("home");
    let (waiting, release) = (home.join("waiting"), home.join("release"));
    let hook = project.join(".git/hooks/pre-merge-commit");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    // It ends by itself when this test does not release it.
    let script = format!(
        "#!/bin/sh\n: > '{}'\nfor step in $(/usr/bin/jot 600); do\n  [ ! -f '{}' ] || exit 0\n  sleep 0.1\ndone\nexit 1\n",
        waiting.display(),
        release.display()
    );
    fs::write(&hook, script).unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o700)).unwrap();

    open_worktrees_menu(&mut app);
    let more = app.wait_for("the actions of topic", |app| {
        app.find_in("topic", "AXButton", "More actions")
    });
    app.press_at(MouseButton::Left, more.center());
    app.click("AXMenuItem", "Merge into main");
    app.wait_labelled_part("Merge topic into main?");
    app.click("AXButton", "Merge");
    app.wait_for("the hook to wait", |_| waiting.exists().then_some(()));
    app.key("escape");
    app.wait_gone("AXMenu", "Worktrees");

    app.click("AXButton", "Add Files Panel");
    app.click("AXButton", "notes.txt");
    app.click("AXTextArea", "File contents");
    app.wait_active("AXTextArea", "File contents");
    app.key("cmd-up");
    app.text("SAVED ");
    app.key("cmd-s");
    let file = project.join("notes.txt");
    app.wait_for("the save", |_| {
        (fs::read_to_string(&file).unwrap() == "SAVED PRIMARY\n").then_some(())
    });
    app.click("AXButton", "Add Terminal");
    app.wait_element("AXButton", "Create new terminal at position 1");
    app.key("1");
    app.click("AXButton", "Focus terminal");
    let folder = app.shell_folder("hooked");
    assert_eq!(folder, project.canonicalize().unwrap());
    assert!(!release.exists());
    assert_eq!(commits(&["main", "topic"]), parents);
    fs::write(&release, "").unwrap();
    app.wait_for("the merge with both parents", |_| {
        (commits(&["main"]) != parents[..41]).then_some(())
    });
    assert_eq!(commits(&["main^1", "main^2"]), parents);
    assert_eq!(fs::read_to_string(&file).unwrap(), "SAVED PRIMARY\n");
}

#[test]
fn a_pull_conflict_is_finished_from_the_repository_view() {
    let mut app = App::start("pull-conflict", &[("shared.txt", "BASE\n")], None);
    let project = app.project();
    // The remote and another person's clone are folders of this test.
    let beside = project.parent().unwrap().to_owned();
    let at = |name: &str| beside.join(name).to_str().unwrap().to_owned();
    let origin = at("origin.git");
    git(
        &beside,
        &[
            "clone",
            "--quiet",
            "--bare",
            "--template=",
            &at("project"),
            &origin,
        ],
    );
    git(&project, &["remote", "add", "origin", &origin]);
    git(&project, &["fetch", "--quiet", "origin"]);
    git(&project, &["branch", "--quiet", "-u", "origin/main"]);
    git(&project, &["config", "pull.rebase", "false"]);
    git(
        &beside,
        &["clone", "--quiet", "--template=", &origin, "other"],
    );
    let other = beside.join("other");
    commit(&other, "shared.txt", "THEIRS\n");
    git(&other, &["push", "--quiet"]);
    commit(&project, "shared.txt", "MINE\n");
    fs::write(project.join("new.txt"), "new\n").unwrap();
    let mine = git(&project, &["rev-parse", "HEAD"]);
    let theirs = git(&other, &["rev-parse", "HEAD"]);

    app.click("AXButton", "Repository");
    app.wait_element("AXGroup", "Changed files");
    app.click("AXButton", "Pull");
    app.wait_labelled_part("Conflict");
    let shared = project.join("shared.txt");
    assert!(fs::read_to_string(&shared).unwrap().contains("<<<<<<<"));
    fs::write(&shared, "RESOLVED\n").unwrap();
    app.click("AXButton", "Stage shared.txt");
    app.wait_for("the file to be resolved in the index", |_| {
        git(&project, &["ls-files", "-u"]).is_empty().then_some(())
    });
    assert_eq!(git(&project, &["show", ":shared.txt"]), "RESOLVED\n");
    app.click("AXTextArea", "Commit message");
    app.wait_active("AXTextArea", "Commit message");
    app.key("cmd-a");
    app.text("Resolve it");
    app.click("AXButton", "Commit");
    app.wait_for("the merge to be finished", |_| {
        (!project.join(".git/MERGE_HEAD").exists()).then_some(())
    });
    let parents = git(&project, &["rev-parse", "HEAD^1", "HEAD^2"]);
    assert_eq!(parents, mine + &theirs);
    assert_eq!(git(&project, &["show", "HEAD:shared.txt"]), "RESOLVED\n");
    let message = git(&project, &["log", "-1", "--format=%B"]);
    assert_eq!(message.trim(), "Resolve it");
}

#[test]
fn a_discarded_untracked_file_goes_to_the_trash() {
    let mut app = App::start("repository-trash", &[("a.txt", "a\n")], None);
    let project = app.project();
    fs::write(project.join("a.txt"), "changed\n").unwrap();
    fs::write(project.join("new.txt"), "NEW\n").unwrap();
    let index = git(&project, &["ls-files", "--stage"]);
    app.click("AXButton", "Repository");
    app.click("AXButton", "Discard new.txt");
    app.wait_element("AXWindow", "Delete untracked file new.txt?");
    app.click("AXButton", "OK");
    app.wait_gone("AXButton", "Discard new.txt");
    assert!(!project.join("new.txt").exists());
    // The home folder of this test, never the person's own.
    let trash = app.fixture.root().join("home/.Trash/new.txt");
    assert_eq!(fs::read_to_string(trash).unwrap(), "NEW\n");
    assert_eq!(git(&project, &["ls-files", "--stage"]), index);
    assert_eq!(
        fs::read_to_string(project.join("a.txt")).unwrap(),
        "changed\n"
    );
}
