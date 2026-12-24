#![cfg(all(target_os = "macos", feature = "e2e"))]

use serde_json::Value;
use std::{fs, path::Path, process::Command};

#[test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
fn signed_view_menu_actions_follow_the_focused_main_window_and_survive_its_close() {
    let xtask =
        std::env::var_os("CATE_NATIVE_FIXTURE_XTASK").expect("inject the native fixture xtask");
    let app = std::env::var_os("CATE_NATIVE_FIXTURE_WINDOW_REGISTRY_APP")
        .expect("inject the private signed desktop app");
    let output = Command::new(xtask)
        .args(["test-native", "--desktop-app-shell"])
        .arg(app)
        .env("CATE_NATIVE_APP_SHELL_FOCUS_ROUTING", "1")
        .output()
        .expect("run the signed main-window action routing probe");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    print!("{stderr}");
    assert!(
        output.status.success(),
        "native main-window routing failed:\n{stdout}\n{stderr}"
    );
    let report = stderr
        .lines()
        .find_map(|line| line.strip_prefix("Native window evidence in "))
        .expect("the native probe did not publish an evidence directory");
    let summary = fs::read_to_string(Path::new(report).join("desktop-app-shell.json")).unwrap();
    let result: Value = serde_json::from_str(summary.lines().last().unwrap()).unwrap();
    println!("{result}");
    assert!(result["steps"].as_array().unwrap().iter().any(|step| {
        step == "the View menu follows the focused main window and falls back after it closes"
    }));
}
