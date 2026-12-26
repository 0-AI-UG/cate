//! A workspace whose connection breaks, and how it comes back.

use super::{
    App, DriverRequest, MouseButton, TOOL, artifact,
    engines::{self, Engines},
    sidebar::signal,
    start_desktop, start_engine,
};
use cate_foundation::{
    paths::{DataPaths, WorkspacePaths},
    prepare_private_directory,
};
use cate_protocol::VersionInfo;
use cate_transport::{LocalListener, NegotiatedConnection};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

#[test]
fn a_dropped_workspace_cannot_be_used_until_it_is_back_and_says_so_in_one_line() {
    let mut app = App::start("dropped-workspace", &[("notes.txt", "end\n")], None);
    app.edit_notes();
    app.key("cmd-up");
    app.text("kept ");
    app.key("cmd-s");
    app.wait_shown("kept end\n", false);
    let editor = app.wait_element("AXTextArea", "File contents");
    // Beside the card, which lies in the middle.
    let corner = (editor.x + 20.0, editor.y + 10.0);

    app.engine.kill().unwrap();
    app.wait_element("AXGroup", "Reconnecting");
    app.wait_element("AXStaticText", "Last connected just now.");
    // One quiet line, with what helps.
    app.wait_element("AXButton", "Try again");
    app.wait_element("AXButton", "Close Workspace");

    // Neither the keyboard nor the pointer reaches the Editor.
    app.text("lost");
    app.press_at(MouseButton::Left, corner);
    app.text("lost");
    // Long enough for the app to have tried to start the runtime itself.
    let until = Instant::now() + Duration::from_millis(2500);
    while Instant::now() < until {
        let text = app.find("AXTextArea", "File contents").unwrap();
        assert_eq!(text.value, "kept end\n");
        assert!(!text.focused, "the covered Editor has the keyboard");
        std::thread::sleep(Duration::from_millis(20));
    }

    app.engine = start_engine(&mut app.serve);
    app.wait_for("the workspace to be back", |app| {
        app.find("AXGroup", "Reconnecting").is_none().then_some(())
    });
    // The Editor has the keyboard again without a click.
    app.wait_focused("AXTextArea File contents");
    app.text("on ");
    app.wait_shown("kept on end\n", true);
}

/// The main window has what helps; a detached one only says what happens.
#[test]
fn a_detached_window_of_a_dropped_workspace_cannot_be_used_either() {
    let mut app = App::start("dropped-detached", &[("notes.txt", "end\n")], None);
    let main = app.window().unwrap().id;
    app.edit_notes();
    app.key("cmd-up");
    app.detach("Untitled");
    app.click("AXTextArea", "File contents");
    app.key("cmd-up");

    app.engine.kill().unwrap();
    app.wait_element("AXGroup", "Reconnecting");
    app.wait_element("AXStaticText", "Last connected just now.");
    assert!(app.find("AXButton", "Try again").is_none());
    let others = app.driver.elements(main).unwrap();
    assert!(others.iter().any(|element| element.label == "Try again"));
    app.text("lost");
    let until = Instant::now() + Duration::from_millis(500);
    while Instant::now() < until {
        let text = app.find("AXTextArea", "File contents").unwrap();
        assert_eq!(text.value, "end\n");
        std::thread::sleep(Duration::from_millis(20));
    }

    app.engine = start_engine(&mut app.serve);
    app.wait_for("the workspace to be back", |app| {
        app.find("AXGroup", "Reconnecting").is_none().then_some(())
    });
    app.wait_focused("AXTextArea File contents");
    app.text("on ");
    app.wait_shown("on end\n", true);
}

