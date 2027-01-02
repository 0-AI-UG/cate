//! Scenarios in the real app through its in-process driver. They run while
//! someone else uses the Mac; the driver module names what they cannot prove.

mod agent_setup;
mod areas;
mod availability;
mod branches;
mod browser_focus;
mod busy_titles;
mod canvas;
mod closing;
mod connect;
mod connections;
mod context_lines;
mod detached;
mod drawn_again;
mod editor;
mod editor_conflicts;
mod editor_questions;
mod engines;
mod file_colors;
mod file_comment;
mod file_copy;
mod file_find;
mod file_search;
mod file_switch;
mod files;
mod files_many;
mod files_open;
mod hover;
mod hover_cards;
mod inputs;
mod layouts;
mod markdown;
mod menu_parts;
mod menus;
mod outside;
mod overlays;
mod pages;
mod panel_commands;
mod pdfs;
mod public;
mod questions;
mod relations;
mod repository;
mod review;
mod saving;
mod scale;
mod settings;
mod settings_pages;
mod shortcuts;
mod sidebar;
mod signed;
mod skills;
mod terminal_ends;
mod terminal_fit;
mod terminal_held;
mod terminal_many;
mod terminal_program;
mod terminal_selection;
mod terminal_web_links;
mod text_menu;
mod toolbar;
mod usage;
mod wallpaper;
mod windows;
mod workspaces;
mod worktree_menu;
mod worktrees;
mod zoom;

