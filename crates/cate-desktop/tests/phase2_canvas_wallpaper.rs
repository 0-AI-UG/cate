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

static CONSOLE_PROBE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn run(mode: &str) -> Value {
    let _console = CONSOLE_PROBE.lock().await;
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root();
    let workspace = root.join("Canvas Fixture");
    let seeder = env::var_os("CATE_NATIVE_FIXTURE_SEED").expect("inject matching seeder");
    let seed = Command::new(seeder)
        .env_clear()
        .env("CATE_TEST_DESKTOP_FIXTURE_ROOT", root)
        .env("CATE_TEST_DESKTOP_FIXTURE_WORKSPACE", &workspace)
        .args(["--ignored", "--exact", "seed_native_desktop_canvas_fixture"])
        .output()
        .unwrap();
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
            .args(["--shell-arg=-c", "--shell-arg=exec /bin/sleep 120"])
            .current_dir(root),
    )
    .unwrap();
    let ready = engine.read_json("").await.unwrap();
    assert_eq!(ready["runtime_id"], paths.runtime_id());
    assert_eq!(ready["socket"].as_str(), paths.socket().to_str());

    let app = PathBuf::from(
        env::var_os("CATE_NATIVE_FIXTURE_WALLPAPER_APP").expect("inject signed private Desktop"),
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
    let probe = root.join("canvas-wallpaper-probe");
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
            "/tests/e2e/native/canvas_wallpaper_owner.swift"
        ))
        .arg("-o")
        .arg(&probe)
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "wallpaper Swift fixture: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    let native = tokio::process::Command::new(probe)
        .arg(app.join("Contents/MacOS/cate-desktop"))
        .arg(root)
        .arg(&workspace)
        .arg(mode)
        .output()
        .await
        .unwrap();
    assert!(
        native.status.success(),
        "signed wallpaper probe: {}\n{}",
        String::from_utf8_lossy(&native.stderr),
        fs::read_to_string(root.join("desktop.log")).unwrap_or_default()
    );
    let row: Value = serde_json::from_slice(&native.stdout).unwrap();
    println!("{row}");
    row
}

#[tokio::test]
#[ignore = "gap: native-canvas-wallpaper-file-owner"]
async fn native_canvas_settings_offers_the_managed_wallpaper_file_chooser() {
    let row = run("settings").await;
    assert_eq!(row["canvasSettingsMounted"], true);
    assert_eq!(row["pngWidth"], 16);
    assert_eq!(row["pngHeight"], 16);
    assert_eq!(row["unsupportedTextDecoded"], false);
    assert_eq!(
        row["customChooserVisible"], true,
        "native Canvas Settings must offer the custom wallpaper chooser for the managed file owner: {row}"
    );
}

#[tokio::test]
#[ignore = "gap: native-canvas-wallpaper-paint"]
async fn native_canvas_paints_a_private_selected_png_at_full_opacity() {
    let row = run("paint").await;
    assert_eq!(row["pngWidth"], 16);
    assert_eq!(row["pngHeight"], 16);
    assert_eq!(row["selectedPathPreserved"], true);
    assert!(row["sampledCanvasPixels"].as_u64().unwrap() >= 30);
    assert_eq!(row["backgroundSamplesStableWithoutWallpaper"], true);
    assert!(
        row["newWallpaperColoredPixels"].as_u64().unwrap() > 0,
        "the signed native Canvas must paint the selected private PNG: {row}"
    );
}

#[tokio::test]
#[ignore = "gap: native-canvas-bundled-wallpaper-paint"]
async fn native_canvas_paints_each_bundled_wallpaper_without_a_custom_image() {
    let row = run("bundled").await;
    assert!(row["sampledCanvasPixels"].as_u64().unwrap() >= 30);
    let mut previous = vec!["none"];
    for selected in ["hillside", "lighthouse", "snowy-pass"] {
        for comparison in &previous {
            assert!(
                row["differences"][selected][comparison]
                    .as_u64()
                    .unwrap_or(0)
                    >= 8,
                "bundled {selected} must produce a distinct backdrop from {comparison}: {row}"
            );
        }
        previous.push(selected);
    }
}
