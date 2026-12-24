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

async fn run(mode: &str) -> Value {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root();
    let workspace = root.join("Canvas Fixture");
    let seeder =
        PathBuf::from(env::var_os("CATE_NATIVE_FIXTURE_SEED").expect("inject matching seeder"));
    let mut seed = Command::new(&seeder);
    seed.env_clear()
        .env("CATE_TEST_DESKTOP_FIXTURE_ROOT", root)
        .env("CATE_TEST_DESKTOP_FIXTURE_WORKSPACE", &workspace)
        .args(["--ignored", "--exact", "seed_native_desktop_canvas_fixture"]);
    let shell = match mode {
        "terminal-gesture" => {
            seed.env("CATE_TEST_DESKTOP_TERMINAL_FIXTURE", "1");
            concat!(
                "--shell-arg=printf '\\033[?25l\\033[48;2;18;31;53m\\033[H'; ",
                "n=0; while [ \"$n\" -lt 12 ]; do printf '%64s\\r\\n' ''; n=$((n + 1)); done; ",
                "exec /bin/sleep 120",
            )
        }
        "terminal-tab-focus" | "terminal-open-focus" => concat!(
            "--shell-arg=stty -icanon -echo min 1 time 0 || exit 1; ",
            "printf 'ready\\r\\n'; exec /bin/cat > .hold-focus-pty-bytes",
        ),
        _ => "--shell-arg=exec /bin/sleep 120",
    };
    let seed = seed
        .output()
        .unwrap_or_else(|error| panic!("run Canvas seeder {}: {error}", seeder.display()));
    assert!(seed.status.success(), "private Canvas seeder: {seed:?}");
    let data = DataPaths::new(&root.join("d")).unwrap();
    let paths = WorkspacePaths::new(&workspace, &data).unwrap();
    let engine = env::var_os("CATE_NATIVE_FIXTURE_ENGINE").expect("inject matching engine");
    let mut engine = FixtureProcess::spawn(
        Command::new(engine)
            .env_clear()
            .env("HOME", root)
            .env("PATH", "/usr/bin:/bin")
            .arg("serve")
            .arg(&workspace)
            .arg("--data-root")
            .arg(&data.root)
            .args(["--shell", "/bin/sh", "--shell-home"])
            .arg(root)
            .args(["--shell-arg=-c", shell])
            .current_dir(root),
    )
    .unwrap();
    let ready = engine.read_json("").await.unwrap();
    assert_eq!(ready["runtime_id"], paths.runtime_id());
    assert_eq!(ready["socket"].as_str(), paths.socket().to_str());

    let app = PathBuf::from(
        env::var_os("CATE_NATIVE_FIXTURE_DRAG_RUNTIME_APP").expect("inject signed private Desktop"),
    );
    assert!(
        Command::new("/usr/bin/codesign")
            .args(["--verify", "--strict", "--deep"])
            .arg(&app)
            .status()
            .unwrap()
            .success()
    );
    fs::write(
        root.join("release-key.spki"),
        SigningKey::generate().unwrap().0.public_key(),
    )
    .unwrap();
    let probe = root.join("canvas-drag-runtime-probe");
    let build = Command::new("/usr/bin/xcrun")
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
            "/tests/e2e/native/canvas_drag_runtime_owner.swift"
        ))
        .arg("-o")
        .arg(&probe)
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "drag runtime Swift fixture: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    let native = tokio::process::Command::new(probe)
        .arg(app.join("Contents/MacOS/cate-desktop"))
        .arg(root)
        .arg(&workspace)
        .arg(paths.socket().with_file_name("document.json"))
        .arg(mode)
        .output()
        .await
        .unwrap();
    assert!(
        native.status.success(),
        "signed drag runtime probe: {}\n{}",
        String::from_utf8_lossy(&native.stderr),
        fs::read_to_string(root.join("desktop.log")).unwrap_or_default()
    );
    let row: Value = serde_json::from_slice(&native.stdout).unwrap();
    println!("{row}");
    row
}

#[tokio::test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
async fn signed_canvas_drag_clears_previews_and_accepts_only_one_release_commit() {
    let row = run("drag").await;
    for event in [
        "unarmedPreserved",
        "armedMotionPreviewed",
        "targetClearedOnReturn",
        "noTargetReleasePreserved",
        "escapeClearedHeldTarget",
        "canceledMoveAndEndPreserved",
        "outsideEscapePreserved",
        "outsideMovesPreserved",
        "reentryRestoredLocalTarget",
        "commitClearedPreview",
        "lateMoveAndEndPreserved",
    ] {
        assert_eq!(
            row[event], true,
            "missing native event witness {event}: {row}"
        );
    }
    assert_eq!(row["revisionDelta"], 1, "{row}");
    assert_eq!(row["outsideSamples"], 2, "{row}");
}

#[tokio::test]
#[ignore = "gap: native-held-canvas-pan-console"]
async fn middle_button_canvas_pan_survives_two_held_idle_intervals() {
    let row = run("held-pan").await;
    assert_eq!(row["heldPanSurvivedIdleIntervals"], 2, "{row}");
    assert_eq!(row["releaseSettledPan"], true, "{row}");
    assert_eq!(row["documentUnchanged"], true, "{row}");
}

#[tokio::test]
#[ignore = "gap: terminal-canvas-owned-gesture-selection"]
async fn mounted_canvas_pan_over_a_zoomed_terminal_does_not_select_text() {
    let row = run("terminal-gesture").await;
    assert_eq!(row["zoom"], 1.953125, "{row}");
    assert_eq!(row["selectionControl"], true, "{row}");
    assert_eq!(row["rawFirstDelta"], 10, "{row}");
    assert_eq!(row["panDidNotSelect"], true, "{row}");
    assert_eq!(row["documentUnchanged"], true, "{row}");
}

#[tokio::test]
#[ignore = "gap: terminal-tab-click-keeps-keyboard-ownership"]
async fn clicking_the_owned_terminal_tab_keeps_its_live_keyboard() {
    let row = run("terminal-tab-focus").await;
    assert_eq!(row["terminalReceived"], "ab", "{row}");
    assert_eq!(row["competingInputRetainedFocus"], true, "{row}");
}

#[tokio::test]
#[ignore = "gap: terminal-open-focus-yields-to-competing-input"]
async fn a_terminal_gains_keyboard_focus_after_mount_and_then_yields_it() {
    let row = run("terminal-open-focus").await;
    assert_eq!(row["terminalReceived"], "a", "{row}");
    assert_eq!(row["competingInputRetainedFocus"], true, "{row}");
}
