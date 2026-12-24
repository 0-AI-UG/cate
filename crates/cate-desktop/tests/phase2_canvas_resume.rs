#![cfg(all(target_os = "macos", feature = "e2e"))]

use cate_foundation::{
    SigningKey,
    paths::{DataPaths, WorkspacePaths},
};
use cate_test_support::{FixtureProcess, TestRun};
use serde_json::Value;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

#[path = "phase2_canvas_resume/idle_browser_isolation.rs"]
mod idle_browser_isolation;
#[path = "phase2_canvas_resume/runtime_isolation.rs"]
mod runtime_isolation;
#[path = "phase2_canvas_resume/terminal_gesture_profile.rs"]
mod terminal_gesture_profile;

static PROBE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn run(mode: &str, terminals: usize) -> Value {
    let _sequence = PROBE.lock().await;
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root();
    let workspace = root.join("Canvas Fixture");
    let signed_app = PathBuf::from(
        env::var_os("CATE_NATIVE_FIXTURE_CANVAS_RESUME_APP")
            .expect("inject the signed fixture app"),
    );
    assert!(
        Command::new("/usr/bin/codesign")
            .args(["--verify", "--strict", "--deep"])
            .arg(&signed_app)
            .status()
            .unwrap()
            .success()
    );
    let seed = env::var_os("CATE_NATIVE_FIXTURE_SEED").expect("inject the compatible seeder");
    let engine = env::var_os("CATE_NATIVE_FIXTURE_ENGINE").expect("inject the fixture engine");
    let seeded = Command::new(seed)
        .env_clear()
        .env("CATE_TEST_DESKTOP_FIXTURE_ROOT", root)
        .env("CATE_TEST_DESKTOP_FIXTURE_WORKSPACE", &workspace)
        .args(["--ignored", "--exact", "seed_native_desktop_canvas_fixture"])
        .output()
        .unwrap();
    assert!(
        seeded.status.success(),
        "could not seed the private Canvas: {}",
        String::from_utf8_lossy(&seeded.stderr)
    );
    let data = DataPaths::new(&root.join("d")).unwrap();
    let paths = WorkspacePaths::new(&workspace, &data).unwrap();
    let stripe = match mode {
        "idle" | "presented-wheel" | "browser-isolation" | "gesture-terminals" => {
            "printf '\\033[48;2;232;27;97m%40s\\033[0m\\n' ' '; "
        }
        _ => "",
    };
    let backlog = match mode {
        "runtime-backlog" => concat!(
            "while [ ! -f \"$HOME/canvas-runtime-output\" ]; do /bin/sleep .025; done; ",
            "/bin/sleep .3; ",
            "/usr/bin/awk 'BEGIN { for (i=1;i<=16;i++) printf \"%d abcdefghijklmnopqrstuvwxyz0123456789 abcdefghijklmnopqrstuvwxyz0123456789\\n\",i }' || exit 1; ",
            "printf '%s\\n' \"$$\" >> \"$HOME/canvas-runtime-output-started\"; ",
            "/usr/bin/awk 'BEGIN { for (i=17;i<=18000;i++) printf \"%d abcdefghijklmnopqrstuvwxyz0123456789 abcdefghijklmnopqrstuvwxyz0123456789\\n\",i; print \"STREAM-DONE\" }' || exit 1; ",
            "printf '%s\\n' \"$$\" >> \"$HOME/canvas-runtime-output-done\"; "
        ),
        _ => "",
    };
    let scrollback = if mode == "gesture-terminals" {
        "/usr/bin/awk 'BEGIN { for (i=1;i<=3000;i++) printf \"PROFILE-%d abcdefghijklmnopqrstuvwxyz0123456789\\n\",i; print \"PROFILE-DONE\" }' || exit 1; "
    } else {
        "/usr/bin/seq 1 1000; "
    };
    let shell = format!(
        "--shell-arg={scrollback}{stripe}printf '%s\\n' \"$$\" >> canvas-pty-pids; {backlog}exec /bin/sleep 900"
    );
    let mut engine = FixtureProcess::spawn(
        Command::new(engine)
            .env_clear()
            .arg("serve")
            .arg(&workspace)
            .arg("--data-root")
            .arg(&data.root)
            .args(["--shell", "/bin/sh", "--shell-home"])
            .arg(root)
            .arg("--shell-arg=-c")
            .arg(shell)
            .current_dir(root),
    )
    .unwrap();
    let ready = engine.read_json("").await.unwrap();
    assert_eq!(ready["runtime_id"], paths.runtime_id());

    let key = root.join("release-key.spki");
    let (release_signer, _) = SigningKey::generate().unwrap();
    fs::write(&key, release_signer.public_key()).unwrap();
    let probe = root.join("canvas-resume");
    let compile = Command::new("/usr/bin/xcrun")
        .args([
            "--sdk",
            "macosx",
            "swiftc",
            "-parse-as-library",
            "-warnings-as-errors",
            "-module-cache-path",
        ])
        .arg(root.join("modules"))
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/e2e/native/canvas_resume.swift"
        ))
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/e2e/native/canvas_resume_presentation.swift"
        ))
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/e2e/native/canvas_terminal_gestures.swift"
        ))
        .arg("-o")
        .arg(&probe)
        .output()
        .unwrap();
    assert!(
        compile.status.success(),
        "Canvas return probe did not compile: {}",
        String::from_utf8_lossy(&compile.stderr)
    );
    let mut launch = tokio::process::Command::new(probe);
    launch
        .arg(signed_app.join("Contents/MacOS/cate-desktop"))
        .arg(root)
        .arg(&key)
        .arg(&workspace)
        .arg(mode)
        .arg(terminals.to_string());
    let browser_origin = if mode == "browser-isolation" {
        let origin = idle_browser_isolation::Origin::start(root.into())
            .await
            .unwrap();
        launch.arg(&origin.address);
        Some(origin)
    } else {
        None
    };
    let (result, runtime_evidence) = if mode == "runtime-stopped" {
        let (output, exercise) = tokio::join!(
            launch.output(),
            runtime_isolation::exercise(&engine, &paths, root, &ready)
        );
        (output, Some(exercise))
    } else if let Some(origin) = &browser_origin {
        let (output, mounted) = tokio::join!(
            launch.output(),
            idle_browser_isolation::mount_when_requested(&paths, root, &origin.address)
        );
        if let Err(error) = mounted {
            panic!("could not mount the paired Browser in the real fixture Canvas: {error}");
        }
        (output, None)
    } else {
        (launch.output().await, None)
    };
    drop(browser_origin);
    let result = result.unwrap();
    if let Some(Err(error)) = &runtime_evidence {
        panic!(
            "native private runtime exercise failed: {error}\n{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    assert!(
        result.status.success(),
        "native Canvas return failed in {mode}: {}\n{}",
        String::from_utf8_lossy(&result.stderr),
        fs::read_to_string(root.join("desktop.log")).unwrap_or_default()
    );
    let mut evidence: Value = serde_json::from_slice(&result.stdout).unwrap();
    if let Some(Ok(runtime)) = runtime_evidence {
        evidence["runtime"] = runtime;
    }
    assert_eq!(evidence["mode"], mode);
    assert_eq!(evidence["liveTerminals"], terminals);
    println!("{evidence}");
    evidence
}

