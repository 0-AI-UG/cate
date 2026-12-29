//! Search results, and files that leave the tree: opened on the canvas,
//! dropped on a terminal or saved elsewhere.

use super::{App, Element, MouseButton, MousePhase};
use std::{fs, time::Duration};

impl App {
    /// Searches the files' contents for `query` in the shown Files panel.
    fn search(&mut self, query: &str) {
        self.click("AXButton", "Search sidebar");
        self.wait_element("AXButton", "Match Case");
        self.wait_focused("AXTextField Search");
        self.text(query);
    }

    /// Rests the pointer on the middle of this element.
    fn rest_on(&mut self, role: &str, label: &str) {
        let at = self.wait_element(role, label).center();
        self.mouse(MousePhase::Move, MouseButton::Left, at, 0);
    }
}

#[test]
fn matches_stand_under_their_file_and_are_dismissed_alone_or_with_it() {
    let files = [
        ("one.txt", "needle first\nnothing\nneedle second\n"),
        ("two.txt", "\n\nsome needle\n"),
    ];
    let mut app = App::start("files-matches", &files, None);
    app.click("AXButton", "Files");
    app.wait_draft();
    app.search("needle");
    app.wait_element("AXGroup", "one.txt, 2 matches");
    app.wait_element("AXGroup", "two.txt, 1 match");
    // The files stand in the order in which their matches arrive.
    let y = |app: &mut App, role: &str, label: &str| app.wait_element(role, label).y;
    let one = y(&mut app, "AXGroup", "one.txt, 2 matches");
    let two = y(&mut app, "AXGroup", "two.txt, 1 match");
    let first = y(&mut app, "AXButton", "one.txt, line 1");
    let second = y(&mut app, "AXButton", "one.txt, line 3");
    let other = y(&mut app, "AXButton", "two.txt, line 3");
    assert!(one < first && first < second && two < other);
    let between = |from: f64, to: f64| from < two && two < to;
    assert!(
        !between(one, second),
        "two.txt stands among the lines of one.txt"
    );

    app.rest_on("AXButton", "one.txt, line 1");
    app.click("AXButton", "Dismiss match");
    app.wait_gone("AXButton", "one.txt, line 1");
    app.wait_element("AXGroup", "one.txt, 1 match");
    app.wait_element("AXButton", "one.txt, line 3");
    app.wait_element("AXButton", "two.txt, line 3");

    app.rest_on("AXGroup", "one.txt, 1 match");
    app.click("AXButton", "Dismiss file");
    app.wait_gone("AXGroup", "one.txt, 1 match");
    app.wait_gone("AXButton", "one.txt, line 3");
    app.wait_element("AXGroup", "two.txt, 1 match");
    assert_eq!(
        fs::read_to_string(app.project().join("one.txt")).unwrap(),
        files[0].1
    );

    app.click("AXButton", "two.txt, line 3");
    app.wait_file(files[1].1);
    app.wait_active("AXTextArea", "File contents");
    app.text("typed ");
    // As beside any file, the panel shows the match's line.
    app.wait_file("\n\ntyped some needle\n");
}

/// Each terminal says where it started and keeps what is pasted.
const KEEP: &str = "/bin/pwd > \"$HOME/where\"; /bin/stty raw -echo; \
     exec /bin/cat > \"$HOME/pasted\"";

#[test]
fn files_open_on_the_canvas_and_paste_their_paths_into_a_terminal() {
    let files = [
        ("a.txt", "a\n"),
        ("b.txt", "b\n"),
        ("my notes.txt", "one\ntwo\nneedle\n"),
    ];
    let mut app = App::start("files-canvas", &files, Some(KEEP));
    let project = app.project();
    let home = app.fixture.root().join("home");
    app.key("c");
    app.click("AXButton", "Add Files Panel");
    app.wait_element("AXButton", "Save As\u{2026}");
    app.wait_element("AXButton", "a.txt");

    app.choose_in_tree("Open in Integrated Terminal");
    app.wait_element("AXButton", "Create new terminal at position 1");
    app.key("enter");
    let place = format!("{}\n", project.display());
    app.wait_for("the terminal to start in the folder of the tree", |_| {
        let place_seen = fs::read_to_string(home.join("where")).ok()?;
        (place_seen == place).then_some(())
    });

    app.key("cmd-1");
    app.standing_still("AXButton", "Focus terminal");
    let pasted = |app: &mut App, row: &str, expected: &str| {
        let from = app.standing_still("AXButton", row);
        let to = app.standing_still("AXButton", "Focus terminal");
        app.drag(from, to);
        app.wait_for(&format!("{expected} in the terminal"), |_| {
            let bytes = fs::read_to_string(home.join("pasted")).ok()?;
            bytes.ends_with(expected).then_some(())
        });
    };
    let root = project.display();
    pasted(&mut app, "a.txt", &format!("{root}/a.txt"));
    pasted(&mut app, "my notes.txt", &format!("'{root}/my notes.txt'"));
    app.search("needle");
    pasted(
        &mut app,
        "my notes.txt, line 3",
        &format!("'{root}/my notes.txt:3'"),
    );
    pasted(
        &mut app,
        "Collapse my notes.txt",
        &format!("'{root}/my notes.txt'"),
    );
}

