use crate::root;
use crate::{Result, building::binaries, cargo};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[cfg(target_os = "macos")]
pub(crate) fn terminal_ime() -> Result {
    const PROBE: &str = "terminal-ime-probe";
    let mut build = cargo();
    build.args([
        "build",
        "-p",
        "cate-desktop",
        "--example",
        PROBE,
        "--features",
        "e2e,native-ui",
    ]);
    let artifact = crate::building::executables(build, None, "example", &[PROBE])?
        .remove(PROBE)
        .ok_or("Cargo did not report the terminal IME probe")?;
    let fixture_env = native_fixtures(&root(), None, false)?;
    let _console = crate::native_console::acquire()?;
    let evidence = crate::output(std::process::Command::new(artifact).envs(fixture_env))?;
    for receipt in [
        "AppKit marked text sent no bytes, the live PTY received one exact UTF-8 commit, and a retired terminal discarded its commit",
        "AppKit marked text in the editor sent no draft, committed one exact draft, and a canceled composition left the text unchanged",
    ] {
        if !evidence.lines().any(|line| line == receipt) {
            return Err("the AppKit IME fixture exited without recording a completed run".into());
        }
        println!("{receipt}");
    }
    Ok(())
}

#[cfg(target_os = "macos")]
pub(crate) fn bonjour() -> Result {
    use std::{fs, os::unix::fs::DirBuilderExt};

    let target = root().join("target");
    fs::create_dir_all(&target)?;
    let mut nonce = [0; 16];
    cate_foundation::fill_random(&mut nonce)?;
    let scratch = target.join(format!("bonjour-{:032x}", u128::from_le_bytes(nonce)));
    fs::DirBuilder::new().mode(0o700).create(&scratch)?;
    let helper = scratch.join("cate-bonjour");
    let result =
        crate::desktop_bundle::bonjour::build_helper(&helper, &scratch.join("swift-cache"), None)
            .and_then(|()| {
                crate::run(cargo().env("CATE_TEST_BONJOUR", &helper).args([
                    "test",
                    "--locked",
                    "-p",
                    "cate-transport",
                    "--test",
                    "bonjour",
                    "--",
                    "--ignored",
                ]))
            })
            .and_then(|()| {
                crate::run(cargo().env("CATE_TEST_BONJOUR", &helper).args([
                    "test",
                    "--locked",
                    "-p",
                    "cate-engine",
                    "--test",
                    "direct_runtime",
                    "--",
                    "--ignored",
                    "--exact",
                    "manual_host::managed_direct_publishes_and_withdraws_its_bonjour_endpoint",
                    "desktop_join::paired_desktop_reopens_after_bonjour_address_changes",
                ]))
            });
    let cleanup = fs::remove_dir_all(scratch);
    result?;
    cleanup?;
    Ok(())
}

