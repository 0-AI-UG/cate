mod architecture;
mod assets;
mod build_identity;
mod building;
mod coverage;
mod desktop_bundle;
#[cfg(unix)]
mod dev;
mod doctor;
#[cfg(unix)]
mod e2e_output;
#[cfg(target_os = "macos")]
mod native_console;
#[cfg(target_os = "macos")]
mod native_window;
mod release;
#[cfg(unix)]
mod resources;
mod security;
mod skills_index;
mod testing;
mod vendor;

use serde_json::Value;
use std::{
    env,
    error::Error,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
    time::Instant,
};

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_owned()
}

const TEST_USAGE: &str = "expected no arguments or --package <name> (--test <target> | --bin <name>) [--features <list>] [-- <filter>]";

/// One test target (integration test or binary unit tests) with the fixture
/// engines `cargo xtask test` provides. With `CARGO_TARGET_DIR` set, the
/// fixtures build there too.
fn test_target(
    package: &str,
    kind: &str,
    target: &str,
    features: Option<&String>,
    filter: &[String],
) -> Result {
    let isolated = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from);
    let fixture_env = testing::native_fixtures(&root(), isolated.as_deref(), true)?;
    let mut command = cargo();
    command.args(["test", "--locked", "--package", package, kind, target]);
    if let Some(features) = features {
        command.args(["--features", features]);
    }
    run(command
        .args(filter)
        .env("CATE_BUILD_ID", "cate-test-fixture")
        .envs(fixture_env))
}

