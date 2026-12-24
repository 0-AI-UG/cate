//! The file tree and its entries: finding, creating, renaming, deleting and
//! moving them.

use super::{App, DriverRequest, Element, MouseButton, MousePhase};
use std::{fs, os::unix::fs::symlink, path::Path};

impl App {
    /// Chooses `item` in the menu of the row of this file, folder or result.
    pub(super) fn choose(&mut self, row: &str, item: &str) {
        let at = self.wait_element("AXButton", row).center();
        self.press_at(MouseButton::Right, at);
        self.wait_element("AXMenu", &format!("{row} Menu"));
        self.click("AXMenuItem", item);
        self.wait_gone("AXMenu", &format!("{row} Menu"));
    }

    /// Chooses `item` in the menu of the tree itself, below its last row.
    pub(super) fn choose_in_tree(&mut self, item: &str) {
        let tree = self.wait_element("AXGroup", "Drop files into current folder");
        let below = (tree.center().0, tree.y + tree.height - 10.0);
        self.press_at(MouseButton::Right, below);
        self.wait_element("AXMenu", "Files Menu");
        self.click("AXMenuItem", item);
        self.wait_gone("AXMenu", "Files Menu");
    }

    fn wait_copied(&mut self, text: &str) {
        self.wait_for(&format!("{text:?} on the clipboard"), |app| {
            (app.driver.clipboard().unwrap() == text).then_some(())
        });
    }

    /// Drags with the left button from one point to another.
    pub(super) fn drag(&mut self, from: (f64, f64), to: (f64, f64)) {
        self.mouse(MousePhase::Move, MouseButton::Left, from, 0);
        self.mouse(MousePhase::Down, MouseButton::Left, from, 1);
        for step in 1..=8 {
            let part = f64::from(step) / 8.0;
            let at = (
                from.0 + (to.0 - from.0) * part,
                from.1 + (to.1 - from.1) * part,
            );
            self.mouse(MousePhase::Drag, MouseButton::Left, at, 1);
        }
        self.mouse(MousePhase::Up, MouseButton::Left, to, 1);
    }

    /// Fills in the field of this name, which has the keyboard already.
    fn fill(&mut self, field: &str, text: &str) {
        self.wait_active("AXTextField", field);
        self.key("cmd-a");
        self.text(text);
        self.wait_for(&format!("{text:?} in {field}"), |app| {
            app.find("AXTextField", field)
                .filter(|field| field.value == text)
        });
    }
}

fn wait_path(app: &mut App, path: &Path, there: bool) {
    let what = if there { "" } else { "no " };
    app.wait_for(&format!("{what}{}", path.display()), |_| {
        (path.symlink_metadata().is_ok() == there).then_some(())
    });
}

/// A project with the folder `docs`, which holds `note.txt`, and `other.txt`.
fn start(name: &'static str) -> App {
    let mut app = App::start(name, &[("other.txt", "other\n")], None);
    let docs = app.project().join("docs");
    fs::create_dir(&docs).unwrap();
    fs::write(docs.join("note.txt"), "note\n").unwrap();
    app.click("AXButton", "Files");
    app.wait_element("AXButton", "docs");
    app
}

#[test]
fn the_filter_narrows_the_tree_and_clearing_it_brings_the_tree_back() {
    let mut app = start("files-filter");
    app.click("AXTextField", "Filter files");
    app.fill("Filter files", "note");
    app.wait_element("AXButton", "docs/note.txt");
    app.wait_gone("AXButton", "other.txt");
    // The next name takes the place of the first.
    app.fill("Filter files", "other");
    app.wait_element("AXButton", "other.txt");
    app.wait_gone("AXButton", "docs/note.txt");
    app.click("AXButton", "Clear search");
    app.wait_element("AXButton", "docs");
    app.wait_element("AXButton", "other.txt");
    let field = app.wait_element("AXTextField", "Filter files");
    assert_eq!(field.value, "");
}

