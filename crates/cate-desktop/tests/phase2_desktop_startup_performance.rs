#![cfg(all(target_os = "macos", feature = "e2e"))]

use cate_foundation::{
    SigningKey,
    paths::{DataPaths, WorkspacePaths},
};
use cate_test_support::{FixtureProcess, TestRun};
use std::{
    fs, io,
    net::{Ipv4Addr, TcpListener, TcpStream},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::Command,
};

fn run_probe(fixture: &TestRun, workspace: Option<&Path>) -> serde_json::Value {
    run_startup_probe(fixture, workspace, None, None)
}

fn run_startup_probe(
    fixture: &TestRun,
    workspace: Option<&Path>,
    capture_port: Option<u16>,
    probe_mode: Option<&str>,
) -> serde_json::Value {
    static CONSOLE_PROBE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _console = CONSOLE_PROBE
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let bundle = PathBuf::from(
        std::env::var_os("CATE_TEST_SIGNED_DESKTOP")
            .expect("set CATE_TEST_SIGNED_DESKTOP to a signed Cate .app"),
    );
    let bundle = bundle.canonicalize().unwrap();
    let signed = Command::new("/usr/bin/codesign")
        .args(["--verify", "--strict"])
        .arg(&bundle)
        .status()
        .unwrap();
    assert!(
        signed.success(),
        "signed desktop bundle verification failed"
    );
    let desktop = bundle.join("Contents/MacOS/cate-desktop");
    assert!(desktop.is_file());

    let key = fixture.root().join("release-key.spki");
    let (release_signer, _) = SigningKey::generate().unwrap();
    fs::write(&key, release_signer.public_key()).unwrap();
    let probe = fixture.root().join("startup-performance");
    let compiled = Command::new("/usr/bin/xcrun")
        .args([
            "--sdk",
            "macosx",
            "swiftc",
            "-parse-as-library",
            "-warnings-as-errors",
            "-module-cache-path",
        ])
        .arg(fixture.root().join("modules"))
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/e2e/native/startup_performance.swift"
        ))
        .arg("-o")
        .arg(&probe)
        .output()
        .unwrap();
    assert!(
        compiled.status.success(),
        "native startup probe did not compile: {}",
        String::from_utf8_lossy(&compiled.stderr)
    );

    let mut command = Command::new(probe);
    command
        .arg(desktop)
        .arg(fixture.root())
        .arg(key)
        .args(workspace)
        .env_remove("CATE_FIXTURE_STARTUP_CAPTURE_PORT")
        .env_remove("CATE_FIXTURE_STARTUP_MEASURE_HUD")
        .env_remove("CATE_FIXTURE_STARTUP_SINGLE_JOIN");
    if let Some(probe_mode) = probe_mode {
        command.env(probe_mode, "1");
    }
    if let Some(port) = capture_port {
        command.env("CATE_FIXTURE_STARTUP_CAPTURE_PORT", port.to_string());
    }
    let result = command.output().unwrap();
    assert!(
        result.status.success(),
        "native startup probe failed: {}{}",
        String::from_utf8_lossy(&result.stderr),
        fs::read_to_string(fixture.root().join("desktop.log")).unwrap_or_default()
    );
    serde_json::from_slice(&result.stdout).unwrap()
}

#[test]
#[ignore = "requires a signed development bundle and the native console lock"]
fn signed_development_startup_leaves_the_legacy_usage_queue_untouched() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let data = fixture.root().join("data");
    fs::DirBuilder::new().mode(0o700).create(&data).unwrap();
    let pending = data.join("pending-events.jsonl");
    let obsolete = b"{\"app\":\"cate\",\"event_name\":\"app_start\",\"props\":{}}\n";
    fs::write(&pending, obsolete).unwrap();

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let control = TcpStream::connect(address).unwrap();
    let (observed, peer) = listener.accept().unwrap();
    assert_eq!(peer, control.local_addr().unwrap());
    drop((observed, control));
    listener.set_nonblocking(true).unwrap();

    let evidence = run_startup_probe(&fixture, None, Some(address.port()), None);
    assert_eq!(evidence["welcomeRespondedToActions"], true);
    assert_eq!(evidence["isolatedUsageSink"], true);
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    assert_eq!(fs::read(&pending).unwrap(), obsolete);
    println!(
        "signed development Welcome completed with no private capture connections and the queue bytes unchanged"
    );
}