#[test]
fn one_or_several_files_open_in_panels_of_their_own_on_the_canvas() {
    let files = [("a.txt", "a\n"), ("b.txt", "b\n"), ("c.txt", "c\n")];
    let mut app = App::start("files-side-by-side", &files, None);
    app.key("c");
    app.click("AXButton", "Add Files Panel");
    app.wait_draft();
    app.choose("c.txt", "Open on Canvas");
    app.wait_element("AXButton", "Create new files at position 1");
    app.key("enter");
    app.wait_element("AXButton", "Reveal c.txt");
    app.wait_file("c\n");

    // Both panels have a tree now; the first one's is in view again.
    app.click("AXButton", "Reveal Untitled");
    let mut last = None;
    let rows = app.wait_for("the first tree to stand still", |app| {
        std::thread::sleep(Duration::from_millis(150));
        let rows = ["a.txt", "b.txt"].map(|label| {
            let shown = |row: &Element| {
                let (x, y) = row.center();
                row.label == label && row.role == "AXButton" && x < 1100.0 && y > 0.0
            };
            app.elements()
                .iter()
                .find(|row| shown(row))
                .map(Element::center)
        });
        let [Some(a), Some(b)] = rows else {
            return None;
        };
        (last.replace([a, b]) == Some([a, b])).then_some([a, b])
    });
    for row in rows {
        app.command_click(row);
    }
    app.press_at(MouseButton::Right, rows[1]);
    app.click("AXMenuItem", "Open 2 Files on Canvas");
    for (panel, text) in [("Reveal a.txt", "a\n"), ("Reveal b.txt", "b\n")] {
        app.wait_element("AXButton", panel);
        app.wait_for(&format!("an Editor with {text:?}"), |app| {
            app.elements()
                .into_iter()
                .find(|editor| editor.label == "File contents" && editor.value == text)
        });
    }
}

#[test]
fn cancelling_save_as_writes_nothing_and_goes_back_to_the_editor() {
    let mut app = App::start("files-save-as", &[("notes.txt", "notes\n")], None);
    app.edit_notes();
    app.key("cmd-shift-s");
    app.wait_focused("AXTextField File name");
    app.key("cmd-a");
    app.text("copy.txt");
    app.wait_element("AXButton", "Save");
    app.click("AXButton", "Cancel");
    app.wait_gone("AXTextField", "File name");
    app.wait_focused("AXTextArea File contents");
    let names = |app: &App| {
        let mut names: Vec<_> = fs::read_dir(app.project())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| !name.starts_with('.'))
            .collect();
        names.sort();
        names
    };
    assert_eq!(names(&app), ["notes.txt"]);
}

#[test]
#[ignore = "gap: files-save-path-dialog-controls"]
fn save_as_lists_the_folders_first_and_stays_in_the_workspace() {
    let files = [("a.txt", ""), ("notes.txt", "notes\n")];
    let mut app = App::start("files-save-as-list", &files, None);
    fs::create_dir(app.project().join("src")).unwrap();
    app.edit_notes();
    app.key("cmd-shift-s");
    let folder = app.wait_for("the folder in Save As", |app| {
        app.find_in("Save As", "AXButton", "src")
    });
    let file = app.find_in("Save As", "AXButton", "a.txt").unwrap();
    assert!(folder.y < file.y);
    let up = app.find_in("Save As", "AXButton", "Up one folder").unwrap();
    assert!(!up.enabled);
}

#[test]
fn file_rows_show_their_git_state() {
    let files = [
        ("clean.txt", "clean\n"),
        ("modified.txt", "modified\n"),
        ("old.txt", "a file that gets another name\n"),
    ];
    let mut app = App::start("files-git", &files, None);
    let project = app.project();
    fs::write(project.join("modified.txt"), "edited\n").unwrap();
    fs::write(project.join("untracked.txt"), "untracked\n").unwrap();
    fs::write(project.join("added.txt"), "added\n").unwrap();
    super::git(&project, &["add", "added.txt"]);
    super::git(&project, &["mv", "old.txt", "renamed.txt"]);
    app.click("AXButton", "Files");
    for (file, state) in [
        ("modified.txt", "Modified"),
        ("added.txt", "Added"),
        ("untracked.txt", "Untracked"),
        ("renamed.txt", "Renamed"),
    ] {
        app.wait_for(&format!("{file} as {state}"), |app| {
            app.find_in(file, "AXStaticText", state)
        });
    }
    for state in ["Modified", "Added", "Untracked", "Renamed"] {
        assert!(app.find_in("clean.txt", "AXStaticText", state).is_none());
    }
}
