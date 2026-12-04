#![cfg(target_os = "macos")]

use cate_foundation::{
    SigningKey,
    paths::{DataPaths, WorkspacePaths},
};
use cate_test_support::{FixtureProcess, TestRun};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn run_probe(fixture: &TestRun, workspace: Option<&Path>) -> serde_json::Value {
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
        .args(workspace);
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
#[ignore = "requires a signed desktop bundle and the unlocked native console"]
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
#[ignore = "requires a signed desktop bundle, fixture engine, and the unlocked native console"]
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
