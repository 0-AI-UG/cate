//! `cargo xtask perf --resources --desktop`: release-profile resource
//! workloads for the native desktop together with its workspace runtime and
//! browser host. Each scenario seeds a disposable workspace, starts a real
//! `cate-engine serve` and an ad-hoc signed desktop bundle on isolated data
//! roots, lets the workload load and settle, then samples every process the
//! run owns. It opens windows: run it through the console lock.

use super::{
    READY, Sample, idle_wakeups, load_average, private_directory, round, sample, wait_ready,
};
use crate::{Result, building::binaries, cargo, dev::native, root};
use cate_foundation::{
    JsonStore, local_runtime_command,
    paths::{DataPaths, WorkspacePaths},
};
use cate_model::{
    Batch, CanvasId, DockId, Document, FilePath, NodeId, Operation, Panel, PanelId, PanelKind,
    PlacementTarget, Rect, WindowId,
};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::Duration,
};

/// Time for panels, PTYs and browser pages to load after the desktop is ready.
const LOAD: Duration = Duration::from_secs(20);
const SETTLE: Duration = Duration::from_secs(10);
const EDITOR_LINES: usize = 300;
const LARGE_FILE_BYTES: usize = 32 * 1024 * 1024;
const BUSY_SHELL: &str = "while :; do seq 1 50000; done";

#[derive(Clone, Copy)]
struct Scenario {
    name: &'static str,
    /// No workspace: the desktop shows Welcome.
    welcome: bool,
    terminals: usize,
    editors: usize,
    browsers: usize,
    busy_terminals: bool,
    large_file: bool,
    /// Empty workspaces opened in the same launch besides the seeded one,
    /// each with its own runtime.
    extra_workspaces: usize,
}

const fn scenario(
    name: &'static str,
    terminals: usize,
    editors: usize,
    browsers: usize,
) -> Scenario {
    Scenario {
        name,
        welcome: false,
        terminals,
        editors,
        browsers,
        busy_terminals: false,
        large_file: false,
        extra_workspaces: 0,
    }
}

/// An extra workspace: its Canvas and nothing else.
const EMPTY: Scenario = scenario("empty", 0, 0, 0);

const SCENARIOS: &[Scenario] = &[
    Scenario {
        welcome: true,
        ..scenario("welcome-idle", 0, 0, 0)
    },
    scenario("one-empty-workspace-idle", 0, 0, 0),
    // Legacy: four empty workspaces, the first selected.
    Scenario {
        extra_workspaces: 3,
        ..scenario("four-workspaces-idle", 0, 0, 0)
    },
    scenario("mixed-24", 8, 10, 6),
    scenario("mixed-48", 8, 28, 12),
    Scenario {
        busy_terminals: true,
        ..scenario("busy-terminals", 4, 0, 0)
    },
    Scenario {
        large_file: true,
        ..scenario("large-file", 0, 1, 0)
    },
];

const PENDING: &[&str] = &[
    "long-conversation: needs a provider transcript fixture in the isolated home",
    "frame times: no native presented-frame counter outside the signed probes",
];

