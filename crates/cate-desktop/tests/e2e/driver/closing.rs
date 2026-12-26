//! One question before a close, for everything that would be lost.

use super::{App, MouseButton, fs, git, open_worktrees_menu, questions::runs};
use std::path::PathBuf;

const WAITS: &str = "while [ ! -e \"$HOME/go\" ]; do read -t 1 line; done; \
                     sh -c 'echo $$ > \"$HOME/pid\"; exec sleep 300'\n";

impl App {
    /// Picks `item` in the menu of the tab `name`.
    fn tab_menu(&mut self, name: &str, item: &str) {
        let tab = self.wait_element("AXRadioButton", name).center();
        self.press_at(MouseButton::Right, tab);
        self.click("AXMenuItem", item);
    }

    /// Waits for this question with its second line and exactly these answers.
    pub(super) fn wait_choices(&mut self, question: &str, detail: Option<&str>, answers: &[&str]) {
        self.wait_for(&format!("{question:?} with {answers:?}"), |app| {
            let elements = app.elements();
            let start = elements
                .iter()
                .position(|element| element.role == "AXWindow" && element.label == question)?;
            let depth = elements[start].depth;
            let inside: Vec<_> = elements[start + 1..]
                .iter()
                .take_while(|element| element.depth > depth)
                .collect();
            let labels = |role: &str| -> Vec<&str> {
                let named = inside.iter().filter(|element| element.role == role);
                named.map(|element| element.label.as_str()).collect()
            };
            let texts = labels("AXStaticText");
            (labels("AXButton") == answers
                && texts.contains(&question)
                && detail.is_none_or(|detail| texts.contains(&detail)))
            .then_some(())
        });
    }

    /// Adds the worktree `topic` beside the project, then a terminal in it.
    /// Returns its checkout.
    fn terminal_in_new_worktree(&mut self) -> PathBuf {
        let project = self.project();
        let linked = project.with_file_name("beside");
        let path = linked.to_str().unwrap();
        git(
            &project,
            &["worktree", "add", "--quiet", "-b", "topic", path],
        );
        open_worktrees_menu(self);
        self.wait_element("AXGroup", "topic");
        self.click("AXMenuItem", "New Terminal in topic");
        self.wait_gone("AXMenu", "Worktrees");
        self.wait_element("AXButton", "Focus terminal");
        self.wait_tab_checkout("topic");
        linked
    }

    /// Opens the question about discarding `topic`.
    fn ask_to_discard_topic(&mut self) {
        self.key("alt-cmd-w");
        self.standing_still("AXMenu", "Worktrees");
        let more = self.wait_for("the actions of topic", |app| {
            app.find_in("topic", "AXButton", "More actions")
        });
        self.press_at(MouseButton::Left, more.center());
        self.click("AXMenuItem", "Discard this work\u{2026}");
        self.in_worktrees("AXButton", "Discard");
        self.wait_element("AXGroup", "Discard \u{201c}topic\u{201d}?");
    }

    /// Where this element of the Worktrees popup stands, opening the popup
    /// again if the pointer's travels closed it. A question in it is kept.
    fn in_worktrees(&mut self, role: &str, label: &str) -> (f64, f64) {
        let mut last = None;
        self.wait_for(&format!("{label:?} in the Worktrees popup"), |app| {
            if app.find("AXMenu", "Worktrees").is_none() {
                app.key("alt-cmd-w");
            }
            std::thread::sleep(std::time::Duration::from_millis(300));
            let at = app.find(role, label)?.center();
            (last.replace(at) == Some(at)).then_some(at)
        })
    }

    fn press_in_worktrees(&mut self, label: &str) {
        let at = self.in_worktrees("AXButton", label);
        self.press_at(MouseButton::Left, at);
    }

    /// One more canvas in a tab beside the shown one, and shows it. Only a
    /// pressed tab makes its canvas the one that is drawn.
    fn another_canvas(&mut self) {
        self.new_window_tab();
        self.key("c");
        self.wait_for("two canvases", |app| {
            (app.named("AXRadioButton", "Canvas").len() == 2).then_some(())
        });
        self.show_canvas(1);
    }

    /// A tab beside the canvas, not one on it: the topmost button.
    fn new_window_tab(&mut self) {
        let button = self.wait_for("the window's New Tab", |app| {
            let buttons = app.named("AXButton", "New Tab");
            buttons.into_iter().min_by(|a, b| a.y.total_cmp(&b.y))
        });
        self.press_at(MouseButton::Left, button.center());
        self.wait_element("AXGroup", "Open a surface");
    }

