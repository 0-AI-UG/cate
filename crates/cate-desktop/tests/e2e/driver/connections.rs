//! A workspace whose connection breaks, and how it comes back.

use super::{
    App, DriverRequest, MouseButton, TOOL, artifact, computer_list,
    engines::{self, Engines},
    sidebar::signal,
    start_desktop, start_engine,
};
use cate_foundation::{prepare_machine_socket, prepare_private_directory};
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
    app.detach("notes.txt");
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

/// Its engine ran on, so the next launch connects to it again by itself.
#[test]
fn a_launch_connects_again_to_a_listed_workspace_that_runs() {
    let mut app = App::launch_prepared("launch-connects", &[], None, &[], true, |root, _| {
        let root = root.canonicalize().unwrap();
        fs::create_dir(root.join("other")).unwrap();
        let other = root.join("other");
        fs::write(root.join("listed-folders"), other.to_str().unwrap()).unwrap();
    });
    let row = app.wait_for("the other workspace", |app| {
        let rows = app.elements();
        rows.into_iter()
            .find(|e| e.role == "AXButton" && e.label.ends_with("/other"))
    });
    app.press_at(MouseButton::Left, row.center());
    app.click("AXButton", "Trust and open");
    app.click("AXButton", "Terminal");
    app.run_program();

    // The app dies, so it leaves no workspace.
    app.desktop.kill().unwrap();
    app.desktop.wait().unwrap();
    (app.driver, app.desktop) = start_desktop(&app.program, app.fixture.root(), true);
    app.wait_element("AXButton", "Settings");
    // Only a connected workspace lists what is in it.
    app.wait_element("AXButton", "Reveal sleep");
}