/// Its runtime ran on, so the next launch connects to it again by itself.
#[test]
fn a_launch_connects_again_to_a_listed_workspace_that_runs() {
    let mut app = App::start("launch-connects", &[], None);
    let project = app.project();
    let other = app.fixture.root().join("other");
    fs::create_dir(&other).unwrap();
    let mut serve = Command::new(app.serve.get_program());
    serve
        .env_clear()
        .current_dir(app.fixture.root())
        .args(app.serve.get_args().map(|arg| {
            if arg == project.as_os_str() {
                other.as_os_str()
            } else {
                arg
            }
        }));
    let mut runtime = start_engine(&mut serve);
    app.wait_for("the running folder", |app| {
        app.find_in("Running in background", "AXButton", "Open other")
    });
    app.click("AXButton", "Open other");
    app.click("AXButton", "Trust and open");
    let in_section = |app: &mut App, section: &str| {
        let elements = app.elements();
        let start = elements.iter().position(|e| e.label == section)?;
        elements[start + 1..]
            .iter()
            .take_while(|e| e.depth > elements[start].depth)
            .any(|e| e.label.ends_with("/other"))
            .then_some(())
    };
    app.wait_for("the opened folder", |app| in_section(app, "Workspaces"));

    // The app dies, so it leaves no workspace.
    app.desktop.kill().unwrap();
    app.desktop.wait().unwrap();
    (app.driver, app.desktop) = start_desktop(&app.program, app.fixture.root(), true);
    app.wait_element("AXButton", "Settings");
    app.wait_for("the workspace to be in use again", |app| {
        in_section(app, "Workspaces")
    });
    assert!(in_section(&mut app, "Not connected").is_none());
    runtime.kill().unwrap();
}

/// The device's list with only this workspace in it.
fn listed(workspace: &str) -> String {
    format!(r#"{{"format":3,"history":{{"recent":[{workspace}],"sidebar":[{workspace}]}}}}"#)
}

/// An SSH machine that cannot be reached: the workspace keeps its place and
/// says why. The card is used with the keyboard.
#[test]
fn a_failed_ssh_open_says_why_and_tries_again_from_the_keyboard() {
    let list = listed(r#"{"target":{"kind":"ssh","command":"ssh box"},"folder":"/srv/shop"}"#);
    let mut app = App::start_with(
        "ssh-open-fails",
        &[],
        None,
        &[("local-workspace-history.json", &list)],
    );
    let ssh = app.fixture.root().join("tools/ssh");
    let calls = app.fixture.root().join("ssh-calls");
    let script = format!(
        "#!/bin/sh\necho call >> '{}'\n\
         echo 'ssh: connect to host box port 22: Connection refused' >&2\nexit 255\n",
        calls.display()
    );
    fs::write(&ssh, script).unwrap();
    let asked = || fs::read_to_string(&calls).map_or(0, |calls| calls.lines().count());

    let row = app.wait_for("the listed workspace", |app| {
        let rows = app.elements();
        rows.into_iter()
            .find(|e| e.role == "AXButton" && e.label.contains("/srv/shop"))
    });
    app.press_at(MouseButton::Left, row.center());
    app.wait_element("AXGroup", "Could not start");
    app.wait_element(
        "AXStaticText",
        "Cate did not start: box could not be reached over SSH.",
    );
    let before = asked();
    assert!(before > 0);
    app.key("enter");
    app.wait_for("another try", |_| (asked() > before).then_some(()));
    app.wait_element("AXGroup", "Could not start");
    // The second row closes the workspace, so it leaves the list.
    app.key("2");
    app.wait_for("the workspace to be closed", |app| {
        let gone =
            |e: &super::Element| !e.label.contains("/srv/shop") && e.label != "Could not start";
        app.elements().iter().all(gone).then_some(())
    });
    fs::write(&ssh, TOOL).unwrap();
}

#[test]
fn a_paired_workspace_that_lost_its_pairing_asks_for_a_new_code() {
    let list = listed(&format!(r#"{{"scope":{:?}}}"#, [7u8; 32]));
    let mut app = App::start_with(
        "not-paired",
        &[],
        None,
        &[("local-workspace-history.json", &list)],
    );
    let row = app.wait_for("the paired workspace", |app| {
        let rows = app.elements();
        rows.into_iter()
            .find(|e| e.role == "AXButton" && e.label.contains("0707"))
    });
    app.press_at(MouseButton::Left, row.center());
    app.wait_element("AXGroup", "Not paired");
    app.wait_element("AXStaticText", "Pair again with a new code.");
    app.wait_element("AXButton", "Close Workspace");
    app.click("AXButton", "Pair again\u{2026}");
    app.wait_element("AXTextField", "Pairing code");
}

/// Answers for the runtime of `project` with a newer wire version, until the
/// returned guard goes.
fn newer_runtime(root: &Path) -> tokio::sync::oneshot::Sender<()> {
    let data = DataPaths::new(root).unwrap();
    let paths = WorkspacePaths::new(&root.join("project"), &data).unwrap();
    prepare_private_directory(paths.directory()).unwrap();
    let (guard, gone) = tokio::sync::oneshot::channel::<()>();
    let (ready, is_ready) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let listener = LocalListener::bind(&paths.socket()).unwrap();
            ready.send(()).unwrap();
            let serve = async {
                loop {
                    let stream = listener.accept().await.unwrap();
                    let current = VersionInfo::default();
                    let newer = VersionInfo {
                        product: "99.0.0".into(),
                        compatibility: current.compatibility + 1,
                        ..current
                    };
                    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
                    let _ = NegotiatedConnection::accept(stream, newer, deadline).await;
                }
            };
            tokio::select! {
                () = serve => {}
                _ = gone => {}
            }
        });
    });
    is_ready.recv().unwrap();
    guard
}