    fn show_canvas(&mut self, index: usize) {
        let tab = self.named("AXRadioButton", "Canvas")[index].center();
        self.press_at(MouseButton::Left, tab);
    }

    /// Opens `notes.txt` in one more tab beside the shown one.
    fn edit_notes_again(&mut self) {
        self.click("AXButton", "New Tab");
        self.wait_element("AXGroup", "Open a surface");
        self.edit_notes();
    }
}

#[test]
fn closing_a_canvas_asks_once_for_all_work_and_saving_ends_the_rest() {
    const QUESTION: &str = "Close this canvas and its 2 panels?";
    const WORK: &str = "Open work: 1 running program and 1 editor with unsaved edits.";
    const ANSWERS: [&str; 3] = ["Save and Close", "Close Without Saving", "Cancel"];
    let mut app = App::start("close-once", &[("notes.txt", "first\n")], None);
    let file = app.project().join("notes.txt");
    app.key("c");
    app.click("AXButton", "Add Terminal");
    let pid = app.run_program();
    app.click("AXButton", "Add Files Panel");
    app.wait_element("AXButton", "Create new files at position 1");
    app.key("enter");
    app.standing_still("AXButton", "notes.txt");
    app.click("AXButton", "notes.txt");
    app.wait_file("first\n");
    app.standing_still("AXTextArea", "File contents");
    app.click("AXTextArea", "File contents");
    app.key("cmd-a");
    app.text("draft\n");
    app.wait_shown("draft\n", true);

    app.tab_menu("Canvas", "Close Panel");
    app.wait_choices(QUESTION, Some(WORK), &ANSWERS);
    app.key("escape");
    app.wait_gone("AXWindow", QUESTION);
    app.wait_shown("draft\n", true);
    assert!(runs(&pid));
    assert_eq!(fs::read_to_string(&file).unwrap(), "first\n");

    app.tab_menu("Canvas", "Close Panel");
    app.wait_choices(QUESTION, Some(WORK), &ANSWERS);
    app.click("AXButton", "Save and Close");
    // Nobody answers a second question.
    app.wait_element("AXGroup", "Open a surface");
    assert_eq!(fs::read_to_string(&file).unwrap(), "draft\n");
    app.wait_for("the program to end", |_| (!runs(&pid)).then_some(()));
    app.key("cmd-z");
    app.wait_element("AXRadioButton", "Canvas");
    app.wait_element("AXButton", "Focus terminal");
    app.wait_file("draft\n");
}

/// The shell itself waits, so it is at its prompt until the file is there.
#[test]
fn work_that_starts_while_the_question_is_open_is_kept_and_the_person_hears_why() {
    const QUESTION: &str = "Close this canvas and its 1 panel?";
    const REFUSED: &str = "Nothing was closed. New work started meanwhile: 1 running program.";
    let mut app = App::start("close-new-work", &[], None);
    let home = app.fixture.root().join("home");
    app.key("c");
    app.click("AXButton", "Add Terminal");
    app.click("AXButton", "Focus terminal");
    app.text(WAITS);
    app.tab_menu("Canvas", "Close Panel");
    app.wait_choices(QUESTION, None, &["OK", "Cancel"]);
    fs::write(home.join("go"), "").unwrap();
    let pid = app.wait_for("the program in the terminal", |_| {
        let pid = fs::read_to_string(home.join("pid")).ok()?.trim().to_owned();
        (!pid.is_empty() && runs(&pid)).then_some(pid)
    });
    app.click("AXButton", "OK");
    app.wait_choices(REFUSED, None, &["OK"]);
    app.click("AXButton", "OK");
    app.wait_gone("AXWindow", REFUSED);
    app.wait_element("AXButton", "Focus terminal");
    assert!(runs(&pid));
}