#[tokio::test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
async fn four_live_terminals_pan_from_the_first_physical_wheel_after_os_application_return() {
    let evidence = run("return", 4).await;
    let sample = &evidence["samples"][0];
    assert_eq!(sample["inputCount"], 1);
    assert!(sample["awayMs"].as_f64().unwrap() >= 2000.0);
    assert!(sample["deltaY"].as_f64().unwrap().abs() >= 8.0);
}

#[tokio::test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
async fn activation_wheel_delays_pan_the_canvas_with_four_live_terminals() {
    let evidence = run("activation", 4).await;
    let samples = evidence["samples"].as_array().unwrap();
    assert_eq!(samples.len(), 6);
    for (sample, delay) in samples.iter().zip([0, 0, 50, 50, 200, 200]) {
        assert_eq!(sample["scheduledDelayMs"], delay);
        assert_eq!(sample["inputCount"], 1);
        assert!(sample["awayMs"].as_f64().unwrap() >= 10_000.0);
        assert!(sample["deltaY"].as_f64().unwrap().abs() >= 8.0);
    }
}

#[tokio::test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
async fn the_focused_native_wheel_reaches_a_window_server_canvas_frame() {
    let evidence = run("presented-wheel", 3).await;
    let samples = evidence["samples"].as_array().unwrap();
    assert_eq!(samples.len(), 2);
    for (sample, delta) in samples.iter().zip([-48, 48]) {
        assert_eq!(sample["inputCount"], 1);
        assert!(sample["inputToPresentedAnchorMs"].as_f64().unwrap() >= 0.0);
        assert_eq!(sample["deltaY"], delta);
    }
}

#[tokio::test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
async fn three_terminals_pan_after_six_quiet_minutes_and_match_a_focused_control() {
    let evidence = run("idle", 3).await;
    let samples = evidence["samples"].as_array().unwrap();
    assert_eq!(samples.len(), 3);
    assert!(samples[1]["awayMs"].as_f64().unwrap() >= 360_000.0);
    assert_eq!(samples[0]["awayMs"], 0);
    assert_eq!(samples[2]["awayMs"], 0);
    for sample in samples {
        assert_eq!(sample["inputCount"], 1);
        assert!(sample["deltaY"].as_f64().unwrap().abs() >= 8.0);
        assert!(sample["inputToPresentedAnchorMs"].as_f64().unwrap() >= 0.0);
    }
    let resumed = samples[1]["inputToPresentedAnchorMs"].as_f64().unwrap();
    let focused = samples[2]["inputToPresentedAnchorMs"].as_f64().unwrap();
    assert!(
        resumed < 100.0,
        "the resumed displayed frame took {resumed} ms"
    );
    assert!(
        resumed - focused < 50.0,
        "the resumed frame took {resumed} ms versus {focused} ms while already focused"
    );
}