fn cargo() -> Command {
    Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
}
fn run(command: &mut Command) -> Result {
    eprintln!("+ {command:?}");
    let status = command.current_dir(root()).status()?;
    if !status.success() {
        return Err(format!("command failed ({status}): {command:?}").into());
    }
    Ok(())
}
fn output(command: &mut Command) -> Result<String> {
    let output = command.current_dir(root()).output()?;
    if !output.status.success() {
        return Err(format!(
            "command failed: {command:?}\n{}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(String::from_utf8(output.stdout)?)
}
fn json_file(path: &str) -> Result<Value> {
    Ok(serde_json::from_slice(&fs::read(root().join(path))?)?)
}

fn host() -> Result<String> {
    let verbose = output(Command::new("rustc").arg("-vV"))?;
    Ok(verbose
        .lines()
        .find_map(|line| line.strip_prefix("host: "))
        .ok_or("rustc did not report a host")?
        .to_owned())
}

fn target_arg(args: &[String]) -> Result<Option<String>> {
    match args {
        [] => Ok(None),
        [flag, target] if flag == "--target" && !target.starts_with('-') => {
            Ok(Some(target.clone()))
        }
        _ => Err("expected no arguments or --target <triple>".into()),
    }
}
fn with_target<'a>(command: &'a mut Command, target: Option<&str>) -> &'a mut Command {
    if let Some(target) = target {
        command.args(["--target", target]);
    }
    command
}

fn advisory_dir() -> Result<PathBuf> {
    let base = root().join("target/advisory-db");
    for entry in
        fs::read_dir(&base).map_err(|_| "advisory snapshot missing; run cargo xtask setup")?
    {
        let path = entry?.path();
        if path.join(".git").exists() {
            return Ok(path);
        }
    }
    Err("advisory snapshot missing; run cargo xtask setup".into())
}
fn verify_advisories() -> Result {
    let tools = json_file("config/tools.json")?;
    let deny_version = tools["cargo_deny"]
        .as_str()
        .ok_or("missing cargo-deny version")?;
    if output(cargo().args(["deny", "--version"]))?.trim() != format!("cargo-deny {deny_version}") {
        return Err("cargo-deny does not match the pinned version; run cargo xtask setup".into());
    }
    let dirty = output(
        Command::new("git")
            .arg("-C")
            .arg(advisory_dir()?)
            .args(["status", "--porcelain"]),
    )?;
    if !dirty.trim().is_empty() {
        return Err(
            "advisory snapshot has local modifications; restore the pinned snapshot".into(),
        );
    }
    let expected = tools["advisory_db"]["revision"]
        .as_str()
        .ok_or("missing advisory revision")?;
    let actual = output(
        Command::new("git")
            .arg("-C")
            .arg(advisory_dir()?)
            .args(["rev-parse", "HEAD"]),
    )?;
    if actual.trim() != expected {
        return Err(
            "advisory database differs from config/tools.json; run cargo xtask setup".into(),
        );
    }
    Ok(())
}
fn setup() -> Result {
    run(cargo().args(["fetch", "--locked"]))?;
    let tools = json_file("config/tools.json")?;
    let version = tools["cargo_deny"]
        .as_str()
        .ok_or("missing cargo-deny version")?;
    if output(cargo().args(["deny", "--version"]))
        .ok()
        .as_deref()
        .map(str::trim)
        != Some(&format!("cargo-deny {version}"))
    {
        run(cargo().args(["install", "cargo-deny", "--locked", "--version", version]))?;
    }
    // Let cargo-deny create its URL-keyed cache, then pin it before checks.
    run(cargo().args(["deny", "fetch"]))?;
    let revision = tools["advisory_db"]["revision"]
        .as_str()
        .ok_or("missing advisory revision")?;
    run(Command::new("git")
        .arg("-C")
        .arg(advisory_dir()?)
        .args(["checkout", "--detach", revision]))?;
    verify_advisories()?;
    assets::check(false)?;
    vendor::check()?;
    fs::create_dir_all(root().join("target/dev"))?;
    fs::create_dir_all(root().join("reports"))?;
    println!(
        "Bootstrap setup complete. Native SDK/assets integrations are pending; see docs/development.md."
    );
    Ok(())
}

fn check(target: Option<&str>) -> Result {
    vendor::check()?;
    run(cargo().args(["fmt", "--all", "--", "--check"]))?;
    let effective_target = target.map(str::to_owned).map(Ok).unwrap_or_else(host)?;
    for task in ["clippy", "check"] {
        let mut command = cargo();
        command.args([task, "--locked", "--workspace", "--all-targets"]);
        if building::native_desktop_target(&effective_target) {
            command.args(["--features", building::NATIVE_UI]);
        }
        let command = with_target(&mut command, target);
        if task == "clippy" {
            command.args(["--", "-D", "warnings"]);
        }
        run(command)?;
    }
    architecture::check(target)?;
    assets::check(false)?;
    assets::inventory(false)?;
    verify_advisories()?;
    security::check(target)
}

fn help() {
    println!(
        "Cate bootstrap tasks:\n\
  doctor [--native | --mobile]  Diagnose core or additional native prerequisites\n\
  setup                         Fetch locked sources, pinned audit DB and verify assets\n\
  build [--target <triple>] [--release] [--build-id <id>] Compile workspace and the macOS desktop UI\n\
  build-desktop [--target <triple>] [--release] Build the macOS desktop executable and optional notices\n\
  browser-host-notices --candidate <dir> --artifacts <jsonl> --metadata <json> --binary <path>  Emit notices for the audited Servo host build\n\
  assemble-desktop              Stage the macOS app and verify its build notices and covered sources\n\
  --servo-stage <dir> --servo-receipt-sha256 <digest>  Include the independently verified Servo host and covered sources\n\
  --pdf-stage <directory>       Include verified PDF.js assets when assembling the desktop app\n\
  desktop-app-update            Replace, activate, accept or roll back pinned app bundles in a private installation root\n\
  desktop-app-update archive     Create a verified update archive from a signed macOS app\n\
  desktop-app-update prepare-feed   Verify the staged app pair and optional archive for offline signing\n\
  desktop-app-update stage-feed     Download and verify a signed app archive, then stage it without replacing a bundle\n\
  desktop-app-update fetch-feed     Verify a channel's remote feed and save its exact signed records\n\
  desktop-app-update activate-feed  Activate a staged app from a signed channel-specific feed entry\n\
  build-engine [--target <triple>] [--release] [--build-id <id>] Compile headless engine and CLI\n\
  build-id                      Print the build identity of a committed, clean source tree\n\
  --derive-build-id             Use that identity with build or build-engine\n\
  --dependency-inventory        Emit the build's observed Cargo packages as JSON\n\
  --dependency-notices          Emit notices for the build's observed Cargo packages\n\
  check [--target <triple>]      fmt, clippy, compile, graph, assets, inventory, cargo-deny\n\
  test-installed-agents --agent claude --release <version> --executable <path>  Run the pinned Claude Code fixture on arm64 macOS\n\
  test-installed-agents --agent codex --release <version> --executable <path>  Run the pinned Codex fixture on arm64 macOS\n\
  test-installed-agents --agent pi --release <version> --node <path> --package-root <path>  Run the pinned Pi fixture on arm64 macOS\n\
  test-installed-agents --agent opencode --release <version> --executable <path>  Run the pinned OpenCode fixture on arm64 macOS\n\
  test-installed-agents --agent grok --release <version> --archive <path>  Run the pinned Grok provider fixtures on arm64 macOS\n\
  test                          Build engine fixture and run workspace tests; no graphical runners\n\
  test --package <name> (--test <target> | --bin <name>) [--features <list>] [-- <filter>]  Run one test target with the same fixture engines\n\
  coverage [--package <name>]   Run instrumented headless tests and report LLVM coverage\n\
  test-e2e [--filter <id>]       Build isolated native fixtures and run the graphical gate\n\
  test-update --scenario engine-feed-recovery  Verify an interrupted signed engine update and retry\n\
  test-update --scenario engine-activation-recovery  Verify explicit recovery after a failed runtime replacement\n\
  test-update --scenario packaged-app-recovery      Verify recovery after a signed app candidate cannot relaunch\n\
  test-update --scenario welcome-restart <previous.app> <candidate.app>  Press Restart to Update on an unlocked macOS console\n\
  test-native --bonjour        Verify macOS DNS-SD publication and pinned Direct on LocalOnly\n\
  test-native --gpui-probe <app> Verify an isolated GPUI window on a macOS graphical runner\n\
  test-native --gpui-input <app> Verify an Accessibility press in an isolated macOS GPUI probe\n\
  test-native --desktop <app>   Verify a signed Cate desktop window on macOS\n\
  test-native --desktop-input <app> Open and cancel the native folder picker in signed Cate\n\
  test-native --desktop-workspace <app> Render a live isolated workspace in signed Cate\n\
  test-native --desktop-workspace-history <app> Close, restore, and forget a local workspace in signed Cate\n\
  test-native --desktop-runtime-lifecycle <app> Confirm and cancel Stop, then explicitly restart the workspace runtime\n\
  test-native --desktop-remote-picker <app>     Open a fixture SSH workspace through the native picker\n\
  test-native --desktop-warnings <app> Verify the preserved document warning in signed Cate\n\
  test-native --desktop-engine-recovery <app> Recover a previous signed engine from the workspace header\n\
  test-native --desktop-power <app> Verify native keep-awake controls and the system assertion\n\
  test-native --desktop-skill-sources <app> Verify workspace skill source settings\n\
  test-native --desktop-review <app> Verify agent Review source filtering and captured diffs\n\
  test-native --desktop-relations <app> Verify canvas relation creation, editing, rejection and history\n\
  test-native --desktop-dock <app> Verify the empty-window chooser, new tabs and Split Right\n\
  test-native --desktop-shell <app> Drive the menu bar, shell shortcuts and sidebar row menus in signed Cate\n\
  test-native --desktop-app-shell <app> Open File > New Window, replay Help > Show Tutorial and change Settings › Sidebar in signed Cate\n\
  test-native --desktop-runtime-mismatch <app> Show both wire versions for a newer runtime, then Retry once it is replaced\n\
  test-native --desktop-terminal <app> Start a fixture shell and verify its native output\n\
  test-native --desktop-terminal-mouse <app> Verify a real mouse report in a signed Cate terminal\n\
  test-native --desktop-terminal-link <app> Verify Command-click of a terminal link in a signed Cate app\n\
  test-native --desktop-terminal-keyboard <app> Verify actual Kitty press and release bytes in a signed Cate terminal\n\
  test-native --desktop-terminal-ime Verify AppKit marked-text callbacks on a terminal canvas\n\
  test-native --desktop-terminal-fit <app> Verify a native window resize preserves the PTY grid until Fit Terminal\n\
  test-native --desktop-terminal-continue <app> Verify Continue in Shell preserves command output and delivers exact PTY input\n\
  test-native --desktop-agent-resume <app> Resume an authenticated Codex fixture through the terminal control\n\
  test-native --desktop-agent-resume-restart <app> Resume a verified Codex session in a replacement engine\n\
  test-native --desktop-pi-resume-restart <app> Resume pinned Pi in a replacement engine with isolated CATE_TEST_PI inputs\n\
  test-native --desktop-repository <app> Verify staged and working diffs in signed Cate\n\
  test-native --desktop-repository-history <app> Verify primary and adopted checkout commit diffs in signed Cate\n\
  test-native --desktop-worktree-integration <app> Verify merge and update in signed Cate\n\
  test-native --desktop-canvas-worktrees <app> Open a terminal in an adopted worktree from the canvas toolbar\n\
  test-native --desktop-files-search-groups <app> Check grouped Files content results in signed Cate\n\
  test-native --desktop-files <app> Browse, edit, save, and drop fixture files in signed Cate\n\
  test-native --desktop-pdf <app> Verify native PDF pixels, wheel scrolling, and Browse Files in Cate\n\
  test-native --desktop-file-drop <app> Verify a native file drop onto a directory row in signed Cate\n\
  test-native --desktop-canvas-drop <app> Verify a native file drop opening a Files panel on the canvas\n\
  test-native --desktop-editor-conflict <app> Verify Reload and Keep Draft against real disk conflicts in signed Cate\n\
  test-native --desktop-editor-clients <app> Verify live draft convergence and continued saving in two signed Cate clients\n\
  test-native --desktop-markdown-preview <app> Verify Canvas Markdown fence copying and scrollbar drags in signed Cate\n\
  test-native --desktop-browser-library <app> Exercise bookmark and history controls in signed Cate\n\
  test-native --desktop-browser-panel <app> Verify visible routed browser pixels in signed Cate\n\
  test-native --desktop-browser-panel-dev <app> Verify the routed Browser in a private Cate Dev run\n\
  test-native --desktop-browser-wheel-routing <app> Verify diagonal Canvas panning after Editor focus in Cate Dev\n\
  test-native --desktop-browser-title-drag <app> Drag a live Browser by its title bar and submit a form\n\
  test-native --desktop-browser-address-drag <app> Verify a blank Browser title drag leaves the address unfocused\n\
  test-native --desktop-browser-tab-close <app> Verify physical clicks close exactly one Browser tab\n\
  test-native --desktop-browser-concurrent <app> Verify live canvas and detached Browser panels\n\
  dev --headless --fresh        Run the real engine in an isolated disposable run in the foreground\n\
  dev --native --fresh [--watch] [--trust] Run an ad-hoc-signed macOS desktop and the real engine in a disposable run;\n\
                                --trust pre-trusts only the run's own project\n\
  dev --native --profile [--watch] [--trust] Same, in the persistent isolated profile run 00000000 so settings\n\
                                and canvas state survive restarts (never HOME); clean --run 00000000 resets it\n\
  stop-dev --run <id>           Request an ordered stop of one owned development run\n\
  clean --run <id>              Remove one stopped development run\n\
  package --output-root <dir> (--derive-build-id | --build-id <id>)  Build a signed-for-testing macOS release candidate\n\
  release-gate <candidate>      Verify a candidate and require Developer ID, notarization, production key and publication\n\
  prepare-engine-release        Stage native engine assets for offline signing; see development docs\n\
  archive-engine-release        Assemble the native engine archive for offline signing\n\
  verify-engine-archive         Verify a signed engine archive and its staged native executables\n\
  prepare-engine-feed           Prepare a verified archive's channel entry for offline signing\n\
  verify-engine-feed            Verify a signed channel entry against its native engine archive\n\
  install-engine-archive        Verify and install a signed Unix engine archive\n\
  retire-engine-archive         Retire a Unix build using its verified archive\n\
  verify-engine-release         Verify signed binary/metadata on its native host; see development docs\n\
  retire-engine-release         Retire one unused signed build from a lease-managed Unix installation root\n\
  prune-engine-releases         Retire unused signed builds while keeping the selected build and pins\n\
  architecture [--target <triple>] Validate resolved production graph and features\n\
  perf --terminal-screen        Measure release screen redraw, echo, and scroll projection\n\
  perf --terminal-pty           Measure the admitted eight-view native PTY lifecycle\n\
  perf --resources              Measure release runtime memory, CPU and idle wakeups\n\
  perf --resources --desktop    Measure the release desktop, runtime and browser host on panel workloads\n\
  assets --check [--require-complete] Verify asset digests/licenses and optional release completeness\n\
  assets --check-pdf <stage>     Verify the pinned offline PDF.js asset stage\n\
  skills-index --sources <path> --candidates <path> Write a curated JSON index to stdout\n\
  skills-index --sources <path> --candidates <path> --discover <path> --generated-at <UTC timestamp> Discover public GitHub sources and write the validated index\n\
  skills-index --sources <path> --checkout <path> --discover <path> --generated-at <UTC timestamp> Discover local first-party and public GitHub skills\n\
  inventory [--require-complete] Check legacy test inventory and optional replacement completeness\n\
  Other design tasks are reserved and fail explicitly until implemented."
    );
}

fn dispatch(task: &str, native_args: &[OsString]) -> Result {
    if task == "test-native"
        && let [flag, bundle] = native_args
        && (flag == "--desktop-workspace"
            || flag == "--desktop-warnings"
            || flag == "--desktop-terminal"
            || flag == "--desktop-terminal-mouse"
            || flag == "--desktop-terminal-link"
            || flag == "--desktop-terminal-keyboard"
            || flag == "--desktop-terminal-fit"
            || flag == "--desktop-terminal-continue"
            || flag == "--desktop-workspace-history"
            || flag == "--desktop-runtime-lifecycle"
            || flag == "--desktop-remote-picker"
            || flag == "--desktop-agent-resume"
            || flag == "--desktop-agent-resume-restart"
            || flag == "--desktop-pi-resume-restart"
            || flag == "--desktop-repository"
            || flag == "--desktop-repository-history"
            || flag == "--desktop-worktree-integration"
            || flag == "--desktop-canvas-worktrees"
            || flag == "--desktop-files-search-groups"
            || flag == "--desktop-files"
            || flag == "--desktop-pdf"
            || flag == "--desktop-file-drop"
            || flag == "--desktop-canvas-drop"
            || flag == "--desktop-editor-conflict"
            || flag == "--desktop-editor-clients"
            || flag == "--desktop-markdown-preview"
            || flag == "--desktop-browser-library"
            || flag == "--desktop-browser-panel"
            || flag == "--desktop-browser-panel-dev"
            || flag == "--desktop-browser-wheel-routing"
            || flag == "--desktop-browser-title-drag"
            || flag == "--desktop-browser-address-drag"
            || flag == "--desktop-browser-tab-close"
            || flag == "--desktop-browser-concurrent"
            || flag == "--desktop-engine-recovery"
            || flag == "--desktop-power"
            || flag == "--desktop-skill-sources"
            || flag == "--desktop-review"
            || flag == "--desktop-relations"
            || flag == "--desktop-dock"
            || flag == "--desktop-shell"
            || flag == "--desktop-app-shell"
            || flag == "--desktop-runtime-mismatch"
            || flag == "--gpui-probe"
            || flag == "--gpui-input"
            || flag == "--desktop"
            || flag == "--desktop-input")
    {
        #[cfg(target_os = "macos")]
        return if flag == "--desktop-workspace" || flag == "--desktop-terminal" {
            native_window::verify_workspace(Path::new(bundle), flag == "--desktop-terminal")
        } else if flag == "--desktop-warnings" {
            native_window::verify_warnings(Path::new(bundle))
        } else if flag == "--desktop-workspace-history" {
            native_window::verify_workspace_history(Path::new(bundle))
        } else if flag == "--desktop-remote-picker" {
            native_window::verify_remote_picker(Path::new(bundle))
        } else if flag == "--desktop-runtime-lifecycle" {
            native_window::verify_runtime_lifecycle(Path::new(bundle))
        } else if flag == "--desktop-terminal-mouse" {
            native_window::verify_terminal_mouse(Path::new(bundle))
        } else if flag == "--desktop-terminal-link" {
            native_window::verify_terminal_link(Path::new(bundle))
        } else if flag == "--desktop-terminal-keyboard" {
            native_window::verify_terminal_keyboard(Path::new(bundle))
        } else if flag == "--desktop-terminal-fit" {
            native_window::verify_terminal_fit(Path::new(bundle))
        } else if flag == "--desktop-terminal-continue" {
            native_window::verify_terminal_continuation(Path::new(bundle))
        } else if flag == "--desktop-pi-resume-restart" {
            native_window::verify_pi_agent_resume(Path::new(bundle))
        } else if flag == "--desktop-agent-resume" || flag == "--desktop-agent-resume-restart" {
            native_window::verify_agent_resume(
                Path::new(bundle),
                flag == "--desktop-agent-resume-restart",
            )
        } else if flag == "--desktop-repository"
            || flag == "--desktop-repository-history"
            || flag == "--desktop-worktree-integration"
            || flag == "--desktop-canvas-worktrees"
        {
            use native_window::RepositoryMode;
            let mode = if flag == "--desktop-repository-history" {
                RepositoryMode::History
            } else if flag == "--desktop-worktree-integration" {
                RepositoryMode::WorktreeIntegration
            } else if flag == "--desktop-canvas-worktrees" {
                RepositoryMode::CanvasWorktrees
            } else {
                RepositoryMode::Review
            };
            native_window::verify_repository(Path::new(bundle), mode)
        } else if flag == "--desktop-files-search-groups" {
            native_window::verify_file_search_groups(Path::new(bundle))
        } else if flag == "--desktop-files" || flag == "--desktop-editor-conflict" {
            native_window::verify_files(Path::new(bundle), flag == "--desktop-editor-conflict")
        } else if flag == "--desktop-file-drop" || flag == "--desktop-canvas-drop" {
            native_window::verify_file_drop(Path::new(bundle), flag == "--desktop-canvas-drop")
        } else if flag == "--desktop-pdf" {
            native_window::verify_pdf(Path::new(bundle))
        } else if flag == "--desktop-editor-clients" {
            native_window::verify_editor_clients(Path::new(bundle))
        } else if flag == "--desktop-markdown-preview" {
            native_window::verify_markdown_preview(Path::new(bundle))
        } else if flag == "--desktop-browser-library" {
            native_window::verify_browser_library(Path::new(bundle))
        } else if flag == "--desktop-browser-panel" {
            native_window::verify_browser_panel(Path::new(bundle))
        } else if flag == "--desktop-browser-panel-dev" {
            native_window::verify_browser_panel_dev(Path::new(bundle))
        } else if flag == "--desktop-browser-wheel-routing" {
            native_window::verify_browser_wheel_routing(Path::new(bundle))
        } else if flag == "--desktop-browser-title-drag" {
            native_window::verify_browser_title_drag(Path::new(bundle))
        } else if flag == "--desktop-browser-address-drag" {
            native_window::verify_browser_address_drag(Path::new(bundle))
        } else if flag == "--desktop-browser-tab-close" {
            native_window::verify_browser_tab_close(Path::new(bundle))
        } else if flag == "--desktop-browser-concurrent" {
            native_window::verify_browser_concurrent(Path::new(bundle))
        } else if flag == "--desktop-engine-recovery" {
            native_window::verify_engine_recovery(Path::new(bundle))
        } else if flag == "--desktop-power" {
            native_window::verify_power(Path::new(bundle))
        } else if flag == "--desktop-skill-sources" {
            native_window::verify_skill_sources(Path::new(bundle))
        } else if flag == "--desktop-review" {
            native_window::verify_review(Path::new(bundle))
        } else if flag == "--desktop-relations" {
            native_window::verify_relations(Path::new(bundle))
        } else if flag == "--desktop-dock" {
            native_window::verify_dock(Path::new(bundle))
        } else if flag == "--desktop-shell" {
            native_window::verify_shell(Path::new(bundle))
        } else if flag == "--desktop-app-shell" {
            native_window::verify_app_shell(Path::new(bundle))
        } else if flag == "--desktop-runtime-mismatch" {
            native_window::verify_runtime_mismatch(Path::new(bundle))
        } else if flag == "--desktop" || flag == "--desktop-input" {
            native_window::verify_desktop(Path::new(bundle), flag == "--desktop-input")
        } else {
            native_window::verify(Path::new(bundle), flag == "--gpui-input")
        };
        #[cfg(not(target_os = "macos"))]
        {
            let _ = bundle;
            return Err("the native window probe requires a macOS graphical runner".into());
        }
    }
    match task {
        "assemble-desktop" => return desktop_bundle::assemble(native_args),
        "desktop-app-update" => return desktop_bundle::app_update(native_args),
        "archive-engine-release" => return release::archive(native_args),
        "verify-engine-archive" => return release::verify_archive(native_args),
        "prepare-engine-feed" => return release::prepare_feed(native_args),
        "verify-engine-feed" => return release::verify_feed(native_args),
        "install-engine-archive" => return release::install_archive(native_args),
        "retire-engine-archive" => return release::retire_archive(native_args),
        "prepare-engine-release" => return release::prepare(native_args),
        "verify-engine-release" => return release::verify(native_args),
        "retire-engine-release" => return release::retire(native_args),
        "prune-engine-releases" => return release::prune(native_args),
        "skills-index" => return skills_index::run(native_args),
        _ => {}
    }
    let args = native_args
        .iter()
        .map(|arg| {
            arg.to_str()
                .map(str::to_owned)
                .ok_or("this task requires UTF-8 arguments")
        })
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let args = args.as_slice();
    match task {
        #[cfg(unix)]
        "dev" if args == ["--headless", "--fresh"] => dev::start(),
        #[cfg(target_os = "macos")]
        "dev" if let Some((watch, trust, profile)) = dev_native_flags(args) => dev::start_native(watch, trust, profile),
        #[cfg(not(target_os = "macos"))]
        "dev" if dev_native_flags(args).is_some() => Err("native development requires macOS".into()),
        #[cfg(unix)]
        "stop-dev" => dev::stop(args),
        #[cfg(unix)]
        "clean" => dev::clean(args),
        #[cfg(not(unix))]
        "stop-dev" | "clean" => Err("development run lifecycle requires Unix".into()),
        "doctor" => doctor::check(args),
        "setup" if args.is_empty() => setup(),
        "build" => building::build(building::BuildScope::Workspace, args),
        "build-engine" => building::build(building::BuildScope::Engine, args),
        "build-desktop" => building::build(building::BuildScope::Desktop, args),
        #[cfg(target_os = "macos")]
        "browser-host-notices" => building::browser_host_notices(args),
        "build-id" if args.is_empty() => {
            println!("{}", build_identity::derive(&root())?);
            Ok(())
        }
        "check" => check(target_arg(args)?.as_deref()),
        "architecture" => architecture::check(target_arg(args)?.as_deref()),
        "test" if args.is_empty() => testing::run(),
        "test" => match args {
            [package_flag, package, kind, target, rest @ ..]
                if package_flag == "--package" && (kind == "--test" || kind == "--bin") =>
            {
                let (features, filter) = match rest {
                    [flag, features, filter @ ..] if flag == "--features" => (Some(features), filter),
                    filter => (None, filter),
                };
                if filter.first().is_none_or(|separator| separator == "--") {
                    test_target(package, kind, target, features, filter)
                } else {
                    Err(TEST_USAGE.into())
                }
            }
            _ => Err(TEST_USAGE.into()),
        },
        #[cfg(target_os = "macos")]
        "test-native" if args == ["--bonjour"] => testing::bonjour(),
        #[cfg(not(target_os = "macos"))]
        "test-native" if args == ["--bonjour"] => Err("the Bonjour fixture requires macOS".into()),
        #[cfg(target_os = "macos")]
        "test-native" if args == ["--desktop-terminal-ime"] => testing::terminal_ime(),
        #[cfg(not(target_os = "macos"))]
        "test-native" if args == ["--desktop-terminal-ime"] => Err("the terminal IME probe requires macOS".into()),
        "coverage" => coverage::run(args),
        "test-e2e" => testing::e2e(args),
        "test-installed-agents" => testing::installed_agents(args),
        "test-update" => testing::update(args),
        #[cfg(unix)]
        "perf" if args == ["--resources"] => resources::run(),
        #[cfg(target_os = "macos")]
        "perf" if args == ["--resources", "--desktop"] => resources::run_desktop(),
        "perf" => testing::terminal_performance(args),
        "package" => release::package(args),
        "release-gate" => release::release_gate(args),
        "assets" if args == ["--check"] || args == ["--check", "--require-complete"] => assets::check(args.len() == 2),
        "assets" if matches!(args, [flag, _] if flag == "--check-pdf") => assets::check_pdf(std::path::Path::new(&args[1])),
        "inventory" if args.is_empty() || args == ["--require-complete"] => assets::inventory(!args.is_empty()),
        "help" | "--help" | "-h" if args.is_empty() => { help(); Ok(()) }
        "dev" | "test-native" |
        "test-live-agents" | "test-public-sites" | "test-mobile" | "build-mobile" |
        "update-goldens" =>
            Err(format!("{task} is specified but not implemented in the bootstrap scaffold; see docs/setup-status.md").into()),
        _ => Err(format!("unknown task or invalid arguments: {task} {}; use cargo xtask help", args.join(" ")).into()),
    }
}

/// `dev --native --fresh` or `dev --native --profile`, followed by `--watch`
/// and/or `--trust`, each at most once: (watch, trust, profile).
fn dev_native_flags(args: &[String]) -> Option<(bool, bool, bool)> {
    let [native, run, flags @ ..] = args else {
        return None;
    };
    let profile = match run.as_str() {
        "--fresh" => false,
        "--profile" => true,
        _ => return None,
    };
    if native != "--native" {
        return None;
    }
    let watch = flags.iter().filter(|flag| *flag == "--watch").count();
    let trust = flags.iter().filter(|flag| *flag == "--trust").count();
    (watch <= 1 && trust <= 1 && watch + trust == flags.len()).then_some((
        watch == 1,
        trust == 1,
        profile,
    ))
}

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let task = args
        .first()
        .map(|arg| arg.to_str().unwrap_or("<invalid-task>"))
        .unwrap_or("help");
    let start = Instant::now();
    let result = dispatch(task, args.get(1..).unwrap_or_default());
    if let Err(error) = &result {
        eprintln!("xtask: {error}");
    }
    // Always retain a small machine-readable summary, including on task failures.
    let summary = serde_json::json!({"task": task, "success": result.is_ok(), "elapsed_ms": start.elapsed().as_millis(), "error": result.as_ref().err().map(ToString::to_string)});
    if let Err(error) = fs::create_dir_all(root().join("reports"))
        .and_then(|()| fs::write(root().join("reports/last-task.json"), summary.to_string()))
    {
        eprintln!("xtask: cannot write task summary: {error}");
        return ExitCode::FAILURE;
    }
    if result.is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

#[cfg(test)]
mod tests {
    use super::dev_native_flags;

    fn flags(args: &[&str]) -> Option<(bool, bool, bool)> {
        dev_native_flags(&args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>())
    }

    #[test]
    fn native_dev_runs_are_fresh_or_the_persistent_profile() {
        assert_eq!(flags(&["--native", "--fresh"]), Some((false, false, false)));
        assert_eq!(
            flags(&["--native", "--profile", "--trust", "--watch"]),
            Some((true, true, true))
        );
        assert_eq!(flags(&["--native"]), None);
        assert_eq!(flags(&["--native", "--profile", "--fresh"]), None);
        assert_eq!(flags(&["--native", "--fresh", "--trust", "--trust"]), None);
    }
}