/// The card has both versions and the way to an update. Once the versions
/// fit, the workspace opens.
#[test]
fn a_newer_runtime_asks_for_a_cate_update() {
    let mut newer = None;
    let mut real = None;
    let mut app = App::launch_prepared("newer-runtime", &[], None, &[], true, |root, serve| {
        newer = Some(newer_runtime(root));
        let mut standing_by = Command::new("/bin/sh");
        standing_by.args(["-c", "echo '{}'; exec /bin/sleep 600"]);
        real = Some(std::mem::replace(serve, standing_by));
    });
    app.wait_element("AXGroup", "Update Cate");
    app.wait_element("AXStaticText", "project");
    let ours = VersionInfo::default().product;
    app.wait_element("AXStaticText", &format!("{ours} \u{2192} 99.0.0"));
    app.click("AXButton", "Check for updates\u{2026}");
    app.wait_element("AXStaticText", "Update Cate manually");
    app.key("enter");

    drop(newer);
    app.engine.kill().unwrap();
    app.engine = start_engine(real.as_mut().unwrap());
    app.restart_desktop();
    app.wait_workspace();
}

#[test]
fn a_folder_that_is_gone_offers_to_close_it() {
    let list = listed(&format!("{:?}", b"/gone/bakery"));
    let mut app = App::start_with(
        "folder-gone",
        &[],
        None,
        &[("local-workspace-history.json", &list)],
    );
    let row = app.wait_for("the listed workspace", |app| {
        let rows = app.elements();
        rows.into_iter()
            .find(|e| e.role == "AXButton" && e.label.contains("bakery"))
    });
    app.press_at(MouseButton::Left, row.center());
    app.wait_element("AXGroup", "Folder not found");
    // Closing is the first answer here.
    app.key("enter");
    app.wait_for("the workspace to be closed", |app| {
        let gone =
            |e: &super::Element| !e.label.contains("bakery") && e.label != "Folder not found";
        app.elements().iter().all(gone).then_some(())
    });
}

/// The project runs and shows; a folder inside it is listed too. Its card is
/// open when this returns.
fn refused_inner_folder(name: &'static str) -> App {
    let mut app = App::start_prepared(name, None, |root, _| {
        engines::install(root);
        let inner = root.join("project/packages/bakery");
        fs::create_dir_all(&inner).unwrap();
        let list = root.join("device/local-workspace-history.json");
        let path = inner.as_os_str().as_encoded_bytes();
        fs::write(&list, listed(&format!("{path:?}"))).unwrap();
        fs::set_permissions(&list, fs::Permissions::from_mode(0o600)).unwrap();
    });
    open_inner(&mut app);
    app.wait_element("AXGroup", "project is open");
    app.wait_element(
        "AXStaticText",
        "This folder is inside project. Only one of them can be open at a time.",
    );
    app
}

fn open_inner(app: &mut App) {
    let row = app.wait_for("the listed folder", |app| {
        let rows = app.elements();
        rows.into_iter()
            .find(|e| e.role == "AXButton" && e.label.ends_with("/bakery"))
    });
    app.press_at(MouseButton::Left, row.center());
}

#[test]
fn a_folder_inside_a_running_workspace_opens_that_one_or_stops_it() {
    let mut app = refused_inner_folder("overlap-stop");
    app.wait_element("AXButton", "Close Workspace");
    app.click("AXButton", "Open project");
    app.wait_workspace();

    open_inner(&mut app);
    app.wait_element("AXButton", "Close project and open this");
    // The first answer; nothing works there, so nothing is asked.
    app.key("enter");
    app.click("AXButton", "Trust and open");
    app.wait_workspace();

    // The other way round there is no running workspace to open instead.
    let row = app.wait_for("the project's row", |app| {
        let rows = app.elements();
        rows.into_iter()
            .find(|e| e.role == "AXButton" && e.label.ends_with("/project"))
    });
    app.press_at(MouseButton::Left, row.center());
    app.click("AXButton", "Open Workspace");
    app.wait_element("AXGroup", "bakery is open");
    app.wait_element(
        "AXStaticText",
        "This folder contains bakery. Only one of them can be open at a time.",
    );
    app.wait_element("AXButton", "Close bakery and open this");
    assert!(app.find("AXButton", "Open bakery").is_none());
}

