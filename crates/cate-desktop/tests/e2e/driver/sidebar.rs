//! The sidebar beside every screen, and what its workspaces show.

use super::{App, Command, FixtureProcess, MouseButton, MousePhase, fs, start_engine};
use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
};

/// Another workspace beside the fixture's project, with its own engine.
pub(super) struct Beside {
    pub(super) folder: PathBuf,
    pub(super) engine: FixtureProcess,
}

impl App {
    /// Serves a second folder, which the app does not know yet.
    pub(super) fn serve_beside(&self, name: &str) -> Beside {
        self.serve_beside_with(name, &[])
    }

    pub(super) fn serve_beside_with(&self, name: &str, more: &[&OsStr]) -> Beside {
        let folder = self.fixture.root().join(name);
        fs::create_dir(&folder).unwrap();
        self.list_folder(&folder);
        let mut serve = self.folder_runtime(&folder);
        serve.args(more);
        let engine = start_engine(&mut serve);
        Beside { folder, engine }
    }

    /// Another computer: its own daemon and data root, with this folder.
    pub(super) fn serve_computer(&self, name: &str, more: &[&OsStr]) -> Beside {
        let folder = self.fixture.root().join(name);
        fs::create_dir(&folder).unwrap();
        let data = self.fixture.root().join(format!("{name}-data"));
        cate_foundation::prepare_private_directory(&data).unwrap();
        let mut serve = Command::new(self.serve.get_program());
        serve.env_clear().current_dir(self.fixture.root());
        let root = self.fixture.root();
        for argument in self.serve.get_args() {
            if argument == root.as_os_str() {
                serve.arg(&data);
            } else {
                serve.arg(argument);
            }
        }
        serve.args(more);
        let engine = start_engine(&mut serve);
        super::list_folder(&data, &folder);
        Beside { folder, engine }
    }

    /// Picks a folder in the native panel of Open Folder.
    pub(super) fn open_folder(&mut self, folder: &Path) {
        self.click("AXButton", "Open Workspace…");
        self.click("AXButton", "Open Folder…");
        self.answer_panel("open panel Open Workspace", &[folder]);
    }

    pub(super) fn row(folder: &Path) -> String {
        folder.display().to_string()
    }

    /// Trusts and opens a folder this device did not know.
    pub(super) fn trust_folder(&mut self, folder: &Path) {
        self.open_folder(folder);
        self.wait_active("AXButton", "Don't open");
        self.click("AXButton", "Trust and open");
        self.wait_open(folder);
    }

    /// Waits until the window shows this workspace's canvas.
    pub(super) fn wait_open(&mut self, folder: &Path) {
        let name = folder.file_name().unwrap().to_str().unwrap();
        let title = format!("{name} \u{b7} Cate");
        self.wait_for(&format!("{name} to show"), |app| {
            app.window().filter(|window| window.title == title)?;
            app.find("AXGroup", "Drop files into workspace temporary folder")
        });
    }

    /// Waits until a workspace that is not shown is connected again.
    pub(super) fn wait_kept(&mut self, folder: &Path) {
        let row = Self::row(folder);
        self.wait_for(&format!("{row} to stay connected"), |app| {
            app.find("AXButton", &row)?;
            let status = app.find_in(&row, "AXImage", "Reconnecting");
            status.is_none().then_some(())
        });
    }

    pub(super) fn click_row(&mut self, folder: &Path) {
        self.click("AXButton", &Self::row(folder));
    }
}

/// `-STOP` holds the process where it is, so what connects to it waits;
/// `-CONT` lets it go on.
pub(super) fn signal(engine: &FixtureProcess, signal: &str) {
    let sent = Command::new("/bin/kill")
        .args([signal, &engine.id().to_string()])
        .status()
        .unwrap();
    assert!(sent.success());
}

#[test]
fn the_sidebar_is_there_without_a_workspace() {
    let mut app = App::launch("sidebar-screens", &[], None, &[], false);
    let project = App::row(&app.project());
    app.wait_active("AXButton", "Don't open");
    app.wait_element("AXButton", &project);
    app.click("AXButton", "Settings");
    app.wait_element("AXWindow", "Settings");
    app.key("escape");
    app.wait_gone("AXWindow", "Settings");

    app.click("AXButton", "Don't open");
    app.wait_element("AXList", "Open a workspace");
    app.click("AXButton", "Usage");
    app.wait_element("AXStaticText", "Open a workspace to see usage.");
    app.key("escape");
    app.wait_gone("AXStaticText", "Open a workspace to see usage.");
    app.click("AXButton", "Hide Sidebar");
    app.wait_gone("AXButton", "Settings");
    app.click("AXButton", "Show Sidebar");
    app.wait_element("AXButton", "Settings");
}

