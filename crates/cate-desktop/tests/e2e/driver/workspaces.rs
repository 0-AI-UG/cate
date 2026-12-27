//! Opening workspaces again, forgetting them, and joining those of others.

use super::{
    App, MouseButton, fs,
    sidebar::{Beside, signal},
};
use cate_protocol::pairing::DirectInvitation;
use std::{ffi::OsStr, net::UdpSocket, os::unix::fs::DirBuilderExt, path::Path, time::Duration};

/// Longer than a pairing waits for an answer.
const PAIRING: Duration = Duration::from_secs(25);

impl App {
    /// Removes the workspace from its row's menu.
    fn close_workspace(&mut self, folder: &Path) {
        let row = self.wait_element("AXButton", &Self::row(folder));
        self.press_at(MouseButton::Right, row.center());
        self.click("AXMenuItem", "Remove Workspace\u{2026}");
        self.click("AXButton", "Remove");
        self.wait_gone("AXButton", &Self::row(folder));
    }

    /// Serves a folder to other computers; the code that joins it.
    fn serve_shared(&self) -> (Beside, String) {
        let invite = self.fixture.root().join("invite");
        fs::DirBuilder::new().mode(0o700).create(&invite).unwrap();
        let direct = [
            OsStr::new("--direct-bind"),
            OsStr::new("127.0.0.1:0"),
            OsStr::new("--direct-invitation-dir"),
            invite.as_os_str(),
        ];
        let shared = self.serve_beside_with("shared", &direct);
        let code = fs::read_to_string(invite.join("invitation.txt")).unwrap();
        (shared, code.trim().to_owned())
    }

    /// Joins with this code from Welcome; the name of the row it gets.
    fn join(&mut self, code: &str) -> String {
        self.click("AXButton", "Join Workspace…");
        self.wait_active("AXTextField", "Pairing code");
        self.text(code);
        self.key("enter");
        self.click("AXButton", "Trust and open");
        self.wait_element("AXGroup", "Open a surface");
        let scope = cate_desktop::parse_direct_invitation(code)
            .unwrap()
            .workspace;
        let id: String = scope[..4]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        format!("Direct workspace {id}")
    }

    /// Leaves the trust question of the project for Welcome.
    pub(super) fn show_welcome(&mut self) {
        self.wait_active("AXButton", "Don't open");
        self.key("enter");
        self.wait_element("AXList", "Open a workspace");
    }
}

#[test]
fn a_closed_workspace_is_recent_until_removed() {
    let mut app = App::launch(
        "workspaces-recent",
        &[("notes.txt", "kept")],
        None,
        &[],
        false,
    );
    app.click("AXButton", "Trust and open");
    let project = app.project();
    app.wait_open(&project);
    app.close_workspace(&project);

    // The list has the keyboard, on what was open last.
    app.wait_active("AXButton", "project");
    app.key("enter");
    app.wait_open(&project);
    app.close_workspace(&project);

    let question = "Remove \"project\" from recents?";
    app.click("AXButton", "Remove project");
    app.wait_element("AXWindow", question);
    app.click("AXButton", "Cancel");
    app.wait_gone("AXWindow", question);
    app.click("AXButton", "Remove project");
    app.wait_element("AXWindow", question);
    app.click("AXButton", "Remove");
    app.wait_gone("AXButton", "project");
    assert_eq!(fs::read(project.join("notes.txt")).unwrap(), b"kept");
}

#[test]
fn an_open_workspace_can_be_removed_from_the_picker_too() {
    let mut app = App::launch("workspaces-remove", &[], None, &[], false);
    app.click("AXButton", "Trust and open");
    let project = app.project();
    app.wait_open(&project);
    let beside = app.serve_beside("beside");
    app.trust_folder(&beside.folder);
    app.wait_kept(&project);

    app.click("AXButton", "Open Workspace…");
    // The last opened comes first.
    app.wait_active("AXButton", "beside");
    app.key("down");
    app.wait_active("AXButton", "project");
    app.click("AXButton", "Remove beside");
    app.click("AXButton", "Remove");
    app.wait_open(&project);
    app.wait_gone("AXButton", &App::row(&beside.folder));
    app.click("AXButton", "Open Workspace…");
    app.wait_active("AXButton", "project");
    assert!(app.find("AXButton", "beside").is_none());
}

#[test]
fn remove_is_beside_its_recent_workspace() {
    let mut app = App::launch("workspaces-beside", &[], None, &[], false);
    app.click("AXButton", "Trust and open");
    let project = app.project();
    app.wait_open(&project);
    app.close_workspace(&project);
    let row = app.wait_element("AXButton", "project");
    let remove = app.wait_element("AXButton", "Remove project");
    let heading = app.wait_element("AXStaticText", "Recent workspaces");
    assert!((row.center().1 - remove.center().1).abs() <= 2.0);
    assert!(row.x + row.width <= remove.x);
    assert!(heading.y + heading.height <= remove.y.min(row.y));
}

