#![cfg(all(target_os = "macos", feature = "e2e"))]

use serde_json::Value;
use std::{fs, path::Path, process::Command};

fn capture_native_browser_window(mode: &str, fields: u64) {
    let xtask = std::env::var_os("CATE_NATIVE_FIXTURE_XTASK")
        .expect("the Browser capture test requires a fixture xtask executable");
    let application = std::env::var_os("CATE_NATIVE_FIXTURE_BROWSER_APP")
        .expect("the Browser capture test requires a signed private development app");
    let output = Command::new(xtask)
        .args(["test-native", "--desktop-browser-panel-dev"])
        .arg(application)
        .env("CATE_NATIVE_BROWSER_SCREENSHOT_CASE", mode)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "native Browser capture failed for {mode}:\n{stdout}\n{stderr}"
    );

    let evidence_dir = stderr
        .lines()
        .find_map(|line| line.strip_prefix("Native window evidence in "))
        .expect("the runner must identify the captured fixture evidence");
    let result_file = Path::new(evidence_dir).join("desktop-browser-panel-dev.json");
    let text = fs::read_to_string(&result_file).unwrap();
    let result: Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
    assert_eq!(result["browserScreenshotCase"], mode);
    assert_eq!(result["browserWindowImageFormat"], "PNG");
    assert_eq!(result["browserScreenshotFields"], fields);
    assert!(result["browserWindowCaptureMs"].as_u64().is_some());
    let rgba = result["browserWindowSampleRGBA"].as_array().unwrap();
    assert_eq!(rgba.len(), 4);
    for (actual, expected) in rgba.iter().zip([20, 180, 70, 255]) {
        assert!(actual.as_i64().unwrap().abs_diff(expected) <= 5, "{rgba:?}");
    }
    println!("{}\n{result}", result_file.display());
}

#[test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
fn an_opaque_document_shows_the_rgb_swatch_in_its_native_window_png() {
    capture_native_browser_window("opaque", 0);
}

#[test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
fn a_transparent_document_shows_the_rgb_swatch_in_its_native_window_png() {
    capture_native_browser_window("transparent", 0);
}

#[test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
fn a_native_window_capture_records_pixels_after_the_500_field_document_is_ready() {
    capture_native_browser_window("dense", 500);
}