#[test]
fn a_refused_folder_opens_by_itself_once_the_other_one_ended() {
    let mut app = refused_inner_folder("overlap-waits");
    app.engine.kill().unwrap();
    // It is tried again every 20 seconds.
    wait_long(&mut app, "the folder to open", |app| {
        app.find("AXButton", "Trust and open").is_some()
    });
}

fn wait_long(app: &mut App, what: &str, mut ready: impl FnMut(&mut App) -> bool) {
    let started = Instant::now();
    while !ready(app) {
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "timed out waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// The workspace runs with the older engine, which is installed too.
fn older_runtime(root: &Path, serve: &mut Command) -> Engines {
    let older = artifact("CATE_E2E_OLDER_ENGINE");
    let mut command = Command::new(&older);
    command.env_clear().current_dir(root).args(serve.get_args());
    *serve = command;
    let engines = Engines::new(root);
    engines.install(&older, |release| {
        release.build = OLDER_BUILD.into();
        release.version = "0.0.0".into();
    });
    engines
}

const OLDER_BUILD: &str = "cate-test-update-source";

/// An older runtime works on; an update would end its program, so it waits for
/// an answer. Then the card stays until the new runtime has the workspace.
#[test]
fn a_busy_older_runtime_is_updated_after_a_question() {
    let mut installed = None;
    let mut app = App::start_prepared("older-runtime", None, |root, serve| {
        installed = Some(older_runtime(root, serve));
    });
    app.click("AXButton", "Terminal");
    app.wait_element("AXButton", "Focus terminal");
    app.click("AXButton", "Focus terminal");
    let started = app.fixture.root().join("home/started");
    app.wait_for("the program to run", |app| {
        app.text(": > \"$HOME/started\"; exec sleep 600\n");
        std::thread::sleep(Duration::from_millis(300));
        started.exists().then_some(())
    });
    // The app comes back with a newer engine.
    app.desktop.kill().unwrap();
    app.desktop.wait().unwrap();
    let engines = installed.unwrap();
    engines.install(&artifact("CATE_E2E_ENGINE"), |_| {});
    (app.driver, app.desktop) = start_desktop(&app.program, app.fixture.root(), true);
    app.wait_element("AXGroup", "Update Cate");
    let ours = VersionInfo::default().product;
    app.wait_element("AXStaticText", &format!("0.0.0 \u{2192} {ours}"));
    app.wait_element(
        "AXStaticText",
        "This stops the workspace\u{2019}s terminals and running agents for everyone.",
    );
    // It ends work, so Enter alone does nothing.
    app.key("enter");
    std::thread::sleep(Duration::from_millis(300));
    app.wait_element("AXGroup", "Update Cate");
    app.key("down");
    app.key("enter");
    app.wait_for("the update", |app| {
        let elements = app.elements();
        let shown = |label| {
            elements
                .iter()
                .any(|e| e.role == "AXGroup" && e.label == label)
        };
        (shown("Updating the workspace") || shown("Reopening the workspace")).then_some(())
    });
    // Checking the new engine reads all of it, slowly in a test build.
    wait_long(&mut app, "the workspace on the new engine", |app| {
        let elements = app.elements();
        !elements.iter().any(|e| e.label.ends_with(" the workspace"))
            && elements.iter().any(|e| e.label == "Focus terminal")
    });
}

/// Like Electron: Enter in the password field answers `ssh`.
#[test]
fn enter_sends_the_ssh_password() {
    let list = listed(r#"{"target":{"kind":"ssh","command":"ssh box"},"folder":"/srv/shop"}"#);
    let mut app = App::start_with(
        "ssh-password",
        &[],
        None,
        &[("local-workspace-history.json", &list)],
    );
    let root = app.fixture.root().to_owned();
    let ssh = root.join("tools/ssh");
    let script = format!(
        "#!/bin/sh\n\"$SSH_ASKPASS\" \"dev@box's password:\" > '{0}/answer' && \
         mv '{0}/answer' '{0}/password'\nexit 255\n",
        root.display()
    );
    fs::write(&ssh, script).unwrap();
    let row = app.wait_for("the listed workspace", |app| {
        let rows = app.elements();
        rows.into_iter()
            .find(|e| e.role == "AXButton" && e.label.contains("/srv/shop"))
    });
    app.press_at(MouseButton::Left, row.center());
    app.wait_focused("AXTextField SSH response");
    app.text("hunter two");
    app.key("enter");
    let password = app.wait_for("the password at ssh", |_| {
        fs::read_to_string(root.join("password")).ok()
    });
    assert_eq!(password.trim_end_matches('\n'), "hunter two");
    app.wait_gone("AXGroup", "SSH Authentication");
}

/// The runtime stands still, not the canvas; the terminal answers afterwards.
#[test]
fn the_canvas_pans_while_its_runtime_cannot_answer() {
    let mut app = App::start("runtime-stands-still", &[], None);
    app.click("AXButton", "Canvas");
    app.click("AXButton", "Add Terminal");
    app.wait_element("AXButton", "Focus terminal");
    app.click("AXButton", "Focus terminal");
    let pid = rustix::process::Pid::from_raw(app.engine.id() as i32).unwrap();
    let signal = |signal| rustix::process::kill_process(pid, signal).unwrap();
    let before = app.wait_element("AXButton", "Focus terminal");
    let window = app.window().unwrap().id;
    signal(rustix::process::Signal::STOP);
    // The free canvas, left below the toolbar.
    app.driver
        .send(&DriverRequest::Scroll {
            window,
            x: 330.0,
            y: 640.0,
            dx: 0,
            dy: -40,
        })
        .unwrap();
    app.wait_for("the canvas to pan by 40 points", |app| {
        app.find("AXButton", "Focus terminal")
            .filter(|terminal| (before.y - terminal.y - 40.0).abs() < 1.0)
    });
    let answered = app.fixture.root().join("home/answered");
    app.text(": > \"$HOME/answered\"\n");
    std::thread::sleep(Duration::from_millis(300));
    assert!(!answered.exists());
    signal(rustix::process::Signal::CONT);
    app.wait_for("the terminal to answer", |_| {
        answered.exists().then_some(())
    });
}

/// The newest engine cannot serve; the one before it takes over when asked.
#[test]
fn try_again_starts_the_previous_engine() {
    let mut installed = None;
    let prepare = |root: &Path, serve: &mut Command| {
        let engines = installed.insert(older_runtime(root, serve));
        let failing = root.join("failing-engine");
        let script = format!(
            "#!/bin/sh\ncase \"$1\" in\nversion) exec '{}' \"$@\" ;;\n\
             serve) echo serve >> '{}/failed-serves' ;;\nesac\nexit 78\n",
            artifact("CATE_E2E_ENGINE").display(),
            root.display()
        );
        fs::write(&failing, script).unwrap();
        fs::set_permissions(&failing, fs::Permissions::from_mode(0o700)).unwrap();
        engines.install(&failing, |_| {});
    };
    // Nothing runs, so the update starts by itself.
    let mut app = App::launch_prepared("previous-engine", &[], None, &[], true, prepare);
    let failed = app.fixture.root().join("failed-serves");
    app.wait_for("the newest engine to fail", |_| {
        failed.exists().then_some(())
    });
    // It has ten seconds to answer.
    wait_long(&mut app, "the failed update", |app| {
        app.find("AXGroup", "Could not start").is_some()
    });
    assert!(app.find("AXButton", "OK").is_none(), "a dialog on the card");
    app.click("AXButton", "Try again");
    app.wait_gone("AXGroup", "Could not start");
    app.wait_element("AXButton", "Terminal");
    assert_eq!(fs::read_to_string(failed).unwrap(), "serve\n");
    assert_eq!(installed.unwrap().current(), OLDER_BUILD);
}

/// Connected already, so there is nothing to connect to: no card, its name.
#[test]
fn a_connected_workspace_that_loads_shows_its_name() {
    let mut app = App::launch("loading", &[], None, &[], false);
    app.wait_active("AXButton", "Don't open");
    signal(&app.engine, "-STOP");
    app.click("AXButton", "Trust and open");
    app.wait_element("AXStaticText", "Opening project");
    assert!(app.find("AXGroup", "Opening workspace").is_none());
    signal(&app.engine, "-CONT");
    app.wait_workspace();
}