#[test]
fn arrow_keys_open_and_close_a_folder_and_menus_copy_exact_paths() {
    let mut app = start("files-keys");
    app.click("AXButton", "docs");
    app.wait_element("AXButton", "note.txt");
    app.key("left");
    app.wait_gone("AXButton", "note.txt");
    app.key("right");
    app.wait_element("AXButton", "note.txt");

    let project = app.project();
    app.choose("note.txt", "Copy Path");
    app.wait_copied(project.join("docs/note.txt").to_str().unwrap());
    app.choose("note.txt", "Copy Relative Path");
    app.wait_copied("docs/note.txt");
    app.choose_in_tree("Copy Relative Path");
    app.wait_copied(".");
    app.choose_in_tree("Copy Path");
    app.wait_copied(project.to_str().unwrap());

    app.choose_in_tree("Find in Folder\u{2026}");
    app.wait_active("AXTextField", "Filter files");
    app.text("note");
    app.wait_element("AXButton", "docs/note.txt");
}

#[test]
fn entries_are_created_renamed_and_deleted_in_the_browsed_folder() {
    let mut app = start("files-entries");
    let project = app.project();
    let docs = project.join("docs");
    app.click("AXButton", "docs");
    app.wait_element("AXButton", "note.txt");

    // Another program's file. Nothing else makes the tree list again here.
    fs::write(docs.join("outside.txt"), "").unwrap();
    app.wait_element("AXButton", "outside.txt");

    for (kind, noun, name) in [("Folder", "folder", "made"), ("File", "file", "made.txt")] {
        app.click("AXButton", &format!("New {kind}"));
        app.fill(&format!("New {noun} name"), name);
        app.click("AXButton", &format!("Create {kind}"));
        app.wait_element("AXButton", name);
        assert!(!project.join(name).exists(), "{name} is in the root");
    }
    assert!(docs.join("made").is_dir());
    assert_eq!(fs::read(docs.join("made.txt")).unwrap(), b"");

    fs::write(docs.join("made/child.txt"), "child\n").unwrap();
    fs::write(docs.join("made.txt"), "kept\n").unwrap();
    for (old, new) in [("made.txt", "renamed.txt"), ("made", "renamed")] {
        app.choose(old, "Rename\u{2026}");
        let field = app.wait_element("AXTextField", "New name");
        assert_eq!(field.value, old);
        app.fill("New name", new);
        app.click("AXButton", "Rename");
        app.wait_element("AXButton", new);
        app.wait_gone("AXButton", old);
        wait_path(&mut app, &docs.join(old), false);
    }
    let read = |file: &str| fs::read_to_string(docs.join(file)).unwrap();
    assert_eq!(read("renamed.txt"), "kept\n");
    assert_eq!(read("renamed/child.txt"), "child\n");

    let question = |name: &str| format!("Delete \"{name}\"? This cannot be undone.");
    app.choose("renamed.txt", "Delete");
    app.wait_element("AXStaticText", &question("renamed.txt"));
    app.click("AXButton", "Cancel Delete");
    app.wait_gone("AXStaticText", &question("renamed.txt"));
    assert_eq!(read("renamed.txt"), "kept\n");
    app.choose("renamed.txt", "Delete");
    app.click("AXButton", "Confirm Delete renamed.txt");
    app.wait_gone("AXButton", "renamed.txt");
    wait_path(&mut app, &docs.join("renamed.txt"), false);

    // Command-Backspace takes the row of the last click.
    app.click("AXButton", "renamed");
    app.wait_element("AXButton", "child.txt");
    app.key("cmd-backspace");
    app.wait_element("AXStaticText", &question("renamed"));
    assert_eq!(read("renamed/child.txt"), "child\n");
    app.click("AXButton", "Confirm Delete renamed");
    app.wait_gone("AXButton", "renamed");
    wait_path(&mut app, &docs.join("renamed"), false);
}

