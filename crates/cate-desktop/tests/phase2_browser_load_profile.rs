#![cfg(all(target_os = "macos", feature = "e2e"))]

use serde_json::Value;
use std::{fs, path::Path, process::Command};

fn verify_network_load_gesture(gesture: &str) {
    let xtask = std::env::var_os("CATE_NATIVE_FIXTURE_XTASK")
        .expect("the Browser load profile requires a fixture xtask executable");
    let application = std::env::var_os("CATE_NATIVE_FIXTURE_BROWSER_APP")
        .expect("the Browser load profile requires a signed private development app");
    let output = Command::new(xtask)
        .args(["test-native", "--desktop-browser-panel-dev"])
        .arg(application)
        .env("CATE_NATIVE_BROWSER_LOAD_GESTURE", gesture)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "the signed Browser load fixture failed for {gesture}:\n{}\n{stderr}",
        String::from_utf8_lossy(&output.stdout)
    );

    let report = stderr
        .lines()
        .find_map(|line| line.strip_prefix("Native window evidence in "))
        .expect("the runner must identify the native result");
    let result_file = Path::new(report).join("desktop-browser-panel-dev.json");
    let text = fs::read_to_string(&result_file).unwrap();
    let result: Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
    println!("{}\n{result}", result_file.display());
    assert_eq!(result["browserLoadUsedZoom"], u32::from(gesture == "zoom"));
    assert_eq!(result["browserLoadDocumentRequests"], 1);
    assert_eq!(result["browserLoadSlowImageDelayMs"], 4500);
    let elapsed = result["browserLoadTransformDuringNetworkMs"]
        .as_u64()
        .unwrap();
    assert!(
        elapsed < 4500,
        "observed transform after the image response"
    );
}

#[test]
fn native_canvas_pans_while_the_browser_waits_for_a_slow_image() {
    verify_network_load_gesture("pan");
}

#[test]
fn native_canvas_zooms_while_the_browser_waits_for_a_slow_image() {
    verify_network_load_gesture("zoom");
}