pub(crate) fn run() -> Result {
    let mut build = cargo();
    build.args([
        "build",
        "--release",
        "--features",
        crate::building::NATIVE_UI,
    ]);
    let mut built = binaries(
        build,
        None,
        &["cate-engine", "cate-desktop"],
        &["cate-engine", "cate-desktop"],
    )?;
    let engine = built
        .remove("cate-engine")
        .ok_or("Cargo did not report the release engine")?;
    let desktop = built
        .remove("cate-desktop")
        .ok_or("Cargo did not report the release desktop")?;
    let browser_stage = native::browser_stage()?;
    let pdf_stage = native::pdf_stage()?;
    let mut nonce = [0; 8];
    cate_foundation::fill_random(&mut nonce)?;
    let nonce = format!("{:016x}", u64::from_le_bytes(nonce));
    // Short: runtime sockets live under each data root (SUN_LEN).
    let scratch = Path::new("/tmp").join(format!("cate-pd-{}", &nonce[..8]));
    private_directory(&scratch)?;
    let keep = std::env::var_os("CATE_PERF_KEEP").is_some();
    let result = (|| {
        let app = scratch.join("app");
        // Private copies: another lane may replace the Cargo artifacts.
        let engine_copy = scratch.join("cate-engine");
        fs::copy(&engine, &engine_copy)?;
        let bundle = native_desktop::Bundle::from(native::stage(
            &app,
            &nonce[..8],
            &desktop,
            browser_stage.as_deref(),
            pdf_stage.as_deref(),
        )?);
        let page = PageServer::start()?;
        // Diagnostics: CATE_PERF_ONLY names one scenario, CATE_PERF_KEEP
        // keeps the scratch directory with its runtime and desktop logs.
        let only = std::env::var("CATE_PERF_ONLY").ok();
        SCENARIOS
            .iter()
            .enumerate()
            .filter(|(_, scenario)| only.as_deref().is_none_or(|name| name == scenario.name))
            .map(|(index, scenario)| {
                let directory = scratch.join(format!("s{index}"));
                let measured = measure(&engine_copy, &bundle, &directory, &page, scenario);
                if !keep {
                    let _ = fs::remove_dir_all(&directory);
                }
                measured
            })
            .collect::<Result<Vec<_>>>()
    })();
    if keep {
        eprintln!("kept {}", scratch.display());
    } else {
        fs::remove_dir_all(&scratch)?;
    }
    let measurements = result?;
    let reports = root().join("reports");
    fs::create_dir_all(&reports)?;
    let path = reports.join(format!("desktop-resources-{nonce}.json"));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    serde_json::to_writer_pretty(
        &mut file,
        &serde_json::json!({
            "profile": "release (optimized, development overrides, ad-hoc signed bundle)",
            "browser_host": browser_stage.as_ref().map(|path| path.display().to_string()),
            "host_arch": std::env::consts::ARCH,
            "host_os": std::env::consts::OS,
            "load_seconds": LOAD.as_secs(),
            "settle_seconds": SETTLE.as_secs(),
            "window_seconds": super::WINDOW.as_secs(),
            "measurements": measurements,
            "pending": PENDING,
        }),
    )?;
    file.write_all(b"\n")?;
    println!("Desktop resource workloads in {}", path.display());
    Ok(())
}

/// Stops the desktop (closing its control pipe) and the runtimes on drop.
struct Running {
    desktop: Option<Child>,
    engines: Vec<Child>,
}

