#![cfg(all(target_os = "macos", feature = "e2e"))]

use serde_json::Value;
use std::{fs, path::Path, process::Command, sync::Mutex};

static PROFILES: Mutex<()> = Mutex::new(());

fn run_native_browser_profile(option: &str, value: &str) -> Value {
    let _sequence = PROFILES.lock().unwrap_or_else(|error| error.into_inner());
    let xtask = std::env::var_os("CATE_NATIVE_FIXTURE_XTASK")
        .expect("the Browser profile requires a fixture xtask executable");
    let application = std::env::var_os("CATE_NATIVE_FIXTURE_BROWSER_APP")
        .expect("the Browser profile requires a signed private development app");
    let output = Command::new(xtask)
        .args(["test-native", "--desktop-browser-panel-dev"])
        .arg(application)
        .env(option, value)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "the signed Browser profile failed for {option}={value}:\n{}\n{stderr}",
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
    result
}

fn verify_network_load_gesture(gesture: &str) {
    let result = run_native_browser_profile("CATE_NATIVE_BROWSER_LOAD_GESTURE", gesture);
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
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
fn native_canvas_pans_while_the_browser_waits_for_a_slow_image() {
    verify_network_load_gesture("pan");
}

#[test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
fn native_canvas_zooms_while_the_browser_waits_for_a_slow_image() {
    verify_network_load_gesture("zoom");
}

#[test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
fn observe_a_manual_page_timer_while_its_native_window_is_hidden() {
    let result = run_native_browser_profile("CATE_NATIVE_BROWSER_TIMER_PROFILE", "1");
    assert_eq!(result["browserHiddenManualSampleMs"], 2000);
    assert_eq!(result["browserHiddenSettleMs"], 1500);
    assert!(result["browserHiddenTimerReports"].as_u64().unwrap() >= 2);
    assert!(result["browserHiddenManualTicksObserved"].as_u64().unwrap() > 0);
}

#[test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
fn four_mounted_start_pages_defer_native_host_memory_until_first_manual_navigation() {
    let result = run_native_browser_profile("CATE_NATIVE_BROWSER_START_MEMORY", "1");
    assert_eq!(result["browserStartPagesBeforeNavigation"], 4);
    assert_eq!(result["browserHostsBeforeNavigation"], 0);
    assert_eq!(result["browserHostsAfterNavigation"], 1);
    assert_eq!(result["browserStartPagesAfterNavigation"], 3);
    assert!(result["browserFirstHostPhysicalBytes"].as_u64().unwrap() > 0);
}