fn startup_usage_state(
    previous: Option<serde_json::Value>,
    install_id_preexisted: bool,
) -> Option<serde_json::Value> {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let data = fixture.root().join("data");
    fs::DirBuilder::new().mode(0o700).create(&data).unwrap();
    let state = data.join("analytics-state.json");
    if let Some(previous) = previous {
        fs::write(&state, serde_json::to_vec(&previous).unwrap()).unwrap();
    }
    if install_id_preexisted {
        fs::write(
            data.join("install-id"),
            b"5bf17b95-21a6-42f3-8153-5fc20ff3fa85",
        )
        .unwrap();
    }
    let endpoint = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let evidence = run_startup_probe(
        &fixture,
        None,
        Some(endpoint.local_addr().unwrap().port()),
        None,
    );
    assert_eq!(evidence["welcomeRespondedToActions"], true);
    assert_eq!(evidence["isolatedUsageSink"], true);
    match fs::read(state) {
        Ok(data) => Some(serde_json::from_slice(&data).unwrap()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => panic!("reading the private analytics state: {error}"),
    }
}

#[test]
#[ignore = "gap: desktop-usage-first-launch-version"]
fn signed_first_launch_persists_the_current_version_in_usage_state() {
    let state = startup_usage_state(None, false);
    assert_eq!(
        state,
        Some(serde_json::json!({"lastSeenVersion": cate_model::PRODUCT_VERSION})),
        "interactive native first launch did not record its version"
    );
}

#[test]
#[ignore = "gap: desktop-usage-upgrade-version"]
fn signed_upgrade_advances_usage_version_and_preserves_unrelated_state() {
    let state = startup_usage_state(
        Some(serde_json::json!({"lastSeenVersion": "1.0.0", "futureField": "preserve me"})),
        true,
    );
    assert_eq!(
        state,
        Some(
            serde_json::json!({"lastSeenVersion": cate_model::PRODUCT_VERSION, "futureField": "preserve me"})
        ),
        "interactive native upgrade did not replace the prior version"
    );
}

#[test]
#[ignore = "gap: desktop-usage-downgrade-version"]
fn signed_downgrade_advances_usage_state_to_the_native_version() {
    let state = startup_usage_state(Some(serde_json::json!({"lastSeenVersion": "99.0.0"})), true);
    assert_eq!(
        state,
        Some(serde_json::json!({"lastSeenVersion": cate_model::PRODUCT_VERSION})),
        "interactive native downgrade did not replace the prior version"
    );
}

#[test]
#[ignore = "gap: desktop-usage-census-backfill"]
fn signed_previously_silent_install_persists_its_census_with_unrelated_state() {
    let state = startup_usage_state(
        Some(
            serde_json::json!({"lastSeenVersion": cate_model::PRODUCT_VERSION, "futureField": "keep"}),
        ),
        false,
    );
    assert_eq!(
        state,
        Some(
            serde_json::json!({"lastSeenVersion": cate_model::PRODUCT_VERSION, "futureField": "keep", "censusSent": true})
        ),
        "the previously silent install was never marked for census backfill"
    );
}

#[test]
#[ignore = "gap: native-renderer-performance-window-entrypoint"]
fn signed_performance_mode_exposes_the_hud_needed_for_an_independent_reset() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let evidence = run_startup_probe(
        &fixture,
        None,
        None,
        Some("CATE_FIXTURE_STARTUP_MEASURE_HUD"),
    );
    assert_eq!(evidence["welcomeRespondedToActions"], true);
    assert_eq!(evidence["performanceRequested"], true);
    assert_eq!(evidence["performanceHudToggleAttempts"], 2);
    assert_eq!(
        evidence["performanceHudVisible"], true,
        "CATE_PERF=1 and its native shortcut never exposed the HUD measurement owner: {evidence}"
    );
}