/// Its menus must open over the dock as they do on the canvas.
#[test]
fn row_menus_of_a_docked_files_panel_work_by_keyboard_and_act_on_their_row() {
    let mut app = start("files-docked");
    let docs = app.project().join("docs");
    // The menu opens while the folder's first listing is still on its way.
    app.click("AXButton", "docs");
    for (row, first, second) in [
        ("docs", "New File\u{2026}", "New Folder\u{2026}"),
        ("note.txt", "Open", "Open on Canvas"),
    ] {
        let menu = format!("{row} Menu");
        let at = app.wait_element("AXButton", row).center();
        app.press_at(MouseButton::Right, at);
        app.wait_element("AXMenu", &menu);
        app.wait_element("AXMenuItem", first);
        for (key, item) in [("down", first), ("down", second), ("up", first)] {
            app.key(key);
            app.wait_active("AXMenuItem", item);
        }
        app.key("escape");
        app.wait_gone("AXMenu", &menu);
    }

    app.choose("docs", "New Folder\u{2026}");
    app.fill("New folder name", "inner");
    app.click("AXButton", "Create Folder");
    app.wait_element("AXButton", "inner");
    assert!(docs.join("inner").is_dir());
    // Beside the file whose menu it was.
    app.choose("note.txt", "New File\u{2026}");
    app.fill("New file name", "beside.txt");
    app.click("AXButton", "Create File");
    app.wait_element("AXButton", "beside.txt");
    assert_eq!(fs::read(docs.join("beside.txt")).unwrap(), b"");

    app.choose("note.txt", "Open");
    app.wait_file("note\n");
    let tab = app.wait_element("AXRadioButton", "note.txt");
    let files = app.wait_element("AXRadioButton", "Untitled");
    assert_eq!(tab.y, files.y, "both tabs are in the window's dock");

    // The tab copies the path of the file it shows.
    for (item, copied) in [
        ("Copy Path", docs.join("note.txt").to_str().unwrap()),
        ("Copy Relative Path", "docs/note.txt"),
    ] {
        app.press_at(MouseButton::Right, tab.center());
        app.click("AXMenuItem", item);
        app.wait_gone("AXMenu", "Tab Menu");
        app.wait_copied(copied);
    }
}

/// The rows the tree draws, top to bottom.
fn rows(app: &mut App, prefix: &str) -> Vec<Element> {
    let mut rows = app.elements();
    rows.retain(|row| row.role == "AXButton" && row.label.starts_with(prefix));
    rows.sort_by(|a, b| a.y.total_cmp(&b.y));
    rows
}

fn scroll_tree(app: &mut App, dy: i32) {
    let window = app.window().unwrap().id;
    let tree = app.wait_element("AXGroup", "Drop files into current folder");
    let (x, y) = tree.center();
    let scroll = DriverRequest::Scroll {
        window,
        x,
        y,
        dx: 0,
        dy,
    };
    app.driver.send(&scroll).unwrap();
}

