#![cfg(all(target_os = "macos", feature = "e2e"))]

use serde_json::Value;
use std::{fs, path::Path, process::Command};

fn verify_pty_browser_cli(mode: &str) -> Value {
    let xtask = std::env::var_os("CATE_NATIVE_FIXTURE_XTASK")
        .expect("the Browser CLI test requires a fixture xtask executable");
    let application = std::env::var_os("CATE_NATIVE_FIXTURE_BROWSER_APP")
        .expect("the Browser CLI test requires a signed private development app");
    let cli = std::env::var_os("CATE_TEST_CLI")
        .expect("the real private terminal requires an explicit cate CLI executable");

    let output = Command::new(xtask)
        .args(["test-native", "--desktop-browser-panel-dev"])
        .arg(application)
        .env("CATE_NATIVE_FIXTURE_BROWSER_CLI", cli)
        .env("CATE_NATIVE_FIXTURE_BROWSER_CLI_MODE", mode)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "native Browser terminal fixture failed for {mode}:\n{stdout}\n{stderr}"
    );

    let evidence_dir = stderr
        .lines()
        .find_map(|line| line.strip_prefix("Native window evidence in "))
        .expect("the runner must identify the captured fixture evidence");
    let result_file = Path::new(evidence_dir).join("desktop-browser-panel-dev.json");
    let text = fs::read_to_string(&result_file).unwrap();
    let result = serde_json::from_str(text.lines().last().unwrap()).unwrap();
    println!("{}\n{result}", result_file.display());
    result
}

#[test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
fn the_real_pty_browser_cli_drives_a_mounted_tab_and_submits_the_typed_form() {
    let result = verify_pty_browser_cli("actions");
    assert_eq!(result["browserCliActiveTab"], 1);
    assert_eq!(result["browserCliActions"], 3);
    assert_eq!(result["browserCliFormSubmissions"], 1);
    assert_eq!(result["browserCliRemainingTabs"], 1);
}

#[test]
#[ignore = "gap: cli-browser-native-snapshot"]
fn the_real_pty_browser_cli_can_snapshot_its_mounted_tab_with_an_image() {
    let result = verify_pty_browser_cli("snapshot");
    assert_eq!(result["browserCliSnapshots"], 1);
}
