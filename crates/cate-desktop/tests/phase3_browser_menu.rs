#![cfg(all(target_os = "macos", feature = "e2e"))]

use serde_json::Value;
use std::{fs, path::Path, process::Command};

fn browser_menu(case: &str) -> Value {
    let xtask = std::env::var_os("CATE_NATIVE_FIXTURE_XTASK")
        .expect("inject the native fixture xtask executable");
    let app = std::env::var_os("CATE_NATIVE_FIXTURE_BROWSER_APP")
        .expect("inject the signed private Desktop app");
    let output = Command::new(xtask)
        .args(["test-native", "--desktop-shell"])
        .arg(app)
        .env("CATE_NATIVE_FIXTURE_BROWSER_MENU_CASE", case)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    let report = stderr
        .lines()
        .find_map(|line| line.strip_prefix("Native window evidence in "))
        .expect("native runner did not identify its report");
    let report = Path::new(report);
    println!("Browser menu {case} evidence in {}", report.display());
    assert!(
        output.status.success(),
        "{}\n{stderr}",
        fs::read_to_string(report.join("desktop-shell.err")).unwrap_or_default()
    );
    let result = fs::read_to_string(report.join("desktop-shell.json")).unwrap();
    serde_json::from_str(result.lines().last().unwrap()).unwrap()
}

#[test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
fn mounted_browser_menu_leaves_bookmark_preferences_in_settings() {
    let result = browser_menu("preferences");
    assert_eq!(result["preferencesOutsideBrowserMenu"], true);
}

#[test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
fn second_physical_click_closes_the_mounted_browser_menu_without_reopening() {
    let result = browser_menu("close");
    assert_eq!(result["secondClickClosesWithoutReopening"], true);
}

#[test]
#[ignore = "gap: browser-menu-page-zoom-controls"]
fn mounted_browser_menu_reports_and_applies_each_page_zoom_control() {
    let result = browser_menu("zoom");
    let initial = result["initialZoom"].as_u64().unwrap();
    assert_eq!(initial, 100);
    assert!(result["reducedZoom"].as_u64().unwrap() < initial);
    assert_eq!(result["resetZoom"], initial);
    assert!(result["increasedZoom"].as_u64().unwrap() > initial);
}
