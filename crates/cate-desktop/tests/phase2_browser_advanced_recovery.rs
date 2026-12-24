#![cfg(all(target_os = "macos", feature = "e2e"))]

use serde_json::Value;
use std::{fs, path::Path, process::Command};

fn run_recovery_probe(flag: &str) -> Value {
    let xtask = std::env::var_os("CATE_NATIVE_FIXTURE_XTASK")
        .expect("the Browser recovery test requires a fixture xtask executable");
    let application = std::env::var_os("CATE_NATIVE_FIXTURE_BROWSER_APP")
        .expect("the Browser recovery test requires a signed private development app");
    let output = Command::new(xtask)
        .args(["test-native", "--desktop-browser-panel-dev"])
        .arg(application)
        .env(flag, "1")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "native Browser recovery fixture failed:\n{stdout}\n{stderr}"
    );
    let evidence_dir = stderr
        .lines()
        .find_map(|line| line.strip_prefix("Native window evidence in "))
        .expect("the runner must identify the captured fixture evidence");
    let result_file = Path::new(evidence_dir).join("desktop-browser-panel-dev.json");
    let evidence = fs::read_to_string(&result_file).unwrap();
    let result = serde_json::from_str(evidence.lines().last().unwrap()).unwrap();
    println!("{}\n{result}", result_file.display());
    result
}

#[test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
fn the_signed_browser_reloads_fresh_pixels_at_the_same_tab_and_url() {
    let evidence = run_recovery_probe("CATE_NATIVE_BROWSER_RELOAD");
    assert_eq!(evidence["browserPageRequests"], 2);
    assert_eq!(evidence["browserReloads"], 1);
    assert_eq!(evidence["browserPixelStates"], 3);
    assert_eq!(evidence["browserHistoryVisitCount"], 2);
}

#[test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
fn try_again_renders_the_original_document_after_an_initial_frame_timeout() {
    let evidence = run_recovery_probe("CATE_NATIVE_BROWSER_RETRY");
    assert_eq!(evidence["browserRetries"], 1);
    assert_eq!(evidence["browserPageRequests"], 1);
}