#[test]
fn choosing_another_workspace_leaves_the_one_that_opens() {
    let mut app = App::launch("sidebar-opening", &[], None, &[], false);
    app.click("AXButton", "Trust and open");
    app.wait_element("AXGroup", "Open a surface");
    let project = app.project();
    let beside = app.serve_beside("beside");

    // Its trust question is open, and the list still takes changes.
    app.open_folder(&beside.folder);
    app.wait_active("AXButton", "Don't open");
    let row = app.wait_element("AXButton", &App::row(&beside.folder));
    app.press_at(MouseButton::Right, row.center());
    app.click("AXMenuItem", "Rename Workspace");
    app.text("Elsewhere\n");
    app.click_row(&project);
    app.wait_element("AXGroup", "Open a surface");
    assert!(app.find("AXButton", "Don't open").is_none());

    // A workspace that does not answer says so and can be left too.
    signal(&beside.engine, "-STOP");
    app.open_folder(&beside.folder);
    app.wait_element("AXGroup", "Opening workspace");
    app.click_row(&project);
    app.wait_element("AXGroup", "Open a surface");
    // Its canvas has the keyboard.
    app.key("c");
    app.wait_element("AXRadioButton", "Canvas");
}

/// The runtime does not answer meanwhile, so nothing was dialed again.
#[test]
fn an_open_workspace_shows_its_live_connection() {
    let mut app = App::launch("sidebar-live", &[], None, &[], false);
    app.click("AXButton", "Trust and open");
    let project = app.project();
    app.wait_open(&project);
    let beside = app.serve_beside("beside");
    app.trust_folder(&beside.folder);
    app.wait_kept(&project);
    signal(&app.engine, "-STOP");
    app.click_row(&project);
    app.wait_open(&project);
}

#[test]
fn a_panel_of_another_open_workspace_shows_with_one_click() {
    let mut app = App::launch("sidebar-panels", &[], None, &[], false);
    app.click("AXButton", "Trust and open");
    let project = app.project();
    app.wait_open(&project);
    app.key("c");
    app.wait_element("AXRadioButton", "Canvas");
    app.click("AXButton", "Add Terminal");
    let beside = app.serve_beside("beside");
    app.trust_folder(&beside.folder);

    let panel = app.wait_for("the terminal below its workspace", |app| {
        app.find_in("Panels of project", "AXButton", "Reveal Terminal 1")
    });
    app.press_at(MouseButton::Left, panel.center());
    app.wait_open(&project);
    app.wait_for("the revealed terminal", |app| {
        app.find("AXButton", "Focus terminal")
    });

    // Its menu belongs to the panel wherever the window was.
    app.click_row(&beside.folder);
    app.wait_open(&beside.folder);
    let panel = app.wait_for("the terminal below its workspace", |app| {
        app.find_in("Panels of project", "AXButton", "Reveal Terminal 1")
    });
    app.press_at(MouseButton::Right, panel.center());
    app.click("AXMenuItem", "Close Panel");
    app.wait_open(&project);
    app.wait_gone("AXButton", "Reveal Terminal 1");
}

#[test]
fn a_panels_row_renames_on_a_double_click_and_closes_on_a_middle_click() {
    let mut app = App::launch("sidebar-row", &[], None, &[], false);
    app.click("AXButton", "Trust and open");
    let project = app.project();
    app.wait_open(&project);
    app.click("AXButton", "Terminal");
    app.wait_element("AXButton", "Focus terminal");
    let beside = app.serve_beside("beside");
    app.trust_folder(&beside.folder);

    let row = app.wait_element("AXButton", "Reveal Terminal 1").center();
    app.press_at(MouseButton::Left, row);
    app.mouse(MousePhase::Down, MouseButton::Left, row, 2);
    app.mouse(MousePhase::Up, MouseButton::Left, row, 2);
    app.wait_active("AXTextField", "Panel title");
    app.wait_open(&project);
    app.text("Server\n");
    let row = app.wait_element("AXButton", "Reveal Server").center();
    app.press_at(MouseButton::Middle, row);
    app.wait_element("AXGroup", "Open a surface");
    app.wait_gone("AXButton", "Reveal Server");
}