#[test]
#[ignore = "gap: empty-welcome-opens-one-join-surface"]
fn the_empty_welcome_picker_opens_one_join_form_in_the_same_window() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let evidence = run_startup_probe(
        &fixture,
        None,
        None,
        Some("CATE_FIXTURE_STARTUP_SINGLE_JOIN"),
    );
    assert_eq!(evidence["singleJoinForm"], true);
}

#[test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
fn isolated_device_startup_reaches_an_interactive_native_shell_within_fifteen_seconds() {
    let fixture = TestRun::new().unwrap();
    let evidence = run_probe(&fixture, None);
    assert_eq!(evidence["workspaceOpened"], false);
    assert_eq!(evidence["windowPaintedOnScreen"], true);
    assert_eq!(evidence["welcomeRespondedToActions"], true);
    let elapsed = evidence["interactiveMs"].as_f64().unwrap();
    assert!(elapsed > 0.0 && elapsed < 15_000.0, "{evidence}");
    println!("{evidence}");
}

#[tokio::test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
async fn ten_native_canvas_terminals_render_run_and_close_after_cold_and_warm_startup() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let workspace = fixture.root().join("Canvas Fixture");
    let engine =
        std::env::var_os("CATE_TEST_ENGINE").expect("inject a native compatible fixture engine");
    let seed =
        std::env::var_os("CATE_TEST_DOCUMENT_SEED").expect("inject the document_owner test binary");
    let seeded = Command::new(seed)
        .env_clear()
        .env("CATE_TEST_DESKTOP_FIXTURE_ROOT", fixture.root())
        .env("CATE_TEST_DESKTOP_FIXTURE_WORKSPACE", &workspace)
        .args(["--ignored", "--exact", "seed_native_desktop_canvas_fixture"])
        .output()
        .unwrap();
    assert!(
        seeded.status.success(),
        "private Canvas fixture failed: {}{}",
        String::from_utf8_lossy(&seeded.stdout),
        String::from_utf8_lossy(&seeded.stderr)
    );
    let data = DataPaths::new(&fixture.root().join("d")).unwrap();
    let paths = WorkspacePaths::new(&workspace, &data).unwrap();
    let mut engine = FixtureProcess::spawn(
        Command::new(engine)
            .env_clear()
            .arg("serve")
            .arg(&workspace)
            .arg("--data-root")
            .arg(&data.root)
            .args(["--shell", "/bin/sh", "--shell-home"])
            .arg(fixture.root())
            .args([
                "--shell-arg=-c",
                concat!(
                    "--shell-arg=/bin/stty -echo; printf 'ready\\n' >> phase2-ptys-ready.log; ",
                    "IFS= read -r sample; printf '%s%s\\n' 'TERMINAL_READY_' \"$sample\"; ",
                    "IFS= read -r finish"
                ),
            ])
            .current_dir(fixture.root()),
    )
    .unwrap();
    let ready = engine.read_json("").await.unwrap();
    assert_eq!(ready["runtime_id"], paths.runtime_id());

    let evidence = run_probe(&fixture, Some(&workspace));
    let samples = evidence.as_array().unwrap();
    assert_eq!(samples.len(), 10);
    for (index, sample) in samples.iter().enumerate() {
        assert_eq!(sample["iteration"], index);
        let view = sample["viewMs"].as_f64().unwrap();
        let pty = sample["ptyMs"].as_f64().unwrap();
        let interactive = sample["interactiveMs"].as_f64().unwrap();
        let close = sample["closeMs"].as_f64().unwrap();
        assert!(
            view > 0.0 && view <= interactive && pty > 0.0 && pty <= interactive && close > 0.0
        );
    }
    assert_eq!(
        fs::read_to_string(workspace.join("phase2-ptys-ready.log"))
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        ["ready"; 10]
    );
    println!("{evidence}");
}
