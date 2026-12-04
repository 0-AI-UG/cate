#![cfg(all(target_os = "macos", feature = "e2e"))]

use cate_desktop::{DesktopDevice, DesktopDeviceConfig, DesktopUiState, SidebarPreferences};
use cate_foundation::{
    SigningKey,
    paths::{DataPaths, WorkspacePaths},
    prepare_private_directory,
};
use cate_test_support::{FixtureProcess, TestRun};
use serde_json::Value;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

async fn profile(probe: &Path, app: &Path, iteration: usize, opaque: bool) -> Value {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root();
    let workspace = root.join("Canvas Fixture");
    let seeder = env::var_os("CATE_NATIVE_FIXTURE_SEED").expect("inject compatible seeder");
    let seeded = Command::new(seeder)
        .env_clear()
        .env("CATE_TEST_DESKTOP_FIXTURE_ROOT", root)
        .env("CATE_TEST_DESKTOP_FIXTURE_WORKSPACE", &workspace)
        .args(["--ignored", "--exact", "seed_native_desktop_canvas_fixture"])
        .output()
        .unwrap();
    assert!(seeded.status.success(), "private Canvas seeder: {seeded:?}");

    let data = DataPaths::new(&root.join("d")).unwrap();
    let paths = WorkspacePaths::new(&workspace, &data).unwrap();
    for directory in ["home", "engines"] {
        prepare_private_directory(&root.join(directory)).unwrap();
    }
    let (signer, _) = SigningKey::generate().unwrap();
    let key = root.join("release-key.spki");
    fs::write(&key, signer.public_key()).unwrap();
    let mut device = DesktopDevice::open(DesktopDeviceConfig {
        data_root: data.root.clone(),
        engine_root: root.join("engines"),
        release_key: *signer.public_key(),
        client_name: "isolated window material fixture".into(),
        client_features: Vec::new(),
        idle_grace: Duration::from_secs(1),
        feed: None,
        bundled_engine: None,
    })
    .await
    .unwrap();
    let preferences = SidebarPreferences {
        tint_opacity: if opaque { 1.0 } else { 0.3 },
        ..Default::default()
    };
    device
        .workspaces()
        .save_sidebar_preferences(preferences.clone())
        .await
        .unwrap();
    assert_eq!(
        device.workspaces().sidebar_preferences().await.unwrap(),
        preferences
    );
    device
        .workspaces()
        .save_ui_state(DesktopUiState {
            onboarding_completed: true,
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(device.finish_exit().await.unwrap().is_empty());

    let engine = env::var_os("CATE_NATIVE_FIXTURE_ENGINE").expect("inject compatible engine");
    let mut engine = FixtureProcess::spawn(
        Command::new(engine)
            .env_clear()
            .env("HOME", root.join("home"))
            .env("PATH", "/usr/bin:/bin")
            .arg("serve")
            .arg(&workspace)
            .arg("--data-root")
            .arg(&data.root)
            .args(["--shell", "/bin/sh", "--shell-home"])
            .arg(root.join("home"))
            .args(["--shell-arg=-c", "--shell-arg=exec /bin/sleep 120"])
            .current_dir(root),
    )
    .unwrap();
    let ready = engine.read_json("").await.unwrap();
    assert_eq!(ready["runtime_id"], paths.runtime_id());
    assert_eq!(ready["socket"].as_str(), paths.socket().to_str());

    let native = tokio::process::Command::new(probe)
        .arg(app.join("Contents/MacOS/cate-desktop"))
        .arg(root)
        .arg(&workspace)
        .arg(engine.id().to_string())
        .output()
        .await
        .unwrap();
    assert!(
        native.status.success(),
        "native WindowServer material profile: {}\n{}",
        String::from_utf8_lossy(&native.stderr),
        fs::read_to_string(root.join("desktop.log")).unwrap_or_default()
    );
    let mut row: Value = serde_json::from_slice(&native.stdout).unwrap();
    row["iteration"] = iteration.into();
    row["opaque"] = opaque.into();
    row["privateTintOpacity"] = preferences.tint_opacity.into();
    row
}

fn compile_probe(root: &Path) -> (PathBuf, PathBuf) {
    let app = PathBuf::from(
        env::var_os("CATE_NATIVE_FIXTURE_MATERIAL_APP").expect("inject private signed Desktop"),
    );
    assert!(
        Command::new("/usr/bin/codesign")
            .args(["--verify", "--strict", "--deep"])
            .arg(&app)
            .status()
            .unwrap()
            .success()
    );
    let probe = root.join("material-probe");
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
            "/tests/e2e/native/window_material_profile.swift"
        ))
        .arg("-o")
        .arg(&probe)
        .output()
        .unwrap();
    assert!(
        compile.status.success(),
        "material Swift fixture: {}",
        String::from_utf8_lossy(&compile.stderr)
    );
    (probe, app)
}

fn assert_sample(profile: &Value) {
    assert_eq!(profile["width"], 1400);
    assert!((800..=950).contains(&profile["height"].as_u64().unwrap()));
    assert!(profile["idleMs"].as_f64().unwrap() >= 6000.0, "{profile}");
    assert!(profile["desktopPhysicalBytes"].as_u64().unwrap() > 0);
    assert!(profile["enginePhysicalBytes"].as_u64().unwrap() > 0);
    assert!(
        profile["controlBackdropDelta"].as_f64().unwrap() > 80.0,
        "{profile}"
    );
    assert!(profile["canvasDelta"].as_f64().unwrap() <= 5.0, "{profile}");
}

#[tokio::test]
async fn profiles_fresh_native_windows_for_both_persisted_sidebar_opacities() {
    let compile_root = TestRun::new_in(Path::new("/tmp")).unwrap();
    let (probe, app) = compile_probe(compile_root.root());
    let mut profiles = Vec::new();
    for (iteration, opaque) in [false, true, true, false].into_iter().enumerate() {
        let row = profile(&probe, &app, iteration, opaque).await;
        println!("MATERIAL {row}");
        assert_sample(&row);
        assert_eq!(row["opaque"], opaque);
        profiles.push(row);
    }
    for profile in &profiles {
        assert_eq!(profile["height"], profiles[0]["height"]);
        assert_eq!(profile["windowX"], profiles[0]["windowX"]);
        assert_eq!(profile["windowY"], profiles[0]["windowY"]);
        if profile["opaque"] == true {
            let sidebar = profile["sidebarDelta"].as_f64().unwrap();
            assert!(
                sidebar <= 5.0,
                "opaque sidebar changed with the backdrop: {profile}"
            );
        }
    }
    assert_ne!(profiles[0]["sidebarAfter"], profiles[1]["sidebarAfter"]);
    assert_ne!(profiles[3]["sidebarAfter"], profiles[2]["sidebarAfter"]);
}

#[tokio::test]
#[ignore = "gap: native-sidebar-material-backdrop"]
async fn native_translucent_sidebar_reveals_its_windowserver_backdrop() {
    let compile_root = TestRun::new_in(Path::new("/tmp")).unwrap();
    let (probe, app) = compile_probe(compile_root.root());
    let row = profile(&probe, &app, 0, false).await;
    println!("MATERIAL {row}");
    assert_sample(&row);
    assert_eq!(row["systemReducesTransparency"], false);
    assert!(
        row["sidebarDelta"].as_f64().unwrap() >= 12.0,
        "translucent sidebar did not reveal the immediately underlying owned backdrop: {row}"
    );
}
