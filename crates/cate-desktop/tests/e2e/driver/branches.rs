//! The branches and history of the Repository dialog, and worktrees that
//! another program makes.

use super::{App, git, open_worktrees_menu};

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