#[test]
fn a_save_that_fails_keeps_every_panel_and_says_why() {
    const QUESTION: &str = "Close 2 panels?";
    const FAILED: &str = "Nothing was closed. notes.txt was not saved. \
                          The file or its draft also changed elsewhere.";
    let mut app = App::start("close-save-fails", &[("notes.txt", "first\n")], None);
    let file = app.project().join("notes.txt");
    app.click("AXButton", "Terminal");
    app.wait_element("AXButton", "Focus terminal");
    app.edit_notes_again();
    app.key("cmd-a");
    app.text("draft\n");
    app.wait_shown("draft\n", true);
    fs::write(&file, "theirs\n").unwrap();
    app.wait_element("AXButton", "Keep mine");
    app.tab_menu("Untitled", "Close All Tabs");
    app.wait_choices(
        QUESTION,
        Some("Open work: 1 editor with unsaved edits."),
        &["Save and Close", "Close Without Saving", "Cancel"],
    );
    app.click("AXButton", "Save and Close");
    app.wait_choices(FAILED, None, &["OK"]);
    app.click("AXButton", "OK");
    app.wait_file("draft\n");
    app.wait_element("AXRadioButton", "Terminal");
    assert_eq!(fs::read_to_string(&file).unwrap(), "theirs\n");
}

#[test]
fn of_two_editors_on_one_unsaved_file_closing_one_asks_nothing_and_closing_both_asks() {
    let mut app = App::start("close-two-editors", &[("notes.txt", "first\n")], None);
    let file = app.project().join("notes.txt");
    let tabs = |app: &mut App| app.named("AXRadioButton", "Untitled").len();
    app.edit_notes();
    app.key("cmd-a");
    app.text("draft\n");
    app.wait_shown("draft\n", true);
    app.edit_notes_again();
    app.wait_shown("draft\n", true);
    assert_eq!(tabs(&mut app), 2);
    app.key("cmd-w");
    // Nobody answers, so a question would keep the second tab.
    app.wait_for("one tab", |app| (tabs(app) == 1).then_some(()));
    app.wait_shown("draft\n", true);

    app.edit_notes_again();
    app.wait_shown("draft\n", true);
    let tab = app.named("AXRadioButton", "Untitled")[0].center();
    app.press_at(MouseButton::Right, tab);
    app.click("AXMenuItem", "Close All Tabs");
    app.wait_choices(
        "Close 2 panels?",
        Some("Open work: 2 editors with unsaved edits."),
        &["Save and Close", "Close Without Saving", "Cancel"],
    );
    app.click("AXButton", "Save and Close");
    app.wait_element("AXGroup", "Open a surface");
    assert_eq!(fs::read_to_string(&file).unwrap(), "draft\n");
}

/// The panels move with their programs, or close without another question
/// when nothing in them is lost.
#[test]
fn closing_a_canvas_beside_another_asks_where_its_panels_go_and_nothing_more() {
    const QUESTION: &str = "Close this canvas?";
    const HELD: Option<&str> = Some("This canvas has 1 open panel.");
    const CHOICES: [&str; 3] = ["Move to Another Canvas", "Close All Panels", "Cancel"];
    let mut app = App::start("close-canvas-move", &[], None);
    let canvases = |app: &mut App| app.named("AXRadioButton", "Canvas").len();
    app.key("c");
    app.wait_element("AXRadioButton", "Canvas");
    let close = |app: &mut App, first: bool| {
        let tabs = app.named("AXRadioButton", "Canvas");
        let tab = if first { tabs.first() } else { tabs.last() };
        let at = tab.unwrap().center();
        app.press_at(MouseButton::Right, at);
        app.click("AXMenuItem", "Close Panel");
    };
    app.another_canvas();
    app.click("AXButton", "Add Terminal");
    let pid = app.run_program();
    close(&mut app, false);
    app.wait_choices(QUESTION, HELD, &CHOICES);
    app.click("AXButton", "Move to Another Canvas");
    app.wait_for("one canvas", |app| (canvases(app) == 1).then_some(()));
    assert!(runs(&pid));
    app.wait_element("AXButton", "Focus terminal");

    app.another_canvas();
    app.click("AXButton", "Add Terminal");
    app.wait_element("AXButton", "Focus terminal");
    close(&mut app, false);
    app.wait_choices(QUESTION, HELD, &CHOICES);
    app.click("AXButton", "Close All Panels");
    app.wait_for("one canvas", |app| (canvases(app) == 1).then_some(()));
    assert!(runs(&pid));
}