pub(crate) fn terminal_performance(args: &[String]) -> Result {
    use std::{fs, io::Write};

    let usage = "expected cargo xtask perf --terminal-screen or --terminal-pty";
    let [workload] = args else {
        return Err(usage.into());
    };
    let (target, test, marker, count, name) = match workload.as_str() {
        "--terminal-screen" => (
            &["--lib"][..],
            "terminal_screen::tests::screen_delta_measurements_cover_redraw_echo_and_scroll_without_byte_replay",
            "SCREEN_MEASUREMENTS=",
            6,
            "screen",
        ),
        "--terminal-pty" if cfg!(unix) => (
            &["--test", "trusted_processes"][..],
            "native_client_consumes_eight_screen_feeds_with_shared_workspace_traffic",
            "PTY_MEASUREMENTS=",
            4,
            "pty",
        ),
        "--terminal-pty" => return Err("the native PTY workload requires Unix".into()),
        _ => return Err(usage.into()),
    };
    let stdout = crate::output(
        cargo()
            .args(["test", "--locked", "--release", "-p", "cate-engine"])
            .args(target)
            .args([test, "--", "--exact", "--nocapture"]),
    )?;
    let mut samples = stdout
        .lines()
        .filter_map(|line| line.split_once(marker).map(|(_, data)| data));
    let measurements: Vec<serde_json::Value> =
        serde_json::from_str(samples.next().ok_or("terminal measurements missing")?)?;
    if samples.next().is_some()
        || measurements.len() != count
        || measurements
            .iter()
            .any(|sample| sample["profile"] != "release")
    {
        return Err("expected one complete terminal release measurement".into());
    }
    let mut nonce = [0; 8];
    cate_foundation::fill_random(&mut nonce)?;
    let reports = root().join("reports");
    fs::create_dir_all(&reports)?;
    let path = reports.join(format!(
        "terminal-{name}-performance-{:016x}.json",
        u64::from_le_bytes(nonce)
    ));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    serde_json::to_writer_pretty(
        &mut file,
        &serde_json::json!({
            "host_arch": std::env::consts::ARCH,
            "host_os": std::env::consts::OS,
            "measurements": measurements,
        }),
    )?;
    file.write_all(b"\n")?;
    println!("Terminal {name} performance evidence in {}", path.display());
    Ok(())
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub(crate) fn installed_agents(args: &[String]) -> Result {
    let (tests, fixture_paths) = installed_agent_fixture(args)?;

    let mut build_cli = cargo();
    build_cli.arg("build");
    let cli = binaries(build_cli, None, &["cate-cli"], &["cate"])?
        .remove("cate")
        .ok_or("Cargo did not report the Cate hook bridge executable")?;
    let mut build = cargo();
    build.args([
        "test",
        "--no-run",
        "-p",
        "cate-engine",
        "--test",
        "provider_contracts",
    ]);
    let harness = crate::building::executables(build, None, "test", &["provider_contracts"])?
        .remove("provider_contracts")
        .ok_or("Cargo did not report the installed agent harness")?;
    let listed =
        crate::output(std::process::Command::new(&harness).args(["--list", "--format", "terse"]))?;
    for &test in tests {
        if !listed
            .lines()
            .any(|line| line.strip_suffix(": test") == Some(test))
        {
            return Err(format!("the compiled harness did not list {test}").into());
        }
        crate::run(
            std::process::Command::new(&harness)
                .args(["--ignored", "--exact", "--nocapture", test])
                .envs(fixture_paths.iter().copied())
                .env("CATE_TEST_CLI", &cli)
                .env_remove("CATE_TEST_CODEX_SHA256"),
        )?;
    }
    if let [_, agent, _, release, _, executable] = args
        && agent == "opencode"
        && release == "1.19.3"
    {
        let history = engine_library_harness()?;
        crate::run(
            std::process::Command::new("python3")
                .current_dir(root())
                .args([
                    "-B",
                    "fixtures/agents/probe-projected-opencode.py",
                    "--executable",
                ])
                .arg(executable)
                .arg("--history-test")
                .arg(history),
        )?;
    }
    Ok(())
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn engine_library_harness() -> Result<PathBuf> {
    let mut build = cargo();
    build.args(["test", "--no-run", "-p", "cate-engine", "--lib"]);
    crate::building::executables(build, None, "lib", &["cate_engine"])?
        .remove("cate_engine")
        .ok_or_else(|| "Cargo did not report the engine library test executable".into())
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
type InstalledAgentFixture<'a> = (&'static [&'static str], Vec<(&'static str, &'a str)>);

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn installed_agent_fixture(args: &[String]) -> Result<InstalledAgentFixture<'_>> {
    const CLAUDE_TESTS: &[&str] = &[
        "installed_claude::installed_claude_reports_an_authenticated_model_turn",
        "installed_claude::installed_claude_records_its_native_edit",
        "installed_claude::installed_claude_records_its_sub_agent_edit",
        "installed_claude::installed_claude_resumes_across_a_runtime_restart",
        "installed_claude::installed_claude_interrupts_an_interactive_turn",
        "installed_claude::installed_claude_advances_its_queue_after_escape_during_a_streamed_answer",
        "installed_claude::installed_claude_publishes_its_native_conversation_title",
    ];
    const CODEX_TESTS: &[&str] = &[
        "installed_codex::macos::installed_codex_resumes_a_sandboxed_fixture_thread",
        "installed_codex::macos::authenticated::installed_codex_authenticates_its_native_session_hook",
        "installed_codex::macos::authenticated::edits::installed_codex_records_its_native_edit",
        "installed_codex::macos::approval::installed_codex_resolves_its_approval_configuration",
        "installed_codex::macos::authenticated::interactive::installed_codex_accepts_typed_control_c_and_keeps_its_interactive_session",
        "installed_codex::macos::bootstrap::installed_codex_remote_bootstrap_failure_returns_to_the_manual_shell",
        "installed_codex::macos::bootstrap::installed_codex_remote_bootstrap_failure_exits_the_direct_native_pty",
        "installed_codex::macos::bootstrap::installed_codex_startup_update_completes_and_returns_to_the_manual_shell",
        "installed_codex::macos::bootstrap::installed_codex_startup_update_interrupt_returns_to_the_manual_shell",
        "installed_codex::macos::bootstrap::installed_codex_startup_update_completes_and_exits_the_direct_native_pty",
        "installed_codex::macos::auth_cli::installed_codex_switches_between_local_subscription_and_api_credentials",
        "installed_codex::macos::auth_cli::installed_codex_recognizes_login_flags_and_reports_its_isolated_signed_out_home",
    ];
    const PI_TESTS: &[&str] = &[
        "installed_pi::installed_pi_authenticates_its_native_session_hook",
        "installed_pi::setup_login::installed_pi_setup_accepts_login_text_without_submitting_or_contacting_a_model",
        "installed_pi::attachments::installed_pi_delivers_a_queued_attachment_for_its_exact_turn",
        "installed_pi::compaction::installed_pi_keeps_manual_compaction_busy_and_recovers_after_success_and_failure",
        "installed_pi::edits::installed_pi_records_its_native_edits",
        "installed_pi::opt_out::installed_pi_runs_without_the_bridge_outside_cate_with_hooks_off_and_before_project_approval",
        "installed_pi::reload::installed_pi_reloads_its_extension_and_keeps_native_session_until_process_exit",
        "installed_pi::retry::installed_pi_keeps_one_busy_turn_across_recovered_and_exhausted_retries",
    ];
    const OPENCODE_TESTS: &[&str] = &[
        "installed_opencode::installed_opencode_reports_a_native_model_turn",
        "installed_opencode::installed_opencode_continues_an_interactive_conversation",
        "installed_opencode::installed_opencode_delivers_a_queued_attachment_for_its_exact_turn",
        "installed_opencode::installed_opencode_interrupts_an_interactive_turn",
        "installed_opencode::installed_opencode_resumes_across_a_runtime_restart",
        "installed_opencode::edits::installed_opencode_records_its_native_edit",
        "installed_opencode::projected::installed_opencode_exposes_live_usage_from_projected_session",
    ];
    let [agent_flag, agent, release_flag, release, paths @ ..] = args else {
        return Err("expected --agent followed by --release and explicit fixture paths".into());
    };
    match (agent_flag.as_str(), agent.as_str(), release_flag.as_str(), paths) {
        ("--agent", "claude", "--release", [flag, executable]) if flag == "--executable" => {
            let pins: serde_json::Value = serde_json::from_str(include_str!(
                "../../fixtures/agents/installed-claude-macos-arm64.json"
            ))?;
            if !pins[release]["executable_sha256"].is_string() {
                return Err(format!("Claude Code release {release} has no checked-in arm64 macOS fixture pin").into());
            }
            let executable_path = Path::new(executable);
            if !executable_path.is_absolute() || !executable_path.is_file() {
                return Err("supply an explicit, absolute path to the Claude Code executable".into());
            }
            Ok((
                CLAUDE_TESTS,
                vec![
                    ("CATE_TEST_CLAUDE", executable),
                    ("CATE_TEST_CLAUDE_RELEASE", release),
                ],
            ))
        }
        ("--agent", "codex", "--release", [flag, executable]) if flag == "--executable" => {
            let pins: serde_json::Value = serde_json::from_str(include_str!(
                "../../fixtures/agents/installed-codex-macos-arm64.json"
            ))?;
            if !pins[release]["executable_sha256"].is_string() {
                return Err(format!(
                    "Codex release {release} has no checked-in arm64 macOS fixture pin"
                )
                .into());
            }
            let executable_path = Path::new(executable);
            if !executable_path.is_absolute() || !executable_path.is_file() {
                return Err(
                    "supply an explicit, absolute path to the installed Codex executable".into(),
                );
            }
            Ok((
                CODEX_TESTS,
                vec![
                    ("CATE_TEST_CODEX", executable),
                    ("CATE_TEST_CODEX_RELEASE", release),
                ],
            ))
        }
        ("--agent", "pi", "--release", [node_flag, node, package_flag, package])
            if node_flag == "--node" && package_flag == "--package-root" =>
        {
            let pins: serde_json::Value = serde_json::from_str(include_str!(
                "../../fixtures/agents/installed-pi-macos-arm64.json"
            ))?;
            if !pins[release]["node_executable_sha256"].is_string()
                || !pins[release]["node_modules_sha256"].is_string()
            {
                return Err(
                    format!("Pi release {release} has no checked-in arm64 macOS fixture pin")
                        .into(),
                );
            }
            let node_path = Path::new(node);
            let package_path = Path::new(package);
            if !node_path.is_absolute()
                || !node_path.is_file()
                || !package_path.is_absolute()
                || !package_path.is_dir()
            {
                return Err("supply absolute paths to the Pi fixture's Node binary and package root".into());
            }
            Ok((
                PI_TESTS,
                vec![
                    ("CATE_TEST_PI_NODE", node),
                    ("CATE_TEST_PI_INSTALL", package),
                    ("CATE_TEST_PI_RELEASE", release),
                ],
            ))
        }
        ("--agent", "opencode", "--release", [flag, executable]) if flag == "--executable" => {
            let pins: serde_json::Value = serde_json::from_str(include_str!(
                "../../fixtures/agents/installed-opencode-macos-arm64.json"
            ))?;
            if !pins[release]["executable_sha256"].is_string() {
                return Err(format!("OpenCode release {release} has no checked-in arm64 macOS fixture pin").into());
            }
            let executable_path = Path::new(executable);
            if !executable_path.is_absolute() || !executable_path.is_file() {
                return Err("supply an explicit, absolute path to the installed OpenCode executable".into());
            }
            Ok((
                OPENCODE_TESTS,
                vec![
                    ("CATE_TEST_OPENCODE", executable),
                    ("CATE_TEST_OPENCODE_RELEASE", release),
                ],
            ))
        }
        _ => Err("expected Claude, Codex, or OpenCode --executable <path>, or Pi --node <path> --package-root <path>, after the agent and release flags".into()),
    }
}

#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
pub(crate) fn installed_agents(_: &[String]) -> Result {
    Err("the pinned installed provider fixtures require arm64 macOS".into())
}

pub(crate) fn run() -> Result {
    let fixture_env = native_fixtures(&root(), None, true)?;
    #[cfg(unix)]
    let fixture_env = {
        let mut fixtures = fixture_env;
        fixtures.insert("CATE_TEST_REVIEW_HISTORY_SEED", review_history_seed(None)?);
        fixtures
    };
    crate::run(
        cargo()
            .args(["test", "--locked", "--workspace"])
            .env("CATE_BUILD_ID", "cate-test-fixture")
            .envs(fixture_env),
    )
}

#[cfg(unix)]
pub(crate) fn review_history_seed(isolated_target: Option<&Path>) -> Result<PathBuf> {
    let mut build = cargo();
    build.args([
        "test",
        "--no-run",
        "-p",
        "cate-engine",
        "--test",
        "trusted_processes",
    ]);
    if let Some(target) = isolated_target {
        isolated_fixture_build(&mut build, target);
    }
    let harness = crate::building::executables(
        build,
        Some("cate-test-fixture"),
        "test",
        &["trusted_processes"],
    )?
    .remove("trusted_processes")
    .ok_or("Cargo did not report the Review fixture producer")?;
    preserve_fixture(harness)
}

pub(crate) fn update(args: &[String]) -> Result {
    if let [flag, scenario, previous, candidate] = args
        && flag == "--scenario"
        && scenario == "welcome-restart"
    {
        return crate::desktop_bundle::test_welcome_restart(
            Path::new(previous),
            Path::new(candidate),
        );
    }
    if matches!(args, [flag, scenario] if flag == "--scenario" && scenario == "packaged-app-recovery")
    {
        return crate::desktop_bundle::test_app_update();
    }
    #[cfg(not(unix))]
    {
        let _ = args;
        return Err("engine update recovery requires the Unix native runtime fixture".into());
    }
    #[cfg(unix)]
    {
        let case = match args {
            [flag, scenario] if flag == "--scenario" => match scenario.as_str() {
                "engine-feed-recovery" => {
                    "selected_workspace_automatically_updates_only_an_older_sole_connection"
                }
                "engine-activation-recovery" => {
                    "failed_engine_activation_can_restore_the_reviewed_previous_selection"
                }
                _ => return Err("unknown engine update recovery scenario".into()),
            },
            _ => {
                return Err(
                    "expected --scenario <engine-feed-recovery|engine-activation-recovery|packaged-app-recovery>".into(),
                );
            }
        };
        let workspace = root();
        let target =
            workspace.join(std::env::var_os("CARGO_TARGET_DIR").unwrap_or_else(|| "target".into()));
        let previous = older_fixture_engine(&workspace, &target, false, "update-source", false)?;
        let mut fixtures = native_fixtures(&workspace, None, false)?;
        fixtures.insert("CATE_TEST_UPDATE_SOURCE_ENGINE", previous);
        fixtures.insert(
            "CATE_TEST_UPDATE_SOURCE_VERSION",
            UPDATE_SOURCE_VERSION.into(),
        );
        let mut build = cargo();
        build.args([
            "test",
            "--no-run",
            "-p",
            "cate-desktop",
            "--test",
            "local_workspace",
        ]);
        let harness = crate::building::executables(
            build,
            Some("cate-test-fixture"),
            "test",
            &["local_workspace"],
        )?
        .remove("local_workspace")
        .ok_or("Cargo did not report the engine update harness")?;
        let listed = crate::output(
            std::process::Command::new(&harness)
                .args(["--list", "--format", "terse", "--exact", case]),
        )?;
        if !listed
            .lines()
            .any(|line| line.strip_suffix(": test") == Some(case))
        {
            return Err("engine update recovery test is missing from the compiled harness".into());
        }
        crate::run(
            std::process::Command::new(harness)
                .args(["--exact", case])
                .envs(fixtures),
        )
    }
}

pub(crate) fn native_fixtures(
    workspace: &Path,
    isolated_target: Option<&Path>,
    older: bool,
) -> Result<BTreeMap<&'static str, PathBuf>> {
    let mut fixture_env = BTreeMap::new();
    #[cfg(unix)]
    if older {
        let target = isolated_target
            .map(Path::to_path_buf)
            .unwrap_or_else(|| workspace.join("target"));
        fixture_env.insert(
            "CATE_TEST_UPDATE_SOURCE_ENGINE",
            older_fixture_engine(
                workspace,
                &target,
                isolated_target.is_some(),
                "update-source",
                false,
            )?,
        );
        fixture_env.insert(
            "CATE_TEST_REPAIR_SOURCE_ENGINE",
            older_fixture_engine(
                workspace,
                &target,
                isolated_target.is_some(),
                "repair-source",
                true,
            )?,
        );
        fixture_env.insert(
            "CATE_TEST_UPDATE_SOURCE_VERSION",
            UPDATE_SOURCE_VERSION.into(),
        );
    }
    #[cfg(not(unix))]
    let _ = older;
    let mut command = cargo();
    command
        .args(["build", "--manifest-path"])
        .arg(workspace.join("Cargo.toml"));
    if let Some(target) = isolated_target {
        isolated_fixture_build(&mut command, target);
    }
    let mut executables = binaries(
        command,
        Some("cate-test-fixture"),
        &["cate-engine", "cate-cli", "cate-connect"],
        &["cate-engine", "cate", "cate-connect"],
    )?;
    fixture_env.insert(
        "CATE_TEST_CONNECT",
        preserve_fixture(
            executables
                .remove("cate-connect")
                .ok_or("Cargo did not report a Cate Connect executable")?,
        )?,
    );
    fixture_env.insert(
        "CATE_TEST_ENGINE",
        preserve_fixture(
            executables
                .remove("cate-engine")
                .ok_or("Cargo did not report an engine executable")?,
        )?,
    );
    fixture_env.insert(
        "CATE_TEST_CLI",
        preserve_fixture(
            executables
                .remove("cate")
                .ok_or("Cargo did not report a CLI executable")?,
        )?,
    );
    Ok(fixture_env)
}

/// Copy a fixture executable beside itself so a later build of the same
/// binary without the fixture build identity, for example another `cargo test`
/// in a shared target directory, cannot replace it while tests run.
fn preserve_fixture(source: PathBuf) -> Result<PathBuf> {
    let name = source
        .file_stem()
        .and_then(|name| name.to_str())
        .ok_or("non-UTF-8 fixture executable name")?;
    let preserved = source.with_file_name(format!(
        "{name}-test-fixture{}",
        std::env::consts::EXE_SUFFIX
    ));
    copy_changed(&source, &preserved)?;
    Ok(preserved)
}

/// Leaves an equal file alone: macOS checks each new program for malware
/// before its first start, and every other start waits for that.
fn copy_changed(from: &Path, to: &Path) -> Result {
    let same = to.is_file()
        && std::fs::metadata(from)?.len() == std::fs::metadata(to)?.len()
        && digest(from)? == digest(to)?;
    if !same {
        std::fs::copy(from, to)?;
    }
    Ok(())
}

fn digest(file: &Path) -> Result<[u8; 32]> {
    Ok(cate_foundation::sha256_reader(std::fs::File::open(file)?)?.1)
}

fn isolated_fixture_build(command: &mut std::process::Command, target: &Path) {
    command
        .arg("--target-dir")
        .arg(target)
        .env("CARGO_BUILD_BUILD_DIR", target)
        .env("CARGO_ENCODED_RUSTFLAGS", "");
}

pub(crate) fn e2e(args: &[String]) -> Result {
    const BUILD_ID: &str = "cate-e2e-fixture";
    let mut wanted = Vec::new();
    for pair in args.chunks(2) {
        match pair {
            [flag, id] if flag == "--filter" && !id.is_empty() && !id.starts_with('-') => {
                wanted.push(id.as_str());
            }
            _ => {
                return Err(
                    "expected only --filter <native scenario id>, any number of times".into(),
                );
            }
        }
    }
    let mut test_build = cargo();
    test_build.args([
        "test",
        "--no-run",
        "-p",
        "cate-desktop",
        "--features",
        if cfg!(target_os = "macos") {
            "e2e,native-ui"
        } else {
            "e2e"
        },
        "--test",
        "e2e",
    ]);
    test_build.args(["--locked"]).env("CATE_BUILD_ID", BUILD_ID);
    let (mut harness, mut app) = (BTreeMap::new(), BTreeMap::new());
    crate::building::cargo_artifacts(&mut test_build, |message| {
        crate::building::record_executable(&message, "test", &["e2e"], &mut harness)?;
        crate::building::record_executable(&message, "bin", &["cate-desktop-e2e"], &mut app)
    })?;
    let harness = harness
        .remove("e2e")
        .ok_or("Cargo did not report the native E2E harness")?;
    let app = app
        .remove("cate-desktop-e2e")
        .ok_or("Cargo did not report the driven desktop")?;
    let listed =
        crate::output(std::process::Command::new(&harness).args(["--list", "--format", "terse"]))?;
    let cases: Vec<_> = listed
        .lines()
        .filter_map(|line| line.strip_suffix(": test"))
        .collect();
    if let Some(id) = wanted.iter().find(|id| !cases.contains(id)) {
        return Err(format!("no native E2E scenario named {id}").into());
    }
    // First, as it is built in the place of the one under test.
    #[cfg(unix)]
    let older = {
        let workspace = root();
        let target =
            workspace.join(std::env::var_os("CARGO_TARGET_DIR").unwrap_or_else(|| "target".into()));
        older_fixture_engine(&workspace, &target, false, "update-source", false)?
    };
    let mut build = cargo();
    build.arg("build");
    let mut executables = binaries(
        build,
        Some(BUILD_ID),
        &["cate-engine", "cate-cli", "cate-browser", "cate-connect"],
        &["cate-engine", "cate", "cate-browser-host", "cate-connect"],
    )?;
    let engine = executables
        .remove("cate-engine")
        .ok_or("Cargo did not report the E2E engine")?;
    let cli = executables
        .remove("cate")
        .ok_or("Cargo did not report the E2E CLI")?;
    let browser = executables
        .remove("cate-browser-host")
        .ok_or("Cargo did not report the E2E browser host")?;
    let connect = executables
        .remove("cate-connect")
        .ok_or("Cargo did not report the Cate Connect service")?;
    #[cfg(target_os = "macos")]
    let pages = page_app(&app)?;
    #[cfg(not(target_os = "macos"))]
    let _ = app;
    let harness = || {
        let mut test = std::process::Command::new(&harness);
        test.arg("--test-threads=1")
            .env("CATE_E2E_ENGINE", &engine)
            .env("CATE_E2E_CLI", &cli)
            .env("CATE_E2E_BROWSER_HOST", &browser)
            .env("CATE_E2E_CONNECT", &connect);
        #[cfg(unix)]
        test.env("CATE_E2E_OLDER_ENGINE", &older);
        #[cfg(target_os = "macos")]
        test.env("CATE_E2E_PAGE_APP", &pages);
        test
    };
    #[cfg(unix)]
    return crate::e2e_output::run_shared(
        harness,
        if wanted.is_empty() { &cases } else { &wanted },
    );
    #[cfg(not(unix))]
    {
        let mut test = harness();
        if !wanted.is_empty() {
            test.arg("--exact").args(&wanted);
        }
        crate::run(&mut test)
    }
}

/// The driven desktop as a development bundle, the only app the page broker
/// serves.
#[cfg(target_os = "macos")]
fn page_app(app: &Path) -> Result<PathBuf> {
    use crate::dev::native;
    let directory = app
        .parent()
        .ok_or("the driven desktop has no directory")?
        .join("e2e-pages");
    let browser = crate::desktop_bundle::browser_host::build_for_development()?;
    let pdf = native::pdf_stage()?;
    let parts = page_app_parts(browser.as_ref(), pdf.as_deref())?;
    let marker = directory.join("parts");
    if std::fs::read_to_string(&marker).is_ok_and(|staged| staged == parts)
        && let Some(executable) = native::with_program(&directory, app)?
    {
        return Ok(executable);
    }
    let _ = std::fs::remove_file(&marker);
    let desktop = native::stage(&directory, app, browser.as_ref(), pdf.as_deref())?;
    std::fs::write(marker, parts)?;
    Ok(desktop.executable)
}

/// Names everything in the bundle but the desktop itself. The build tool counts
/// for how it is put together.
#[cfg(target_os = "macos")]
fn page_app_parts(
    browser: Option<&crate::desktop_bundle::browser_host::Built>,
    pdf: Option<&Path>,
) -> Result<String> {
    use std::fmt::Write as _;
    fn sources(directory: &Path, files: &mut Vec<PathBuf>) -> Result {
        for entry in std::fs::read_dir(directory)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                sources(&entry.path(), files)?;
            } else {
                files.push(entry.path());
            }
        }
        Ok(())
    }
    let mut files = vec![std::env::current_exe()?];
    if let Some(browser) = browser {
        files.extend([browser.host.clone(), browser.helper.clone()]);
    }
    sources(&root().join("native"), &mut files)?;
    if let Some(pdf) = pdf {
        sources(pdf, &mut files)?;
    }
    files[1..].sort();
    let engine = crate::building::browser_engine::directory(&crate::host()?)?;
    let mut parts = format!("{engine:?}\n");
    for file in files {
        writeln!(parts, "{} {:x?}", file.display(), digest(&file)?)?;
    }
    Ok(parts)
}

