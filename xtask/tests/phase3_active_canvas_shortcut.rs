#![cfg(target_os = "macos")]

use std::{env, fs, path::Path, process::Command, sync::OnceLock};

#[test]
#[ignore = "requires a freshly rebuilt signed desktop and an unlocked macOS console"]
fn command_t_creates_a_terminal_only_on_the_active_secondary_canvas() {
    let result = signed_canvas("active-canvas-shortcut");
    assert_eq!(result["commandTCreatesTerminalOnActiveCanvas"], true);
    assert_eq!(result["primaryCanvasUnchanged"], true);
}

#[test]
#[ignore = "requires a freshly rebuilt signed desktop and an unlocked macOS console"]
fn returning_to_a_canvas_restores_its_remembered_zoom_and_terminal_position() {
    assert_eq!(signed_camera()["restoredSecondaryCanvasCamera"], true);
}

#[test]
#[cfg_attr(
    not(feature = "signed-native-tests"),
    ignore = "requires the signed desktop fixture and the macOS console"
)]
fn the_empty_primary_canvas_starts_with_its_own_zoom_after_switching_tabs() {
    let result = signed_camera();
    assert_eq!(
        result["unfittedPrimaryCameraStartsAtNormalZoom"], true,
        "{result}"
    );
}

fn signed_camera() -> &'static serde_json::Value {
    static CAMERA: OnceLock<serde_json::Value> = OnceLock::new();
    CAMERA.get_or_init(|| signed_canvas("active-canvas-camera"))
}

fn signed_canvas(mode: &str) -> serde_json::Value {
    let bundle = env::var_os("CATE_NATIVE_FIXTURE_ACTIVE_CANVAS_APP")
        .expect("provide the matching signed desktop bundle");
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["test-native", "--desktop-dock"])
        .arg(bundle)
        .env("CATE_NATIVE_DOCK_LAYOUT_CASE", mode)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let diagnostics = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stdout}{diagnostics}");

    let report = diagnostics
        .lines()
        .find_map(|line| line.strip_prefix("Native window evidence in "))
        .expect("the signed Dock probe reported no evidence directory");
    let result: serde_json::Value =
        serde_json::from_slice(&fs::read(Path::new(report).join("desktop-dock.json")).unwrap())
            .unwrap();
    println!("signed Canvas evidence in {report}: {result}");
    result
}