#[test]
fn cancelling_after_choosing_to_move_keeps_every_panel_where_it_was() {
    const WORK: Option<&str> = Some("Open work: 1 running program.");
    let mut app = App::start("close-move-cancel", &[], None);
    let canvases = |app: &mut App| app.named("AXRadioButton", "Canvas").len();
    app.key("c");
    app.wait_element("AXRadioButton", "Canvas");
    app.another_canvas();
    app.new_window_tab();
    app.click("AXButton", "Terminal");
    app.wait_element("AXButton", "Focus terminal");
    let pid = app.run_program();
    app.show_canvas(0);
    app.click("AXButton", "Add Files Panel");
    app.wait_element("AXButton", "New File");

    // The first canvas and the terminal close, the second canvas stays.
    let stays = app.named("AXRadioButton", "Canvas")[1].center();
    app.press_at(MouseButton::Right, stays);
    app.click("AXMenuItem", "Close Other Tabs");
    app.wait_choices(
        "Close this canvas?",
        Some("This canvas has 1 open panel."),
        &["Move to Another Canvas", "Close All Panels", "Cancel"],
    );
    app.click("AXButton", "Move to Another Canvas");
    app.wait_choices("Close 2 panels?", WORK, &["Close", "Cancel"]);
    app.click("AXButton", "Cancel");
    app.wait_gone("AXWindow", "Close 2 panels?");
    assert_eq!(canvases(&mut app), 2);
    assert!(runs(&pid));
    app.show_canvas(0);
    app.wait_element("AXButton", "New File");
}

#[test]
fn a_program_started_while_the_discard_question_is_open_keeps_the_worktree() {
    const REFUSED: &str = "Discard failed for \u{201c}topic\u{201d}: A program or unsaved edit in \
                           this worktree was not part of your answer. Nothing was removed.";
    let mut app = App::start("close-worktree-new-work", &[("a.txt", "a\n")], None);
    let home = app.fixture.root().join("home");
    let linked = app.terminal_in_new_worktree();
    app.click("AXButton", "Focus terminal");
    app.text(WAITS);
    app.ask_to_discard_topic();
    fs::write(home.join("go"), "").unwrap();
    let pid = app.wait_for("the program in the terminal", |_| {
        let pid = fs::read_to_string(home.join("pid")).ok()?.trim().to_owned();
        (!pid.is_empty() && runs(&pid)).then_some(pid)
    });
    app.press_in_worktrees("Discard");
    app.wait_for("the refusal", |app| {
        if app.find("AXMenu", "Worktrees").is_none() {
            app.key("alt-cmd-w");
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
        let elements = app.elements();
        elements
            .iter()
            .any(|element| element.value == REFUSED)
            .then_some(())
    });
    assert!(runs(&pid) && linked.exists());
}

#[test]
fn cancelling_the_removal_of_a_missing_worktree_keeps_its_running_program() {
    const QUESTION: &str = "Remove the saved entry of 1 missing worktree?";
    const LOST: Option<&str> = Some("1 running program will be lost.");
    const REMOVE: &str = "Remove missing worktrees";
    let mut app = App::start("close-missing", &[("a.txt", "a\n")], None);
    let project = app.project();
    let linked = app.terminal_in_new_worktree();
    let pid = app.run_program();
    app.key("alt-cmd-w");
    app.standing_still("AXMenu", "Worktrees");
    fs::remove_dir_all(&linked).unwrap();
    git(&project, &["worktree", "prune", "--expire=now"]);
    for answer in ["Cancel", "OK"] {
        app.press_in_worktrees(REMOVE);
        app.wait_choices(QUESTION, LOST, &["OK", "Cancel"]);
        assert!(runs(&pid));
        app.click("AXButton", answer);
        app.wait_gone("AXWindow", QUESTION);
        if answer == "Cancel" {
            assert!(runs(&pid));
        }
    }
    app.wait_for("the program to end", |_| (!runs(&pid)).then_some(()));
}

#[test]
fn a_worktree_goes_with_its_running_program_after_one_question() {
    const LOST: &str = "WARNING: 1 running program will be lost.";
    let mut app = App::start("close-worktree", &[("a.txt", "a\n")], None);
    let linked = app.terminal_in_new_worktree();
    let pid = app.run_program();

    app.ask_to_discard_topic();
    app.wait_labelled_part(LOST);
    app.press_in_worktrees("Cancel");
    app.wait_gone("AXGroup", "Discard \u{201c}topic\u{201d}?");
    assert!(runs(&pid) && linked.exists());
    app.key("escape");
    app.wait_gone("AXMenu", "Worktrees");

    app.ask_to_discard_topic();
    app.wait_labelled_part(LOST);
    assert!(runs(&pid));
    app.press_in_worktrees("Discard");
    // Nobody answers a second question.
    app.wait_for("the program to end", |_| (!runs(&pid)).then_some(()));
    app.wait_for("the checkout to go", |_| (!linked.exists()).then_some(()));
    app.wait_gone("AXButton", "Focus terminal");
}