impl Drop for Running {
    fn drop(&mut self) {
        for child in self.desktop.iter_mut().chain(self.engines.iter_mut()) {
            drop(child.stdin.take());
        }
        if let Some(desktop) = self.desktop.as_mut() {
            for _ in 0..50 {
                if desktop.try_wait().ok().flatten().is_some() {
                    break;
                }
                thread::sleep(Duration::from_millis(100));
            }
        }
        for child in self.desktop.iter_mut().chain(self.engines.iter_mut()) {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn measure(
    engine: &Path,
    bundle: &native_desktop::Bundle,
    directory: &Path,
    page: &PageServer,
    scenario: &Scenario,
) -> Result<serde_json::Value> {
    private_directory(directory)?;
    native::prepare(directory)?;
    let home = directory.join("home");
    private_directory(&home)?;
    // Inside the data root, so the development trust hook admits it.
    let project = directory.join("project");
    private_directory(&project)?;
    let workspace = WorkspacePaths::new(&project, &DataPaths::new(directory)?)?;
    let mut running = Running {
        desktop: None,
        engines: Vec::new(),
    };
    // The workspaces the desktop opens, the selected (seeded) one last.
    let mut opened = Vec::new();
    for index in 1..=scenario.extra_workspaces {
        let project = directory.join(format!("project-{index}"));
        private_directory(&project)?;
        let extra = WorkspacePaths::new(&project, &DataPaths::new(directory)?)?;
        seed(&extra, &EMPTY, page.url())?;
        trust(&extra)?;
        opened.push(extra);
    }
    opened.reverse();
    if !scenario.welcome {
        populate(&project, scenario)?;
        seed(&workspace, scenario, page.url())?;
        opened.push(workspace.clone());
    }
    for (index, workspace) in opened.iter().enumerate() {
        let selected = index + 1 == opened.len();
        let mut command = local_runtime_command(workspace, engine, Duration::from_secs(3600))?;
        command
            .env_clear()
            .env("HOME", &home)
            .env("PATH", "/usr/bin:/bin")
            .current_dir(directory)
            .args(["--shell", "/bin/zsh", "--shell-home"])
            .arg(&home);
        fs::write(home.join(".zshrc"), "")?;
        if scenario.busy_terminals && selected {
            command.args(["--shell-arg=-c", &format!("--shell-arg={BUSY_SHELL}")]);
        }
        let log = directory.join(format!("engine-{index}.err"));
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(fs::File::create(&log)?)
            .spawn()?;
        let stdout = child.stdout.take().expect("piped runtime output");
        running.engines.push(child);
        if let Err(error) = wait_ready(stdout) {
            let diagnostics = fs::read_to_string(&log)?;
            return Err(format!("{}: {error}: {}", scenario.name, diagnostics.trim()).into());
        }
    }
    running.desktop = Some(launch(bundle, directory, &home, &workspace, &opened)?);
    if !scenario.welcome {
        let desktop = running.desktop.as_mut().expect("launched desktop");
        if let Err(error) = native_desktop::ready(desktop) {
            let diagnostics = fs::read_to_string(directory.join("desktop.err")).unwrap_or_default();
            return Err(format!("{}: {error}: {}", scenario.name, diagnostics.trim()).into());
        }
    }
    thread::sleep(LOAD + SETTLE);
    if !scenario.welcome
        && fs::read_dir(workspace.directory())?
            .filter_map(|entry| entry.ok())
            .any(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("document.json.corrupt")
            })
    {
        return Err(format!(
            "{}: the runtime quarantined the seeded document",
            scenario.name
        )
        .into());
    }
    let mut roots = Vec::new();
    roots.extend(running.desktop.as_ref().map(Child::id));
    roots.extend(running.engines.iter().map(Child::id));
    // The browser broker is an XPC service: launchd, not the desktop, is its parent.
    roots.extend(processes_under(&bundle.path)?);
    roots.sort_unstable();
    roots.dedup();
    let before = sample(&roots)?;
    let started = std::time::Instant::now();
    let wakeups = idle_wakeups(&before.pids)?;
    let after = sample(&roots)?;
    let elapsed = started.elapsed().as_secs_f64();
    let roles = roles(&after, &bundle.path)?;
    if let Some(desktop) = running.desktop.as_mut()
        && let Some(status) = desktop.try_wait()?
    {
        let diagnostics = fs::read_to_string(directory.join("desktop.err")).unwrap_or_default();
        return Err(format!(
            "{}: desktop exited {status}: {}",
            scenario.name,
            diagnostics.trim()
        )
        .into());
    }
    let shells = roles.get("shell").map_or(0, |role| role.0);
    let hosts = roles.get("browser-host").map_or(0, |role| role.0);
    Ok(serde_json::json!({
        "scenario": scenario.name,
        "workspaces": opened.len(),
        "panels": {
            "terminals": scenario.terminals,
            "editors": scenario.editors,
            "browsers": scenario.browsers,
        },
        "verified": {
            "terminal_shells": shells,
            "browser_host_processes": hosts,
        },
        "host_load": load_average(),
        "processes": after.pids.len(),
        "resident_kib": after.resident_kib,
        "physical_footprint_kib": footprint(&after.pids)?,
        "cpu_percent": round((after.cpu_seconds - before.cpu_seconds) / elapsed * 100.0),
        "idle_wakeups_per_second": wakeups.map(|count| round(count as f64 / super::WINDOW.as_secs_f64())),
        "roles": roles.iter().map(|(name, (count, rss))| (name.clone(), serde_json::json!({"processes": count, "resident_kib": rss}))).collect::<serde_json::Map<_, _>>(),
    }))
}

/// Editors open distinct source files; the large-file scenario opens one big log.
fn populate(project: &Path, scenario: &Scenario) -> Result {
    let source = project.join("src");
    fs::create_dir_all(&source)?;
    for index in 0..scenario.editors {
        let text: String = (0..EDITOR_LINES)
            .map(|line| format!("pub fn item_{index}_{line}(value: usize) -> usize {{ value * {line} + {index} }}\n"))
            .collect();
        fs::write(source.join(format!("file-{index:02}.rs")), text)?;
    }
    if scenario.large_file {
        let mut text = String::with_capacity(LARGE_FILE_BYTES + 128);
        let mut line = 0;
        while text.len() < LARGE_FILE_BYTES {
            text.push_str(&format!(
                "{line:08} the quick brown fox jumps over the lazy dog 0123456789 abcdefghij\n"
            ));
            line += 1;
        }
        fs::write(project.join("large.log"), text)?;
    }
    Ok(())
}

/// Write the workspace document the runtime loads: one Canvas in the main
/// window holding the scenario's panels on a grid.
fn seed(workspace: &WorkspacePaths, scenario: &Scenario, page: &str) -> Result {
    let canvas = CanvasId::new("perf-canvas")?;
    let mut operations = vec![Operation::CreatePanel {
        id: PanelId::new("perf-canvas-owner")?,
        panel: Panel {
            kind: PanelKind::Canvas,
            title: "Canvas".into(),
            canvas: Some(canvas.clone()),
            worktree: None,
            fields: BTreeMap::new(),
        },
        target: PlacementTarget::Window {
            window: WindowId::main(),
            stack: DockId::new("perf-main-stack")?,
        },
    }];
    let kinds = std::iter::repeat_n(PanelKind::Terminal, scenario.terminals)
        .chain(std::iter::repeat_n(PanelKind::Editor, scenario.editors))
        .chain(std::iter::repeat_n(PanelKind::Browser, scenario.browsers));
    for (index, kind) in kinds.enumerate() {
        let label = format!("perf-{index:02}");
        let mut fields = BTreeMap::new();
        let title = match kind {
            PanelKind::Editor => {
                let path = if scenario.large_file {
                    "large.log".to_owned()
                } else {
                    format!("src/file-{:02}.rs", index - scenario.terminals)
                };
                fields.insert(
                    "filePath".into(),
                    serde_json::to_value(FilePath::Utf8(path))?,
                );
                "Editor"
            }
            PanelKind::Browser => {
                fields.insert("url".into(), page.into());
                "Browser"
            }
            _ => "Terminal",
        };
        let (column, row) = (index % 8, index / 8);
        operations.push(Operation::CreatePanel {
            id: PanelId::new(&label)?,
            panel: Panel {
                kind,
                title: title.into(),
                canvas: None,
                worktree: None,
                fields,
            },
            target: PlacementTarget::CanvasNode {
                canvas: canvas.clone(),
                node: NodeId::new(&label)?,
                stack: DockId::new(format!("{label}-stack"))?,
                rect: Rect {
                    x: 40.0 + column as f64 * 460.0,
                    y: 40.0 + row as f64 * 320.0,
                    width: 440.0,
                    height: 300.0,
                },
            },
        });
    }
    let mut document = Document::default();
    document.apply_batch(
        &Batch {
            operations,
            discard: Default::default(),
        },
        |_| Ok(()),
    )?;
    let directory = workspace.directory();
    private_directory(directory)?;
    let mut store =
        JsonStore::<serde_json::Value>::new(&directory.join("document.json"), 64 << 20, |_| true)?;
    store.load()?;
    store.save(&serde_json::json!({
        "format": 1,
        "sequence": 1,
        "document": document,
        "clients": {"perf-seed": 1},
        // The runtime keeps one receipt per accepted mutation; this seed is one.
        "receipts": [{
            "key": {"client": "perf-seed", "counter": 1},
            "digest": cate_foundation::sha256_hex(serde_json::to_string(&document)?.as_bytes()),
            "sequence": 1,
        }],
    }))?;
    Ok(())
}

/// Marks a seeded workspace trusted, as the person's earlier decision.
fn trust(workspace: &WorkspacePaths) -> Result {
    let mut store = JsonStore::<serde_json::Value>::new(
        &workspace.directory().join("trust.json"),
        4096,
        |_| true,
    )?;
    store.load()?;
    store.save(&serde_json::json!({"format": 1, "trusted": true}))?;
    Ok(())
}

/// `cate-desktop` opening `opened` in order (the last one shows), or Welcome.
fn launch(
    bundle: &native_desktop::Bundle,
    directory: &Path,
    home: &Path,
    workspace: &WorkspacePaths,
    opened: &[WorkspacePaths],
) -> Result<Child> {
    let mut command = Command::new(&bundle.executable);
    command
        .env_clear()
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin")
        .env("CATE_DESKTOP_DATA_ROOT", workspace.data_root())
        .env("CATE_DESKTOP_ENGINE_ROOT", directory.join("engines"))
        .env(
            "CATE_DESKTOP_RELEASE_KEY",
            directory.join("engine-release.spki"),
        )
        .current_dir(directory)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(fs::File::create(directory.join("desktop.err"))?);
    if !opened.is_empty() {
        command
            .env("CATE_DESKTOP_DEV_CONTROL", "1")
            .env("CATE_DESKTOP_DEV_TRUST", "1");
        for workspace in opened {
            command.arg("--workspace").arg(workspace.workspace());
        }
    }
    Ok(command.spawn()?)
}

/// Processes whose executable lives in the staged bundle.
fn processes_under(bundle: &Path) -> Result<Vec<u32>> {
    let prefix = bundle.to_string_lossy().into_owned();
    Ok(
        crate::output(Command::new("ps").args(["-axo", "pid=,comm="]))?
            .lines()
            .filter_map(|line| {
                let (pid, command) = line.trim_start().split_once(' ')?;
                command
                    .trim_start()
                    .starts_with(&prefix)
                    .then(|| pid.parse().ok())?
            })
            .collect(),
    )
}

/// Process count and resident KiB per role.
fn roles(sample: &Sample, bundle: &Path) -> Result<BTreeMap<String, (usize, u64)>> {
    let table = crate::output(Command::new("ps").args(["-axo", "pid=,rss=,comm="]))?;
    let mut roles = BTreeMap::<String, (usize, u64)>::new();
    for line in table.lines() {
        let mut fields = line.split_whitespace();
        let (Some(pid), Some(rss)) = (fields.next(), fields.next()) else {
            continue;
        };
        let (Ok(pid), Ok(rss)) = (pid.parse::<u32>(), rss.parse::<u64>()) else {
            continue;
        };
        if !sample.pids.contains(&pid) {
            continue;
        }
        let command: String = fields.collect::<Vec<_>>().join(" ");
        let name = Path::new(&command)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let role = match name.as_str() {
            "cate-desktop" => "desktop",
            "cate-engine" => "runtime",
            "cate-browser-host" => "browser-host",
            "cate-browser-broker" => "browser-broker",
            "cate-bonjour" => "bonjour",
            "zsh" | "sh" | "seq" => "shell",
            _ if command.starts_with(&*bundle.to_string_lossy()) => "bundle-other",
            _ => "other",
        };
        let entry = roles.entry(role.into()).or_default();
        entry.0 += 1;
        entry.1 += rss;
    }
    Ok(roles)
}

/// Sum of macOS physical footprints, from `footprint`'s per-process headers.
fn footprint(pids: &[u32]) -> Result<Option<u64>> {
    if !cfg!(target_os = "macos") || pids.is_empty() {
        return Ok(None);
    }
    let mut total = 0;
    for pid in pids {
        // A short-lived child (a `seq` in a busy shell) may already be gone.
        let Ok(output) = Command::new("/usr/bin/footprint")
            .arg(pid.to_string())
            .output()
        else {
            continue;
        };
        total += String::from_utf8_lossy(&output.stdout)
            .lines()
            .find_map(parse_footprint)
            .unwrap_or(0);
    }
    Ok(Some(total))
}

/// `name [pid]: 64-bit    Footprint: 3376 KB (16384 bytes per page)` in KiB.
fn parse_footprint(line: &str) -> Option<u64> {
    let rest = line.split_once("Footprint: ")?.1;
    let mut fields = rest.split_whitespace();
    let value: f64 = fields.next()?.parse().ok()?;
    let scale = match fields.next()? {
        "B" => 1.0 / 1024.0,
        "KB" => 1.0,
        "MB" => 1024.0,
        "GB" => 1024.0 * 1024.0,
        _ => return None,
    };
    Some((value * scale).round() as u64)
}

/// A loopback page for the Browser panels.
struct PageServer {
    url: String,
}

impl PageServer {
    fn start() -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let url = format!("http://{}/", listener.local_addr()?);
        let body: String = std::iter::once(
            "<!doctype html><title>Cate perf page</title><h1>Cate perf page</h1>".to_owned(),
        )
        .chain((0..40).map(|index| {
            format!("<p>Paragraph {index}: the quick brown fox jumps over the lazy dog.</p>")
        }))
        .collect();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut request = [0; 2048];
                let _ = stream.read(&mut request);
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        Ok(Self { url })
    }

    fn url(&self) -> &str {
        &self.url
    }
}

/// The staged bundle and the readiness record of the development control.
mod native_desktop {
    use super::*;