#[cfg(unix)]
pub(crate) const UPDATE_SOURCE_VERSION: &str = "0.0.0";

#[cfg(unix)]
pub(crate) fn older_fixture_engine(
    root: &Path,
    target: &Path,
    isolated: bool,
    name: &str,
    incompatible: bool,
) -> Result<PathBuf> {
    // The repair fixture backports repair to the preceding wire version.
    let compatibility = incompatible.then_some(cate_protocol::COMPATIBILITY_VERSION - 1);
    product_fixture_engine(root, target, isolated, name, compatibility)
}

#[cfg(unix)]
fn product_fixture_engine(
    root: &Path,
    target: &Path,
    isolated: bool,
    name: &str,
    compatibility: Option<u32>,
) -> Result<PathBuf> {
    use std::fs;
    // Build an older product using the same engine sources and dependency
    // snapshot, optionally declaring another wire version.
    let fixture = target.join(format!("{name}-workspace"));
    fs::create_dir_all(&fixture)?;
    for directory in ["third_party", "xtask"] {
        link_fixture(root.join(directory), fixture.join(directory))?;
    }
    if let Some(declared) = compatibility {
        let source = root.join("crates");
        let destination = fixture.join("crates");
        link_fixture_entries(&source, &destination, "cate-protocol")?;
        let source = source.join("cate-protocol");
        let destination = destination.join("cate-protocol");
        link_fixture_entries(&source, &destination, "src")?;
        let source = source.join("src");
        let destination = destination.join("src");
        link_fixture_entries(&source, &destination, "lib.rs")?;
        let compatibility = cate_protocol::COMPATIBILITY_VERSION;
        let current = format!("pub const COMPATIBILITY_VERSION: u32 = {compatibility};");
        let replacement = format!("pub const COMPATIBILITY_VERSION: u32 = {declared};");
        let code = fs::read_to_string(source.join("lib.rs"))?;
        if !code.contains(&current) {
            return Err("protocol compatibility declaration not found".into());
        }
        fs::write(
            destination.join("lib.rs"),
            code.replacen(&current, &replacement, 1),
        )?;
    } else {
        link_fixture(root.join("crates"), fixture.join("crates"))?;
    }
    let version = env!("CARGO_PKG_VERSION");
    let original = format!("version = \"{version}\"");
    let replacement = format!("version = \"{UPDATE_SOURCE_VERSION}\"");
    let manifest = fs::read_to_string(root.join("Cargo.toml"))?;
    let declaration = format!("[workspace.package]\n{original}\n");
    if !manifest.contains(&declaration) {
        return Err("workspace product version declaration not found".into());
    }
    let manifest = manifest.replacen(
        &declaration,
        &format!("[workspace.package]\n{replacement}\n"),
        1,
    );
    let mut lock = fs::read_to_string(root.join("Cargo.lock"))?;
    for entry in fs::read_dir(root.join("crates"))? {
        let entry = entry?;
        if entry.path().join("Cargo.toml").is_file() {
            let name = entry.file_name();
            let name = name.to_str().ok_or("non-UTF-8 workspace crate name")?;
            lock = lock.replace(
                &format!("name = \"{name}\"\n{original}\n"),
                &format!("name = \"{name}\"\n{replacement}\n"),
            );
        }
    }
    lock = lock.replace(
        &format!("name = \"xtask\"\n{original}\n"),
        &format!("name = \"xtask\"\n{replacement}\n"),
    );
    let path = fixture.join("Cargo.toml");
    fs::write(&path, manifest)?;
    fs::write(fixture.join("Cargo.lock"), lock)?;
    let mut command = cargo();
    command.args(["build", "--manifest-path"]).arg(path);
    if isolated {
        isolated_fixture_build(&mut command, target);
    } else {
        command.arg("--target-dir").arg(target);
    }
    let source = binaries(
        command,
        Some(&format!("cate-test-{name}")),
        &["cate-engine"],
        &["cate-engine"],
    )?
    .remove("cate-engine")
    .ok_or("Cargo did not report the source engine")?;
    let preserved = source.with_file_name(format!(
        "cate-engine-{name}{}",
        std::env::consts::EXE_SUFFIX
    ));
    copy_changed(&source, &preserved)?;
    Ok(preserved)
}

#[cfg(unix)]
fn link_fixture_entries(from: &std::path::Path, to: &std::path::Path, except: &str) -> Result {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        if entry.file_name() != except {
            link_fixture(entry.path(), to.join(entry.file_name()))?;
        }
    }
    Ok(())
}

#[cfg(unix)]
fn link_fixture(source: PathBuf, link: PathBuf) -> Result {
    match std::fs::read_link(&link) {
        Ok(existing) if existing == source => Ok(()),
        Ok(_) => Err("older engine fixture points to another workspace".into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            std::os::unix::fs::symlink(source, link)?;
            Ok(())
        }
        Err(error) => Err(error.into()),
    }
}