use super::artifact;
use cate_client::{DocumentConnectionState, TrustState};
use cate_desktop::e2e_channel::driver::{
    DriverClient, DriverListener, DriverRequest, DriverWindow, Element, MouseButton, MousePhase,
};
use cate_desktop::{LocalDocumentSession, LocalReconnectSession};
use cate_foundation::paths::{DataPaths, WorkspacePaths};
use cate_model::{Batch, ClientId, Document, Operation};
use cate_protocol::ClientDeclaration;
use cate_test_support::{FixtureProcess, TestRun};
use cate_transport::LocalAddress;
use std::{
    fs, io,
    os::unix::{fs::DirBuilderExt, fs::PermissionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

const PATIENCE: Duration = Duration::from_secs(10);

/// The app, its engine and the fixture folder, stopped in that order.
struct App {
    name: &'static str,
    driver: DriverClient,
    desktop: Child,
    engine: FixtureProcess,
    serve: Command,
    trusted: bool,
    /// The desktop to run: with a page host only from its app bundle.
    program: PathBuf,
    /// Requests to the rest of the Mac that no test step expected yet.
    outside: Vec<String>,
    fixture: TestRun,
}

/// Stands in for programs that would reach the person's other apps.
const TOOL: &str = "#!/bin/sh\necho \"${0##*/} $*\" >> \"${0%/*}/../tools.log\"\n";

impl App {
    /// Opens a trusted workspace holding `files`. Its terminals run `script`
    /// with `/bin/sh -c`, or an interactive shell without one.
    fn start(name: &'static str, files: &[(&str, &str)], script: Option<&str>) -> Self {
        Self::start_with(name, files, script, &[])
    }

    /// Also starts with these files of the device, such as saved settings.
    fn start_with(
        name: &'static str,
        files: &[(&str, &str)],
        script: Option<&str>,
        device: &[(&str, &str)],
    ) -> Self {
        let mut app = Self::launch(name, files, script, device, true);
        app.wait_workspace();
        app
    }

    /// Lets `prepare` change the fixture folder and the engine's command, or
    /// replace it with another program that says when it is ready.
    fn start_prepared(
        name: &'static str,
        script: Option<&str>,
        prepare: impl FnOnce(&Path, &mut Command),
    ) -> Self {
        let mut app = Self::launch_prepared(name, &[], script, &[], true, prepare);
        app.wait_workspace();
        app
    }

    fn wait_workspace(&mut self) {
        self.wait_for("the workspace window", |app| {
            app.find("AXGroup", "Open a surface")
        });
    }

    /// Starts the app with the workspace. Without `trusted` it asks first.
    fn launch(
        name: &'static str,
        files: &[(&str, &str)],
        script: Option<&str>,
        device: &[(&str, &str)],
        trusted: bool,
    ) -> Self {
        Self::launch_prepared(name, files, script, device, trusted, |_, _| ())
    }

    fn launch_prepared(
        name: &'static str,
        files: &[(&str, &str)],
        script: Option<&str>,
        device: &[(&str, &str)],
        trusted: bool,
        prepare: impl FnOnce(&Path, &mut Command),
    ) -> Self {
        let program = PathBuf::from(env!("CARGO_BIN_EXE_cate-desktop-e2e"));
        Self::launch_program(program, name, files, script, device, trusted, prepare)
    }

    fn launch_program(
        program: PathBuf,
        name: &'static str,
        files: &[(&str, &str)],
        script: Option<&str>,
        device: &[(&str, &str)],
        trusted: bool,
        prepare: impl FnOnce(&Path, &mut Command),
    ) -> Self {
        // Unix socket names need a short root, and the app compares real paths.
        let base = Path::new("/tmp").canonicalize().unwrap();
        let fixture = TestRun::new_in(&base).unwrap();
        let root = fixture.root();
        for folder in ["project", "home", "engines", "device", "bin", "tools"] {
            fs::DirBuilder::new()
                .mode(0o700)
                .create(root.join(folder))
                .unwrap();
        }
        for tool in ["open", "pbcopy", "pbpaste", "osascript", "ssh"] {
            let path = root.join("tools").join(tool);
            fs::write(&path, TOOL).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let project = root.join("project");
        for (file, contents) in files {
            fs::write(project.join(file), contents).unwrap();
        }
        git(&project, &["init", "--quiet", "--template=", "-b", "main"]);
        git(&project, &["add", "--all"]);
        git(
            &project,
            &["commit", "--quiet", "--allow-empty", "-m", "Fixture"],
        );
        // A fresh device shows the first-run tour over every window.
        let tour_done = r#"{"whatsNewSeenVersion":"","onboardingCompleted":true}"#;
        for (file, contents) in device.iter().chain(&[("ui-state.json", tour_done)]) {
            let path = root.join("device").join(file);
            fs::write(&path, contents).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        }
        let (key, _) = cate_foundation::SigningKey::generate().unwrap();
        fs::write(root.join("engine-release.spki"), key.public_key()).unwrap();

        let mut serve = Command::new(artifact("CATE_E2E_ENGINE"));
        // The computer's one daemon; the app puts the project on its list.
        serve
            .env_clear()
            .current_dir(root)
            .arg("serve")
            .arg("--data-root")
            .arg(root)
            .args(["--shell", "/bin/sh", "--shell-home"])
            .arg(root.join("home"))
            .arg(format!(
                "--shell-env=PATH={0}/tools:/usr/bin:/bin:{0}/bin",
                root.display()
            ));
        if let Some(script) = script {
            serve.args(["--shell-arg=-c", &format!("--shell-arg={script}")]);
        }
        prepare(root, &mut serve);
        let engine = start_engine(&mut serve);
        // Folders the scenario wants listed before the app starts.
        if let Ok(folders) = fs::read_to_string(root.join("listed-folders")) {
            for folder in folders.lines() {
                list_folder(root, Path::new(folder));
            }
        }

        let (driver, desktop) = start_desktop(&program, root, trusted);
        Self {
            name,
            driver,
            desktop,
            engine,
            serve,
            trusted,
            program,
            outside: Vec::new(),
            fixture,
        }
    }

    /// Reads what the app and its programs asked of the rest of the Mac.
    fn read_outside(&mut self) -> io::Result<()> {
        self.outside.extend(self.driver.outside()?);
        let log = self.fixture.root().join("tools.log");
        let read = log.with_extension("read");
        if log.exists() {
            fs::rename(&log, &read)?;
            let lines = fs::read_to_string(&read)?;
            self.outside.extend(lines.lines().map(str::to_owned));
        }
        Ok(())
    }

    /// Waits for this request to the rest of the Mac, such as `open <url>`,
    /// `reveal <path>` or `minimize`. One that no step expects fails the test.
    fn expect_outside(&mut self, request: &str) {
        self.wait_for(&format!("the request {request:?}"), |app| {
            app.read_outside().unwrap();
            let at = app.outside.iter().position(|seen| seen == request)?;
            Some(app.outside.remove(at))
        });
    }

    /// Waits for this panel, `open panel <button>` or `save panel <name>`, and
    /// picks these paths. None is Cancel.
    fn answer_panel(&mut self, panel: &str, paths: &[&Path]) {
        self.expect_outside(panel);
        let paths = paths.iter().map(|path| path.to_str().unwrap().to_owned());
        self.driver
            .send(&DriverRequest::AnswerPanel(paths.collect()))
            .unwrap();
    }

    /// Kills the engine and starts it again, as after a crash.
    fn restart_engine(&mut self) {
        self.engine.kill().unwrap();
        self.engine = start_engine(&mut self.serve);
    }

    /// Quits the app and starts it again on the same device.
    fn restart_desktop(&mut self) {
        // What it asked for goes with it.
        self.read_outside().unwrap();
        // Closing the input asks the app to quit.
        drop(self.desktop.stdin.take());
        self.wait_for("the desktop to quit", |app| {
            app.desktop.try_wait().unwrap().map(drop)
        });
        (self.driver, self.desktop) =
            start_desktop(&self.program, self.fixture.root(), self.trusted);
        self.wait_element("AXButton", "Settings");
    }

    fn project(&self) -> PathBuf {
        self.fixture.root().join("project")
    }

    /// Where the computer's daemon serves the project.
    fn address(&self) -> LocalAddress {
        project_address(self.fixture.root())
    }

    /// An engine command for a runtime of one folder alone, beside the daemon.
    fn folder_runtime(&self, folder: &Path) -> Command {
        let mut serve = Command::new(self.serve.get_program());
        serve.env_clear().current_dir(self.fixture.root());
        for argument in self.serve.get_args() {
            serve.arg(argument);
            if argument == "serve" {
                serve.arg(folder);
            }
        }
        serve
    }

    /// Puts `folder` on the daemon's list.
    fn list_folder(&self, folder: &Path) {
        list_folder(self.fixture.root(), folder);
    }

    /// Lets another client of the workspace do this.
    fn as_client<T>(&self, run: impl AsyncFnOnce(&mut LocalReconnectSession) -> T) -> T {
        as_client_of(self.fixture.root(), run)
    }

    /// The document of the workspace as the runtime holds it.
    fn document(&self) -> Document {
        self.as_client(async |client| confirmed(client).clone())
    }

    /// Lets another client change the document.
    fn edit_document(&self, operations: Vec<Operation>) {
        self.as_client(async |client| {
            let discard = Default::default();
            client
                .submit(Batch {
                    operations,
                    discard,
                })
                .unwrap();
            while client.session().core().projection().unwrap().visible() != confirmed(client) {
                client.step().await.unwrap();
            }
        });
    }

    fn window(&mut self) -> Option<DriverWindow> {
        let windows = self.driver.windows().unwrap();
        assert!(
            windows.iter().all(|window| !window.app_really_active),
            "macOS made the app under test active"
        );
        windows.into_iter().find(|window| window.key)
    }

    fn elements(&mut self) -> Vec<Element> {
        self.window().map_or_else(Vec::new, |window| {
            self.driver.elements(window.id).unwrap_or_default()
        })
    }

    /// The one element with this role and name.
    fn find(&mut self, role: &str, label: &str) -> Option<Element> {
        unique(&self.elements(), role, label)
    }

    /// The one element with this role and name inside the element named `scope`.
    fn find_in(&mut self, scope: &str, role: &str, label: &str) -> Option<Element> {
        let elements = self.elements();
        let start = elements.iter().position(|element| element.label == scope)?;
        let depth = elements[start].depth;
        let inside = elements[start + 1..]
            .iter()
            .take_while(|element| element.depth > depth)
            .cloned()
            .collect::<Vec<_>>();
        unique(&inside, role, label)
    }

    /// Polls until `ready` answers, or fails the test with what was expected.
    #[track_caller]
    fn wait_for<T>(&mut self, what: &str, ready: impl FnMut(&mut Self) -> Option<T>) -> T {
        self.wait_within(PATIENCE, what, ready)
    }

    #[track_caller]
    fn wait_within<T>(
        &mut self,
        patience: Duration,
        what: &str,
        mut ready: impl FnMut(&mut Self) -> Option<T>,
    ) -> T {
        let deadline = Instant::now() + patience;
        loop {
            if let Some(value) = ready(self) {
                return value;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[track_caller]
    /// A new Files panel shows its draft, which has the keyboard. It arrives
    /// after the panel.
    fn wait_draft(&mut self) {
        self.wait_for("a new draft to take the keyboard", |app| {
            let mut elements = app.elements().into_iter();
            elements
                .find(|one| one.label == "File contents" && one.focused)
                .map(drop)
        });
    }

    fn wait_element(&mut self, role: &str, label: &str) -> Element {
        self.wait_for(&format!("an enabled {role} named {label}"), |app| {
            app.find(role, label).filter(|element| element.enabled)
        })
    }

    fn mouse(&mut self, phase: MousePhase, button: MouseButton, at: (f64, f64), clicks: isize) {
        self.mouse_with("", phase, button, at, clicks);
    }

    /// With these keys held, such as `cmd` or `alt-shift`.
    fn mouse_with(
        &mut self,
        held: &str,
        phase: MousePhase,
        button: MouseButton,
        (x, y): (f64, f64),
        clicks: isize,
    ) {
        let window = self.window().expect("a key window for the pointer").id;
        self.driver
            .send(&DriverRequest::Mouse {
                window,
                phase,
                button,
                x,
                y,
                clicks,
                held: held.into(),
            })
            .unwrap();
    }

    /// One click with these keys held.
    fn click_with(&mut self, held: &str, button: MouseButton, at: (f64, f64)) {
        self.mouse_with(held, MousePhase::Move, button, at, 0);
        self.mouse_with(held, MousePhase::Down, button, at, 1);
        self.mouse_with(held, MousePhase::Up, button, at, 1);
    }

    fn command_click(&mut self, at: (f64, f64)) {
        self.click_with("cmd", MouseButton::Left, at);
    }

    fn press_at(&mut self, button: MouseButton, at: (f64, f64)) {
        self.click_with("", button, at);
    }

    /// Opens `notes.txt` in a Files panel with the keyboard in its Editor.
    fn edit_notes(&mut self) {
        self.click("AXButton", "Files");
        self.wait_element("AXButton", "Save As\u{2026}");
        self.click("AXButton", "notes.txt");
        self.click("AXTextArea", "File contents");
        self.wait_for("the Editor to take the keyboard focus", |app| {
            app.find("AXTextArea", "File contents")
                .filter(|editor| editor.focused)
        });
    }

    /// Waits until macOS names this element as the focused one.
    fn wait_focused(&mut self, element: &str) {
        let mut last = String::new();
        let deadline = Instant::now() + PATIENCE;
        while last != element {
            assert!(
                Instant::now() < deadline,
                "macOS names {last:?} as focused, not {element:?}"
            );
            last = self
                .window()
                .map_or_else(String::new, |w| w.focused_element);
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[track_caller]
    fn click(&mut self, role: &str, label: &str) {
        let at = self.wait_still(role, label);
        self.press_at(MouseButton::Left, at);
    }

    /// Where this element is once it no longer moves.
    #[track_caller]
    fn wait_still(&mut self, role: &str, label: &str) -> (f64, f64) {
        // What is still loading or gliding may move it between the look and
        // the press.
        const REST: Duration = Duration::from_millis(80);
        let mut before = None;
        self.wait_for(&format!("{role} {label} to stand still"), |app| {
            let found = app.find(role, label).filter(|element| element.enabled);
            let at = found.map(|element| element.center());
            if before.is_none_or(|(there, _)| there != at) {
                before = Some((at, Instant::now()));
            }
            at.filter(|_| before.is_some_and(|(_, since)| since.elapsed() >= REST))
        })
    }

    fn key(&mut self, chord: &str) {
        self.driver.send(&DriverRequest::Key(chord.into())).unwrap();
    }

    fn text(&mut self, text: &str) {
        self.driver.send(&DriverRequest::Text(text.into())).unwrap();
    }

    /// Keeps the tree, the window image and the app's log of a failed test.
    fn retain_evidence(&mut self) -> io::Result<PathBuf> {
        let reports = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../reports/native-e2e");
        let report = reports.join(format!("driver-{}-{}", self.name, std::process::id()));
        fs::create_dir_all(&report)?;
        fs::copy(
            self.fixture.root().join("desktop.log"),
            report.join("desktop.log"),
        )?;
        let windows = self.driver.windows()?;
        fs::write(report.join("windows.txt"), format!("{windows:#?}\n"))?;
        if let Some(window) = windows.into_iter().find(|window| window.key) {
            let tree = self.driver.elements(window.id)?;
            fs::write(report.join("tree.txt"), describe(&tree))?;
            match self.driver.capture(window.id) {
                Ok(image) => fs::write(report.join("window.png"), image)?,
                Err(error) => fs::write(report.join("no-window-image.txt"), format!("{error}\n"))?,
            }
        }
        report.canonicalize()
    }
}

impl App {
    /// Fails a test that reached the person's Mac without expecting it.
    fn check_outside(&self) {
        let requests = self.outside.join(", ");
        if std::thread::panicking() {
            eprintln!("requests to the rest of the Mac: [{requests}]");
        } else {
            assert!(
                requests.is_empty(),
                "unexpected requests to the rest of the Mac: {requests}"
            );
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        if std::thread::panicking() {
            match self.retain_evidence() {
                Ok(report) => eprintln!("driver evidence in {}", report.display()),
                Err(error) => eprintln!("could not keep driver evidence: {error}"),
            }
        }
        // A test that made the app quit has read its requests before.
        let _ = self.read_outside();
        // Closing the input asks the app to quit.
        drop(self.desktop.stdin.take());
        let deadline = Instant::now() + PATIENCE;
        while Instant::now() < deadline {
            if matches!(self.desktop.try_wait(), Ok(Some(_))) {
                return self.check_outside();
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.desktop.kill();
        let _ = self.desktop.wait();
        if !std::thread::panicking() {
            panic!("the desktop under test did not quit");
        }
        self.check_outside();
    }
}

/// Launches the app on the device and workspace below `root`.
fn start_desktop(program: &Path, root: &Path, trusted: bool) -> (DriverClient, Child) {
    let mut launch = Command::new(program);
    launch.env_clear();
    let listener = DriverListener::bind(root, &mut launch).unwrap();
    // Development control ends the app when its input closes, also when
    // this test dies, and trusts only a project inside the data root.
    launch
        .env("PATH", format!("{}/tools:/usr/bin:/bin", root.display()))
        // For the terminals of a runtime the app starts itself.
        .env("HOME", root.join("home"))
        .env("SHELL", "/bin/sh")
        // With a data root of its own the app never uses the Keychain.
        .env("CATE_DESKTOP_DATA_ROOT", root)
        .env("CATE_DESKTOP_SCREENSHOT_DIRECTORY", root.join("captures"))
        .env("CATE_DESKTOP_DEV_CONTROL", "1")
        .env("CATE_DESKTOP_ENGINE_ROOT", root.join("engines"))
        .env("CATE_DESKTOP_RELEASE_KEY", root.join("engine-release.spki"))
        // Never the person's own `ssh`, keys and machines.
        .env("CATE_DESKTOP_SSH", root.join("tools/ssh"))
        .env("CATE_DESKTOP_SSH_PROMPT_ROOT", root)
        .arg("--workspace")
        .arg(root.join("project"))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(fs::File::create(root.join("desktop.log")).unwrap())
        .process_group(0);
    if let Ok(service) = fs::read_to_string(root.join("connect-service")) {
        launch.env("CATE_CONNECT_SERVICE", service);
    }
    if let Ok(nearby) = fs::read_to_string(root.join("nearby-bind")) {
        launch.env("CATE_DESKTOP_SAME_NETWORK_BIND", nearby);
    }
    if let Ok(idle) = fs::read_to_string(root.join("page-idle-ms")) {
        launch.env("CATE_E2E_PAGE_IDLE_MS", idle);
    }
    if trusted {
        launch.env("CATE_DESKTOP_DEV_TRUST", "1");
    }
    let mut desktop = launch.spawn().expect("launch the desktop under test");
    let driver = match listener.accept(&mut desktop) {
        Ok(driver) => driver,
        Err(error) => {
            let _ = desktop.kill();
            let _ = desktop.wait();
            let log = fs::read_to_string(root.join("desktop.log")).unwrap_or_default();
            panic!("the desktop did not start its driver: {error}\n{log}");
        }
    };
    (driver, desktop)
}

/// The device's computer list with one computer this device cannot take the
/// list from, holding one workspace at `root`.
fn computer_list(target: &str, root: &str) -> String {
    format!(
        r#"{{"computers":[{{"target":{target},"workspaces":[{{"id":"{:032x}","root":"{root}","name":"shop","lastOpenedAt":1}}]}}],"order":[]}}"#,
        1
    )
}

/// Puts `folder` on the list of the daemon of this data root.
fn list_folder(data_root: &Path, folder: &Path) {
    let socket = cate_foundation::prepare_machine_socket(data_root).unwrap();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(cate_test_support::add_to_daemon(&socket, folder))
        .unwrap();
}

fn start_engine(serve: &mut Command) -> FixtureProcess {
    let mut engine = FixtureProcess::spawn(serve).expect("launch the fixture engine");
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap()
        .block_on(engine.read_json(""))
        .expect("fixture engine readiness");
    engine
}

/// `as_client` of the app whose fixture is at `root`, for a second thread.
/// Where the daemon of `root` serves the test's project.
fn project_address(root: &Path) -> LocalAddress {
    let paths = WorkspacePaths::new(&root.join("project"), &DataPaths::new(root).unwrap()).unwrap();
    LocalAddress::workspace_of_machine(
        cate_foundation::prepare_machine_socket(root).unwrap(),
        paths.runtime_id().to_owned(),
    )
}

fn as_client_of<T>(root: &Path, run: impl AsyncFnOnce(&mut LocalReconnectSession) -> T) -> T {
    as_client_deciding(root, false, run)
}

/// As `as_client_of`, trusting the project first when `decides`.
fn as_client_deciding<T>(
    root: &Path,
    mut decides: bool,
    run: impl AsyncFnOnce(&mut LocalReconnectSession) -> T,
) -> T {
    let work = async {
        let mut client = LocalReconnectSession::new(
            LocalDocumentSession::new(ClientId::new("another").unwrap()),
            project_address(root),
            ClientDeclaration {
                kind: Default::default(),
                public_key: vec![8],
                name: "Another device".into(),
                features: vec![],
            },
        );
        client.enable_trust().unwrap();
        while client.session().core().state() != DocumentConnectionState::Live
            || client.session().trust().unwrap().state() != TrustState::Trusted
        {
            client.step().await.unwrap();
            let asked = client.session().trust().unwrap().state();
            if decides && asked == TrustState::AwaitingDecision {
                decides = client.decide_trust(true).is_err();
            }
        }
        run(&mut client).await
    };
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async { tokio::time::timeout(PATIENCE, work).await })
        .expect("another client to be served")
}

fn confirmed(client: &LocalReconnectSession) -> &Document {
    &client
        .session()
        .core()
        .projection()
        .unwrap()
        .confirmed()
        .document
}

fn unique(elements: &[Element], role: &str, label: &str) -> Option<Element> {
    let mut matches = elements
        .iter()
        .filter(|element| element.role == role && element.label == label);
    matches.next().filter(|_| matches.next().is_none()).cloned()
}

fn describe(elements: &[Element]) -> String {
    use std::fmt::Write as _;
    let mut text = String::new();
    for element in elements {
        let _ = writeln!(
            text,
            "{:indent$}{} {:?} value={:?} [{} {} {} {}]{}{}{}{} {} help={:?}",
            "",
            element.role,
            element.label,
            element.value,
            element.x,
            element.y,
            element.width,
            element.height,
            if element.focused { " focused" } else { "" },
            if element.enabled { "" } else { " disabled" },
            if element.selected { " selected" } else { "" },
            if element.modal { " modal" } else { "" },
            element.subrole,
            element.help,
            indent = element.depth * 2,
        );
    }
    text
}

fn git(folder: &Path, arguments: &[&str]) -> String {
    let output = Command::new("/usr/bin/git")
        .env_clear()
        .env("HOME", folder)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args(["-c", "user.name=Cate Fixture"])
        .args(["-c", "user.email=fixture@example.invalid"])
        .args(["-c", "commit.gpgsign=false"])
        .arg("-C")
        .arg(folder)
        .args(arguments)
        .stderr(Stdio::inherit())
        .output()
        .unwrap();
    assert!(output.status.success(), "git {arguments:?} failed");
    String::from_utf8(output.stdout).unwrap()
}

/// The branches of the repository's checkouts and the commit each is on.
fn checkouts(project: &Path) -> Vec<(String, String)> {
    git(project, &["worktree", "list", "--porcelain"])
        .split("\n\n")
        .filter_map(|entry| {
            let line = |name: &str| entry.lines().find_map(|line| line.strip_prefix(name));
            Some((line("branch refs/heads/")?.into(), line("HEAD ")?.into()))
        })
        .collect()
}

#[test]
fn editor_takes_typed_text_and_saves_its_exact_bytes() {
    let mut app = App::start("editor", &[("notes.txt", "first line\n")], None);
    app.click("AXButton", "Files");
    app.click("AXButton", "notes.txt");
    app.click("AXTextArea", "File contents");
    app.wait_for("the Editor to take the keyboard focus", |app| {
        app.find("AXTextArea", "File contents")
            .filter(|editor| editor.focused)
    });
    app.key("cmd-up");
    // A character no key on common layouts types, and a line break.
    app.text("Typed \u{fc}\u{20ac}\u{4e2d} here\n");
    let expected = "Typed \u{fc}\u{20ac}\u{4e2d} here\nfirst line\n";
    app.wait_for("the Editor to show the typed text", |app| {
        app.find("AXTextArea", "File contents")
            .filter(|editor| editor.value == expected)
    });
    let file = app.project().join("notes.txt");
    assert_eq!(fs::read_to_string(&file).unwrap(), "first line\n");
    app.key("cmd-s");
    app.wait_for("the saved bytes", |_| {
        (fs::read(&file).unwrap() == expected.as_bytes()).then_some(())
    });
}

#[test]
fn terminal_receives_text_control_c_and_arrows_at_the_pty() {
    let mut app = App::start(
        "terminal",
        &[],
        Some(concat!(
            "/bin/stty raw -echo || exit 1; : > \"$HOME/typed\"; ",
            "printf ready; exec /bin/cat > \"$HOME/typed\"",
        )),
    );
    let typed = app.fixture.root().join("home/typed");
    app.click("AXButton", "Terminal");
    app.wait_for("the terminal's shell", |_| typed.exists().then_some(()));
    app.click("AXButton", "Focus terminal");
    app.text("ls -la\n");
    for key in ["ctrl-c", "up", "down", "left", "right", "home", "end"] {
        app.key(key);
    }
    let expected = b"ls -la\r\x03\x1b[A\x1b[B\x1b[D\x1b[C\x1b[H\x1b[F";
    let deadline = Instant::now() + PATIENCE;
    loop {
        let received = fs::read(&typed).unwrap();
        if received == expected {
            return;
        }
        assert!(
            expected.starts_with(&received) && Instant::now() < deadline,
            "the PTY received {:?}",
            received.escape_ascii().to_string()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Opens a Canvas and its Worktrees menu with the keyboard alone.
fn open_worktrees_menu(app: &mut App) {
    app.key("c");
    app.wait_for("the Canvas to open", |app| {
        app.find("AXGroup", "Open a surface")
            .is_none()
            .then_some(())
    });
    app.key("alt-cmd-w");
    app.wait_element("AXMenuItem", worktree_menu::NEW);
    app.standing_still("AXMenu", "Worktrees");
}

#[test]
fn worktrees_menu_creates_a_worktree_by_keyboard_alone() {
    let mut app = App::start("worktrees", &[("shared.txt", "BASE\n")], None);
    open_worktrees_menu(&mut app);
    // The last row.
    app.key("up");
    app.key("enter");
    app.wait_element("AXTextField", worktree_menu::NAME);
    app.text("typed-name");
    app.wait_for("the branches to be known", |app| {
        app.find("AXMenuItem", "Create typed-name")
            .filter(|row| row.enabled)
    });
    app.key("enter");
    let project = app.project();
    app.wait_for("the checkout of the typed name", |_| {
        checkouts(&project)
            .iter()
            .any(|(branch, _)| branch == "typed-name")
            .then_some(())
    });
}

/// Loading the address needs a Browser host, which this binary does not have.
#[test]
fn browser_address_field_takes_a_typed_address() {
    let address = "127.0.0.1:9/typed";
    let mut app = App::start("browser-address", &[], None);
    app.click("AXButton", "Browser");
    app.click("AXTextField", "Web address");
    app.wait_for("the address field to take the keyboard focus", |app| {
        app.find("AXTextField", "Web address")
            .filter(|field| field.focused)
    });
    app.text(address);
    app.wait_for("the address field to show the typed address", |app| {
        app.find("AXTextField", "Web address")
            .filter(|field| field.value == address)
    });
}

/// Like Electron, where the start page leaves the keyboard to the address.
#[test]
fn a_new_browser_and_a_new_tab_take_the_keyboard_in_the_address_field() {
    let mut app = App::start("browser-open-focus", &[], None);
    app.click("AXButton", "Browser");
    for typed in ["first", "second"] {
        app.wait_for("the empty address field to have the keyboard", |app| {
            app.find("AXTextField", "Web address")
                .filter(|field| field.focused && field.value.is_empty())
        });
        app.text(typed);
        app.wait_for("the address field to show the typed text", |app| {
            app.find("AXTextField", "Web address")
                .filter(|field| field.value == typed)
        });
        app.click("AXButton", "Open New Tab");
    }
}

#[test]
fn right_click_opens_the_menu_of_the_file_under_the_pointer() {
    let mut app = App::start("right-click", &[("notes.txt", ""), ("other.txt", "")], None);
    app.click("AXButton", "Files");
    let at = app.wait_still("AXButton", "other.txt");
    app.press_at(MouseButton::Right, at);
    app.wait_for("the menu of other.txt", |app| {
        app.find("AXMenu", "other.txt Menu")
    });
    app.press_at(MouseButton::Left, (20.0, 400.0));
    app.wait_for("the menu to close", |app| {
        app.find("AXMenu", "other.txt Menu").is_none().then_some(())
    });
}

#[test]
fn scroll_moves_the_file_list_under_the_pointer() {
    let names = (0..120)
        .map(|index| format!("file-{index:03}.txt"))
        .collect::<Vec<_>>();
    let files = names
        .iter()
        .map(|name| (name.as_str(), ""))
        .collect::<Vec<_>>();
    let mut app = App::start("scroll", &files, None);
    app.click("AXButton", "Files");
    // The panel shows its list across all of it first, then beside the editor.
    app.wait_still("AXButton", "file-003.txt");
    let before = app.wait_element("AXButton", "file-003.txt");
    let window = app.window().unwrap().id;
    let (x, y) = before.center();
    app.driver
        .send(&DriverRequest::Scroll {
            window,
            x,
            y,
            dx: 0,
            dy: -40,
        })
        .unwrap();
    app.wait_for("the file list to move up by 40 points", |app| {
        app.find("AXButton", "file-003.txt")
            .filter(|row| (before.y - row.y - 40.0).abs() < 1.0)
    });
}

#[test]
fn macos_names_the_element_that_has_the_keyboard() {
    let mut app = App::start("focus", &[("notes.txt", "first line\n")], None);
    app.edit_notes();
    app.wait_focused("AXTextArea File contents");
    let tab = app.wait_element("AXRadioButton", "notes.txt").center();
    app.press_at(MouseButton::Right, tab);
    app.wait_element("AXMenuItem", "Rename Panel");
    app.key("down");
    app.wait_focused("AXMenuItem Copy Path");
}

#[test]
fn a_detached_window_asks_about_its_unsaved_file_itself() {
    const CLOSE: &str = "Close this window and its 1 panel?";
    let mut app = App::start("detached-close", &[("notes.txt", "first line\n")], None);
    let file = app.project().join("notes.txt");
    let main = app.window().unwrap().id;
    app.edit_notes();
    app.text("draft");
    app.wait_for("the draft", |app| {
        app.find("AXTextArea", "File contents")
            .filter(|editor| editor.value.contains("draft"))
    });
    let tab = app.wait_element("AXRadioButton", "notes.txt").center();
    app.press_at(MouseButton::Right, tab);
    app.click("AXMenuItem", "Move Panel into New Window");
    let detached = |app: &mut App| app.window().filter(|window| window.id != main);
    let window = app.wait_for("the detached window", detached).id;
    app.wait_element("AXTextArea", "File contents");

    // The key window is the detached one throughout, so `find` reads it.
    for answer in ["Cancel", "Close Without Saving"] {
        app.driver.send(&DriverRequest::Close { window }).unwrap();
        app.wait_for("the question in the detached window", |app| {
            app.find("AXStaticText", CLOSE)
        });
        let others = app.driver.elements(main).unwrap();
        assert!(others.iter().all(|element| element.label != CLOSE));
        app.click("AXButton", answer);
        app.wait_for("the answer", |app| {
            app.find("AXStaticText", CLOSE).is_none().then_some(())
        });
    }
    app.wait_for("the detached window to close", |app| {
        let windows = app.driver.windows().unwrap();
        (windows.len() == 1 && windows[0].id == main && windows[0].key).then_some(())
    });
    assert_eq!(fs::read_to_string(&file).unwrap(), "first line\n");

    app.key("cmd-z");
    app.wait_for("Undo to bring the detached window back", detached);
    app.wait_element("AXRadioButton", "notes.txt");
}