    pub(super) struct Bundle {
        pub(super) path: PathBuf,
        pub(super) executable: PathBuf,
    }

    impl From<crate::dev::Desktop> for Bundle {
        fn from(desktop: crate::dev::Desktop) -> Self {
            let path = desktop
                .executable
                .ancestors()
                .nth(3)
                .expect("bundle executable path")
                .to_owned();
            Self {
                path,
                executable: desktop.executable,
            }
        }
    }

    /// The desktop prints this once the workspace is open.
    pub(super) fn ready(desktop: &mut Child) -> Result {
        let mut stdout = desktop
            .stdout
            .take()
            .ok_or("missing desktop readiness pipe")?;
        let (sender, receiver) = std::sync::mpsc::channel();
        thread::spawn(move || {
            let mut record = [0; 15];
            let result = stdout.read_exact(&mut record).map(|()| record);
            let _ = sender.send((result, stdout));
        });
        let (record, stdout) = receiver
            .recv_timeout(READY)
            .map_err(|_| "desktop did not report workspace readiness")?;
        desktop.stdout = Some(stdout);
        if &record? != b"CATE-DEV-READY\n" {
            return Err("desktop did not confirm workspace readiness".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn footprint_headers_parse_in_every_unit() {
        assert_eq!(
            parse_footprint("zsh [5115]: 64-bit    Footprint: 3376 KB (16384 bytes per page)"),
            Some(3376)
        );
        assert_eq!(
            parse_footprint("x [1]: 64-bit    Footprint: 2.5 MB (16384 bytes per page)"),
            Some(2560)
        );
        assert_eq!(parse_footprint("  Dirty      Clean"), None);
    }

    #[test]
    fn seeded_documents_hold_every_scenario_panel() {
        let fixture = std::env::temp_dir().join(format!("cate-pd-test-{}", std::process::id()));
        let project = fixture.join("project");
        private_directory(&project).unwrap();
        let workspace = WorkspacePaths::new(&project, &DataPaths::new(&fixture).unwrap()).unwrap();
        let scenario = scenario("fixture", 8, 28, 12);
        seed(&workspace, &scenario, "http://127.0.0.1:9/").unwrap();
        let stored: serde_json::Value =
            serde_json::from_slice(&fs::read(workspace.directory().join("document.json")).unwrap())
                .unwrap();
        let document: Document = serde_json::from_value(stored["document"].clone()).unwrap();
        assert_eq!(document.panels.len(), 49);
        assert_eq!(
            document
                .panels
                .values()
                .filter(|panel| panel.kind == PanelKind::Browser)
                .count(),
            12
        );
        fs::remove_dir_all(&fixture).unwrap();
    }

    #[test]
    fn extra_workspaces_are_seeded_empty_and_trusted() {
        let four = SCENARIOS
            .iter()
            .find(|scenario| scenario.name == "four-workspaces-idle")
            .unwrap();
        assert_eq!(four.extra_workspaces, 3);
        let fixture = std::env::temp_dir().join(format!("cate-pd-trust-{}", std::process::id()));
        let project = fixture.join("project-1");
        private_directory(&project).unwrap();
        let workspace = WorkspacePaths::new(&project, &DataPaths::new(&fixture).unwrap()).unwrap();
        seed(&workspace, &EMPTY, "http://127.0.0.1:9/").unwrap();
        trust(&workspace).unwrap();
        let read = |name: &str| -> serde_json::Value {
            serde_json::from_slice(&fs::read(workspace.directory().join(name)).unwrap()).unwrap()
        };
        let document: Document =
            serde_json::from_value(read("document.json")["document"].clone()).unwrap();
        assert_eq!(document.panels.len(), 1);
        assert_eq!(
            read("trust.json"),
            serde_json::json!({"format": 1, "trusted": true})
        );
        fs::remove_dir_all(&fixture).unwrap();
    }
}