/// An SSH machine that cannot be reached: the workspace keeps its place and
/// says why. The card is used with the keyboard.
#[test]
fn a_failed_ssh_open_says_why_and_tries_again_from_the_keyboard() {
    let list = computer_list(r#"{"kind":"ssh","command":"ssh box"}"#, "/srv/shop");
    let mut app = App::start_with("ssh-open-fails", &[], None, &[("computers.json", &list)]);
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
    // A listed workspace stays: its card offers nothing that closes it.
    assert!(app.find("AXButton", "Close Workspace").is_none());
    let rows = app.elements();
    assert!(rows.iter().any(|e| e.label.contains("/srv/shop")));
    fs::write(&ssh, TOOL).unwrap();
}

#[test]
fn a_paired_workspace_that_lost_its_pairing_asks_for_a_new_code() {
    let paired = format!(
        r#"{{"kind":"paired","scope":{:?},"runtime_key":{:?},"direct":"127.0.0.1:1234"}}"#,
        [7u8; 32],
        vec![1u8; 44]
    );
    let list = computer_list(&paired, "/srv/theirs");
    let mut app = App::start_with("not-paired", &[], None, &[("computers.json", &list)]);
    let row = app.wait_for("the paired workspace", |app| {
        let rows = app.elements();
        rows.into_iter()
            .find(|e| e.role == "AXButton" && e.label.contains("0707"))
    });
    app.press_at(MouseButton::Left, row.center());
    app.wait_element("AXGroup", "Not paired");
    app.wait_element("AXStaticText", "Pair again with a new code.");
    app.click("AXButton", "Pair again\u{2026}");
    app.wait_element("AXTextField", "Pairing code");
}

/// Answers for the engine of this computer with a newer wire version, until
/// the returned guard goes.
fn newer_runtime(root: &Path) -> tokio::sync::oneshot::Sender<()> {
    let socket = prepare_machine_socket(root).unwrap();
    prepare_private_directory(socket.parent().unwrap()).unwrap();
    let (guard, gone) = tokio::sync::oneshot::channel::<()>();
    let (ready, is_ready) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let listener = LocalListener::bind(&socket).unwrap();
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
fn a_folder_that_is_gone_offers_to_remove_it() {
    let mut app = App::start("folder-gone", &[], None);
    // Listed on the computer, then moved away.
    let gone = app.fixture.root().join("bakery");
    fs::create_dir(&gone).unwrap();
    app.list_folder(&gone);
    fs::remove_dir(&gone).unwrap();
    let row = app.wait_for("the listed workspace", |app| {
        let rows = app.elements();
        rows.into_iter()
            .find(|e| e.role == "AXButton" && e.label.contains("bakery"))
    });
    app.press_at(MouseButton::Left, row.center());
    app.wait_element("AXGroup", "Folder not found");
    // A listed workspace is left only by removing it, which asks first.
    assert!(app.find("AXButton", "Close Workspace").is_none());
    app.click("AXButton", "Remove Workspace\u{2026}");
    app.click("AXButton", "Cancel");
    app.wait_gone("AXButton", "Cancel");
    assert!(listed_row(&mut app, "/bakery"));
    app.click("AXButton", "Remove Workspace\u{2026}");
    app.click("AXButton", "Remove");
    app.wait_gone("AXGroup", "Folder not found");
    app.wait_for("the workspace to leave the list", |app| {
        (!listed_row(app, "/bakery")).then_some(())
    });
}

/// Whether the sidebar lists a workspace whose folder ends in `folder`.
fn listed_row(app: &mut App, folder: &str) -> bool {
    let rows = app.elements();
    rows.iter()
        .any(|e| e.role == "AXButton" && e.label.ends_with(folder))
}

/// The project runs and shows; a folder inside it is listed too. Its card is
/// open when this returns.
fn refused_inner_folder(name: &'static str) -> App {
    let mut app = App::start_prepared(name, None, |root, _| {
        engines::install(root);
        let inner = root.join("project/packages/bakery");
        fs::create_dir_all(&inner).unwrap();
        let inner = inner.canonicalize().unwrap();
        fs::write(root.join("listed-folders"), inner.to_str().unwrap()).unwrap();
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
    app.wait_element("AXButton", "Remove Workspace\u{2026}");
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
    app.wait_element("AXGroup", "bakery is open");
    app.wait_element(
        "AXStaticText",
        "This folder contains bakery. Only one of them can be open at a time.",
    );
    app.wait_element("AXButton", "Close bakery and open this");
    assert!(app.find("AXButton", "Open bakery").is_none());

    // Removing a workspace takes it off the list and leaves its files.
    let kept = app.fixture.root().join("project/kept.txt");
    fs::write(&kept, "mine").unwrap();
    assert!(app.find("AXButton", "Close Workspace").is_none());
    app.click("AXButton", "Remove Workspace\u{2026}");
    app.click("AXButton", "Remove");
    app.wait_for("the workspace to leave the list", |app| {
        (!listed_row(app, "/project")).then_some(())
    });
    assert_eq!(fs::read_to_string(&kept).unwrap(), "mine");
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
        app.text(": > \"$HOME/started\"; sleep 600\n");
        std::thread::sleep(Duration::from_millis(300));
        started.exists().then_some(())
    });
    // A computer kept awake goes on with its program once the app is gone.
    app.key("alt-cmd-k");
    app.wait_awake();
    // The app comes back with a newer engine.
    app.desktop.kill().unwrap();
    app.desktop.wait().unwrap();
    let engines = installed.unwrap();
    engines.install(&artifact("CATE_E2E_ENGINE"), |_| {});
    (app.driver, app.desktop) = start_desktop(&app.program, app.fixture.root(), true);
    app.wait_for("the update card", update_card);
    let ours = VersionInfo::default().product;
    app.wait_element("AXStaticText", &format!("0.0.0 \u{2192} {ours}"));
    app.wait_element(
        "AXStaticText",
        "This stops the terminals and running agents of every workspace on it, for everyone.",
    );
    app.wait_element("AXStaticText", "project: sleep");
    // It ends work, so Enter alone does nothing.
    app.key("enter");
    std::thread::sleep(Duration::from_millis(300));
    app.wait_for("the update card", update_card);
    app.key("down");
    app.key("enter");
    app.wait_for("the update", |app| {
        let elements = app.elements();
        let shown = |label| {
            elements
                .iter()
                .any(|e| e.role == "AXGroup" && e.label == label)
        };
        (shown("Updating Cate") || shown("Restarting Cate there")).then_some(())
    });
    // Checking the new engine reads all of it, slowly in a test build.
    wait_long(&mut app, "the workspace on the new engine", |app| {
        let elements = app.elements();
        !(elements.iter().any(|e| e.label.contains("Cate")))
            && elements.iter().any(|e| e.label == "Focus terminal")
    });
}

/// Nothing runs in the older runtime, so nobody is asked: the app replaces it
/// and the workspace comes back on its own.
#[test]
fn an_idle_older_runtime_is_replaced_without_a_question() {
    let mut app =
        App::launch_prepared("idle-older-runtime", &[], None, &[], true, |root, serve| {
            older_runtime(root, serve).install(&artifact("CATE_E2E_ENGINE"), |_| {});
        });
    let root = app.fixture.root().to_owned();
    let older = artifact("CATE_E2E_OLDER_ENGINE");
    wait_long(&mut app, "the older runtime to be gone", |_| {
        let ps = Command::new("/bin/ps")
            .args(["-axo", "command"])
            .output()
            .unwrap();
        let ps = String::from_utf8_lossy(&ps.stdout);
        let served = format!("{} serve --data-root {}", older.display(), root.display());
        !ps.contains(&served)
    });
    app.wait_element("AXButton", "Terminal");
    assert!(update_card(&mut app).is_none());
    app.click("AXButton", "Terminal");
    app.wait_element("AXButton", "Focus terminal");
}

/// The card that asks before the computer's Cate is updated; its title names
/// the computer.
fn update_card(app: &mut App) -> Option<()> {
    let mut elements = app.elements().into_iter();
    elements
        .any(|e| e.role == "AXGroup" && e.label.starts_with("Update Cate on "))
        .then_some(())
}

/// Like Electron: Enter in the password field answers `ssh`.
#[test]
fn enter_sends_the_ssh_password() {
    let list = computer_list(r#"{"kind":"ssh","command":"ssh box"}"#, "/srv/shop");
    let mut app = App::start_with("ssh-password", &[], None, &[("computers.json", &list)]);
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

#[test]
fn a_forgotten_computer_leaves_the_sidebar_after_a_question() {
    let list = computer_list(r#"{"kind":"ssh","command":"ssh box"}"#, "/srv/shop");
    let mut app = App::start_with("forget-computer", &[], None, &[("computers.json", &list)]);
    let question = "Forget box?";
    let forget = |app: &mut App| {
        let heading = app.wait_element("AXButton", "box");
        app.press_at(MouseButton::Right, heading.center());
        app.click("AXMenuItem", "Forget\u{2026}");
        app.wait_element("AXWindow", question);
    };
    forget(&mut app);
    app.click("AXButton", "Cancel");
    app.wait_gone("AXWindow", question);
    app.wait_element("AXButton", "box");
    forget(&mut app);
    app.click("AXButton", "Forget");
    app.wait_for("its workspaces to go", |app| {
        app.elements()
            .iter()
            .all(|e| !e.label.contains("/srv/shop") && e.label != "box")
            .then_some(())
    });
    app.restart_desktop();
    app.wait_element("AXButton", "Settings");
    assert!(app.find("AXButton", "box").is_none());
}