#[test]
fn a_joined_workspace_has_its_computers_name_and_keeps_its_own() {
    let mut app = App::launch("workspaces-join", &[], None, &[], false);
    app.show_welcome();
    let (_shared, code) = app.serve_shared();
    let label = app.join(&code);
    // The form went with the picker.
    assert!(app.find("AXTextField", "Pairing code").is_none());
    assert!(app.find("AXList", "Open a workspace").is_none());

    let row = app.wait_element("AXButton", &label);
    // Its name, before the computer it runs on.
    app.press_at(MouseButton::Left, (row.x + 50.0, row.center().1));
    app.wait_active("AXTextField", "Workspace name");
    app.text("Theirs\n");
    app.wait_for("the new title", |app| {
        app.window()
            .filter(|window| window.title == "Theirs \u{b7} Cate")
    });
    app.restart_desktop();
    app.show_welcome();
    // Under its computer's heading in the sidebar.
    let heading = app.wait_element("AXButton", "Remote computer");
    let row = app.wait_element("AXButton", &label);
    assert!(heading.y < row.y);
    // And under its name in the picker.
    app.wait_element("AXStaticText", "Shared with you");
    app.wait_element("AXButton", "Theirs");
    app.click("AXButton", "Remove Theirs");
    app.wait_element(
        "AXWindow",
        "Remove \"Theirs\" from recents and forget its access? \
         Joining again will need a new invite.",
    );
    app.click("AXButton", "Cancel");
}

#[test]
fn a_pairing_code_stays_while_it_is_tried_and_after_it_failed() {
    let mut app = App::launch("workspaces-code", &[], None, &[], false);
    app.show_welcome();
    app.click("AXButton", "Join Workspace…");
    app.wait_active("AXTextField", "Pairing code");
    app.text("nonsense");
    app.key("enter");
    let refused = app.wait_for("why the code was refused", |app| {
        let elements = app.elements();
        elements
            .into_iter()
            .find(|it| it.role == "AXGroup" && it.label.contains("invitation"))
    });
    assert!(refused.enabled);
    // An empty field could not be sent again.
    app.wait_element("AXButton", "Join workspace");

    // Escape folds the field back to its row, which keeps the keyboard.
    app.key("escape");
    app.wait_gone("AXTextField", "Pairing code");
    app.wait_element("AXButton", "Join Workspace…");
    app.wait_element("AXList", "Open a workspace");
    app.click("AXButton", "Join Workspace…");
    app.click("AXButton", "Cancel");
    app.wait_gone("AXTextField", "Pairing code");

    // Nothing answers at these addresses.
    let silent = [(); 2].map(|()| UdpSocket::bind("127.0.0.1:0").unwrap());
    let (key, _) = cate_foundation::SigningKey::generate().unwrap();
    let invitation = DirectInvitation {
        workspace: [7; 32],
        runtime_key: *key.public_key(),
        endpoint: silent[0].local_addr().unwrap(),
        direct: silent[1].local_addr().unwrap(),
        secret: [8; 32],
    };
    let code = invitation.to_code().unwrap();
    app.click("AXButton", "Join Workspace…");
    app.wait_active("AXTextField", "Pairing code");
    app.text(&code);
    app.click("AXButton", "Join workspace");
    app.wait_for("the code to be tried", |app| {
        app.find("AXButton", "Joining")
    });
    // It takes no other code meanwhile: one would offer to join again.
    app.text("x");
    app.key("enter");
    app.wait_element("AXList", "Open a workspace");
    assert!(app.find("AXButton", "Joining").is_some());
    app.wait_within(PAIRING, "the field to take another try", |app| {
        app.find("AXButton", "Join workspace")
            .filter(|button| button.enabled)
    });
    app.wait_element("AXTextField", "Pairing code");
}

#[test]
fn a_joined_workspace_that_is_out_of_reach_opens_once_it_answers_again() {
    let mut app = App::launch("workspaces-away", &[], None, &[], false);
    app.show_welcome();
    let (shared, code) = app.serve_shared();
    let row = app.join(&code);
    signal(&shared.engine, "-STOP");
    app.restart_desktop();
    app.click("AXButton", &row);
    app.wait_element("AXGroup", "Opening workspace");
    app.wait_within(PAIRING, "the offer to try again", |app| {
        app.find("AXButton", "Try again")
    });
    assert!(app.find("AXButton", &row).is_some());
    signal(&shared.engine, "-CONT");
    app.click("AXButton", "Try again");
    app.wait_element("AXGroup", "Open a surface");
}

#[test]
fn closing_the_shown_workspace_with_its_neighbour_shows_the_one_left() {
    let mut app = App::launch("workspaces-select", &[], None, &[], false);
    app.click("AXButton", "Trust and open");
    let project = app.project();
    app.wait_open(&project);
    let second = app.serve_beside("second");
    app.trust_folder(&second.folder);
    let third = app.serve_beside("third");
    app.trust_folder(&third.folder);

    // The shown one and its neighbour; selecting them shows neither.
    let rows = [&second.folder, &third.folder].map(|folder| App::row(folder));
    for row in &rows {
        let at = app.wait_element("AXButton", row).center();
        app.command_click(at);
    }
    app.wait_open(&third.folder);
    let at = app.wait_element("AXButton", &rows[0]).center();
    app.press_at(MouseButton::Right, at);
    app.click("AXMenuItem", "Remove 2 Workspaces\u{2026}");
    app.click("AXButton", "Remove");
    for row in &rows {
        app.wait_gone("AXButton", row);
    }
    app.wait_open(&project);
}

#[test]
#[ignore = "gap: paired-workspace-runtime-folder-name"]
fn a_joined_workspace_is_named_after_its_folder() {
    let mut app = App::launch("workspaces-named", &[], None, &[], false);
    app.show_welcome();
    let (_shared, code) = app.serve_shared();
    app.join(&code);
    app.wait_for("the title with the folder's name", |app| {
        app.window()
            .filter(|window| window.title == "shared \u{b7} Cate")
    });
}