#[test]
fn a_long_folder_lists_whole_and_draws_only_the_rows_near_the_view() {
    const FILES: usize = 1000;
    let mut app = App::start("files-long", &[], None);
    let long = app.project().join("long");
    fs::create_dir(&long).unwrap();
    for index in 0..FILES {
        fs::write(long.join(format!("row-{index:04}.txt")), "").unwrap();
    }
    app.click("AXButton", "Files");
    app.click("AXButton", "long");
    let first = app.wait_element("AXButton", "row-0000.txt");
    let tree = app.wait_element("AXGroup", "Drop files into current folder");
    let near = (tree.height / first.height) as usize + 15;
    let drawn = |app: &mut App| {
        let rows = rows(app, "row-");
        assert!(rows.len() <= near, "{} rows are drawn", rows.len());
        rows
    };
    let before = drawn(&mut app);
    scroll_tree(&mut app, -(2.0 * tree.height) as i32);
    app.wait_for("other rows", |app| {
        let rows = drawn(app);
        (rows.len() > 2 && rows[0].label > before.last().unwrap().label).then_some(())
    });
    // More than one page of the runtime, without a button for the next one.
    scroll_tree(&mut app, -1_000_000);
    app.wait_element("AXButton", &format!("row-{:04}.txt", FILES - 1));
    assert!(app.find("AXButton", "Next").is_none());
    drawn(&mut app);

    fs::write(long.join("row-9999.txt"), "").unwrap();
    app.wait_for("the file from outside", |app| {
        scroll_tree(app, -1_000_000);
        app.find("AXButton", "row-9999.txt")
    });

    // The arrow keys bring the row they reach into view.
    scroll_tree(&mut app, 1_000_000);
    let first = app.wait_element("AXButton", "row-0000.txt").center();
    app.command_click(first);
    for _ in 0..45 {
        app.key("down");
    }
    let row = app.wait_element("AXButton", "row-0045.txt");
    assert!(row.y >= tree.y && row.y + row.height <= tree.y + tree.height);

    app.choose("row-0045.txt", "Rename\u{2026}");
    app.fill("New name", "unfinished.txt");
    scroll_tree(&mut app, -1_000_000);
    app.wait_gone("AXButton", "row-0045.txt");
    let field = app.wait_element("AXTextField", "New name");
    assert_eq!(field.value, "unfinished.txt");
    drawn(&mut app);
    app.click("AXButton", "Cancel Rename");
    app.wait_gone("AXTextField", "New name");
    assert!(long.join("row-0045.txt").exists());
    assert!(!long.join("unfinished.txt").exists());
}

#[test]
fn picked_rows_are_copied_and_deleted_together_and_a_dragged_row_moves() {
    let names = ["a.txt", "b.txt", "c.txt", "d.txt", "e.txt"];
    let files = names.map(|name| (name, "text\n"));
    let mut app = App::start("files-picked", &files, None);
    let project = app.project();
    let folder = project.join("folder");
    fs::create_dir(&folder).unwrap();
    // A folder with a link to a file elsewhere, and such a link itself.
    let target = app.fixture.root().join("target.txt");
    fs::write(&target, "target\n").unwrap();
    fs::create_dir(project.join("links")).unwrap();
    symlink(&target, project.join("links/inside")).unwrap();
    symlink(&target, project.join("link")).unwrap();
    app.click("AXButton", "Files");
    app.wait_element("AXButton", "links");

    // From a to d, without c.
    for (held, row) in [("cmd", "a.txt"), ("shift", "d.txt"), ("cmd", "c.txt")] {
        let at = app.wait_element("AXButton", row).center();
        app.click_with(held, MouseButton::Left, at);
    }
    app.choose("b.txt", "Copy 3 Items");
    app.choose("folder", "Paste");
    for copy in ["a.txt", "b.txt", "d.txt"] {
        wait_path(&mut app, &folder.join(copy), true);
    }
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 3);

    app.choose("b.txt", "Delete 3 Items");
    app.wait_element("AXStaticText", "Delete 3 items? This cannot be undone.");
    assert!(names.iter().all(|name| project.join(name).exists()));
    app.click("AXButton", "Confirm Delete 3 Items");
    for gone in ["a.txt", "b.txt", "d.txt"] {
        app.wait_gone("AXButton", gone);
        wait_path(&mut app, &project.join(gone), false);
    }
    for kept in ["c.txt", "e.txt"] {
        assert!(project.join(kept).exists(), "{kept} was not picked");
    }

    let from = app.wait_element("AXButton", "e.txt").center();
    let to = app.wait_element("AXButton", "folder").center();
    app.drag(from, to);
    wait_path(&mut app, &folder.join("e.txt"), true);
    wait_path(&mut app, &project.join("e.txt"), false);
    assert_eq!(fs::read(folder.join("e.txt")).unwrap(), b"text\n");

    // Like Electron, the tree does not list links, and never deletes through one.
    assert!(app.find("AXButton", "link").is_none());
    app.choose("links", "Delete");
    app.click("AXButton", "Confirm Delete links");
    app.wait_gone("AXButton", "links");
    wait_path(&mut app, &project.join("links"), false);
    assert_eq!(fs::read(&target).unwrap(), b"target\n");
}