#[test]
fn a_folded_workspace_shows_its_panels_as_icons() {
    let mut app = App::launch("sidebar-fold", &[], None, &[], false);
    app.click("AXButton", "Trust and open");
    let project = app.project();
    app.wait_open(&project);
    app.click("AXButton", "Terminal");
    app.wait_element("AXButton", "Focus terminal");
    let beside = app.serve_beside("beside");
    app.trust_folder(&beside.folder);

    // Folding is not choosing it.
    app.click("AXButton", "Collapse workspace");
    app.wait_element("AXGroup", "1 panels");
    app.wait_gone("AXGroup", "Panels of project");
    app.wait_open(&beside.folder);
    app.click("AXButton", "Reveal Terminal 1");
    app.wait_open(&project);
    app.wait_element("AXGroup", "1 panels");
    app.click("AXButton", "Expand workspace");
    app.wait_element("AXGroup", "Panels of project");
}

#[test]
fn the_footer_shares_this_computer_and_a_row_says_that_it_lost_its_runtime() {
    let mut app = App::launch("sidebar-share", &[], None, &[], false);
    app.click("AXButton", "Trust and open");
    let project = app.project();
    app.wait_open(&project);
    let beside = app.serve_beside("beside");
    app.trust_folder(&beside.folder);
    app.wait_kept(&project);

    app.click_row(&project);
    app.wait_open(&project);
    assert!(app.find("AXButton", "Share this workspace").is_none());
    app.picture("footer-off.png");
    app.click("AXButton", "Share this computer");
    app.wait_open(&project);
    app.wait_element("AXWindow", "Share this computer");
    app.key("escape");
    app.wait_gone("AXWindow", "Share this computer");

    let row = App::row(&beside.folder);
    drop(beside.engine);
    app.wait_for("the row to say what it lost", |app| {
        app.find_in(&row, "AXImage", "Reconnecting")
    });
}

#[test]
fn only_the_name_of_the_shown_workspace_renames_it() {
    let mut app = App::launch("sidebar-name", &[], None, &[], false);
    app.click("AXButton", "Trust and open");
    let project = app.project();
    app.wait_open(&project);
    let row = app.wait_element("AXButton", &App::row(&project));
    let (_, middle) = row.center();
    app.press_at(MouseButton::Left, (row.x + 8.0, middle));
    // The list has the keyboard, and nothing is being renamed.
    app.click("AXButton", "Usage");
    app.wait_element("AXWindow", "Usage");
    assert!(app.find("AXTextField", "Workspace name").is_none());
    app.key("escape");
    app.wait_gone("AXWindow", "Usage");
    app.click_row(&project);
    app.wait_active("AXTextField", "Workspace name");
    app.text("Elsewhere\n");
    app.wait_for("the new title", |app| {
        app.window()
            .filter(|window| window.title == "Elsewhere \u{b7} Cate")
    });
}

#[test]
fn a_rows_menu_and_the_palette_act_on_an_open_workspace() {
    let mut app = App::launch("sidebar-menu", &[], None, &[], false);
    app.wait_active("AXButton", "Don't open");
    app.click("AXButton", "Trust and open");
    let project = app.project();
    app.wait_open(&project);
    app.click("AXButton", "Terminal");
    app.wait_element("AXButton", "Focus terminal");
    let beside = app.serve_beside("beside");
    app.trust_folder(&beside.folder);
    app.wait_kept(&project);

    let row = app.wait_element("AXButton", &App::row(&project));
    app.press_at(MouseButton::Right, row.center());
    app.wait_element("AXMenuItem", "Copy Working Directory");
    app.key("escape");
    app.wait_gone("AXMenuItem", "Copy Working Directory");
    app.click_row(&project);
    app.wait_open(&project);
    app.key("cmd-shift-s");
    app.wait_element("AXWindow", "Share this computer");
    app.key("escape");
    app.wait_gone("AXWindow", "Share this computer");

    app.key("cmd-k");
    app.wait_active(
        "AXTextField",
        "Search commands, workspaces, panels and files",
    );
    app.text("Close All Panels");
    app.wait_element("AXStaticText", "Close All Panels");
    app.key("enter");
    app.wait_gone("AXButton", "Reveal Terminal 1");
}
