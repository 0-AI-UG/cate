//! The branches and history of the Repository dialog, and worktrees that
//! another program makes.

use super::{App, git, open_worktrees_menu};
use std::{fs, path::Path, process::Command};

#[test]
fn a_worktree_made_in_a_terminal_comes_and_goes_where_worktrees_are_listed() {
    let mut app = App::start("worktree-outside", &[("a.txt", "a\n")], None);
    let project = app.project();
    let linked = project.with_file_name("made-outside");
    let path = linked.to_str().unwrap();
    open_worktrees_menu(&mut app);
    assert!(app.find("AXStaticText", "made-outside").is_none());

    // The open menu follows Git without another click.
    git(
        &project,
        &["worktree", "add", "--quiet", "-b", "topic", path],
    );
    app.wait_labelled_part("made-outside");
    git(&project, &["worktree", "remove", path]);
    app.click("AXButton", "Remove missing worktrees");
    app.wait_gone("AXButton", "Remove missing worktrees");
    app.key("escape");

    // So does the open Repository dialog.
    app.click("AXButton", "Repository");
    app.wait_element("AXGroup", "Changed files");
    git(&project, &["worktree", "add", "--quiet", path, "topic"]);
    app.wait_element("AXButton", "Changes worktree: made-outside");
    git(&project, &["worktree", "remove", path]);
    app.wait_gone("AXButton", "Changes worktree: made-outside");
}

/// Makes `name` on a commit of its own, `day` days into 2026.
fn dated_branch(project: &Path, reference: &str, day: u32) {
    let date = format!("2026-01-{day:02}T00:00:00Z");
    let commit = Command::new("/usr/bin/git")
        .current_dir(project)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .envs([
            ("GIT_AUTHOR_NAME", "Ada"),
            ("GIT_AUTHOR_EMAIL", "ada@example.invalid"),
            ("GIT_AUTHOR_DATE", &date),
            ("GIT_COMMITTER_NAME", "Ada"),
            ("GIT_COMMITTER_EMAIL", "ada@example.invalid"),
            ("GIT_COMMITTER_DATE", &date),
        ])
        .args(["commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", reference])
        .output()
        .unwrap();
    assert!(commit.status.success());
    let commit = String::from_utf8(commit.stdout).unwrap();
    git(project, &["update-ref", reference, commit.trim()]);
}

#[test]
fn the_branch_list_filters_checks_out_and_deletes_with_one_click() {
    let mut app = App::start("branch-list", &[("a.txt", "a\n")], None);
    let project = app.project();
    dated_branch(&project, "refs/heads/a-old", 1);
    dated_branch(&project, "refs/heads/z-new", 3);
    dated_branch(&project, "refs/remotes/origin/shared-topic", 2);
    git(&project, &["branch", "merged"]);
    // More branches than one list held before, all older than the others.
    let old = git(&project, &["rev-parse", "refs/heads/a-old"]);
    let mut packed = String::from("# pack-refs with: peeled fully-peeled sorted \n");
    for index in 0..700 {
        packed += &format!("{} refs/heads/many-{index:03}\n", old.trim());
    }
    fs::write(project.join(".git/packed-refs"), packed).unwrap();

    app.click("AXButton", "Repository");
    app.click("AXButton", "Branches");
    let new = app.wait_element("AXButton", "z-new");
    let old = app.wait_element("AXButton", "a-old");
    assert!(new.y < old.y, "the newest commit comes first");

    app.click("AXTextField", "Filter branches");
    app.text("TOPIC");
    app.wait_gone("AXButton", "z-new");
    let heading = app.wait_element("Heading", "Remote");
    let remote = app.wait_element("AXButton", "origin/shared-topic");
    assert!(heading.y < remote.y);
    app.key("cmd-a");
    app.text("many-699");
    app.wait_element("AXButton", "many-699");
    assert!(app.find("Heading", "Remote").is_none());

    // Deleting asks nothing, and the list and its filter stay.
    app.key("cmd-a");
    app.text("merged");
    app.click_settled("Delete branch merged");
    app.wait_gone("AXButton", "merged");
    assert!(git(&project, &["branch", "--list", "merged"]).is_empty());
    let filter = app.wait_element("AXTextField", "Filter branches");
    assert_eq!(filter.value, "merged");

    app.click("AXTextField", "Filter branches");
    app.key("cmd-a");
    app.text("z-new");
    app.click_settled("z-new");
    app.wait_for("the branch to be checked out", |_| {
        (git(&project, &["symbolic-ref", "HEAD"]).trim() == "refs/heads/z-new").then_some(())
    });
}

impl App {
    /// Waits for an element whose label contains `part`.
    fn wait_labelled_part(&mut self, part: &str) {
        self.wait_for(&format!("something named {part:?}"), |app| {
            app.elements()
                .iter()
                .any(|element| element.label.contains(part))
                .then_some(())
        });
    }
}
