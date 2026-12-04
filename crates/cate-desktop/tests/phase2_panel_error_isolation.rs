#![cfg(all(target_os = "macos", feature = "e2e"))]

use serde_json::Value;
use std::{fs, path::Path, process::Command};

#[test]
#[ignore = "requires a signed private Browser app and the macOS console"]
fn mounted_browser_retries_its_inline_failure_without_replacing_the_sibling() {
    let xtask = std::env::var_os("CATE_NATIVE_FIXTURE_XTASK")
        .expect("inject the native fixture xtask executable");
    let application = std::env::var_os("CATE_NATIVE_FIXTURE_BROWSER_APP")
        .expect("inject the signed private Browser fixture app");
    let output = Command::new(xtask)
        .args(["test-native", "--desktop-browser-panel-dev"])
        .arg(application)
        .env("CATE_NATIVE_BROWSER_RETRY", "1")
        .env("CATE_NATIVE_FIXTURE_PANEL_ISOLATION", "1")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "signed Browser panel isolation fixture failed:\n{stdout}\n{stderr}"
    );
    let report = stderr
        .lines()
        .find_map(|line| line.strip_prefix("Native window evidence in "))
        .expect("native runner did not report its evidence directory");
    println!("{report}");
    let report = Path::new(report).join("desktop-browser-panel-dev.json");
    let payload = fs::read_to_string(report).unwrap();
    let outcome: Value = serde_json::from_str(payload.lines().last().unwrap()).unwrap();
    println!("{outcome}");
    for assertion in [
        "inlineBrowserFailure",
        "siblingActivatedDuringFailure",
        "fallbackCleared",
        "browserRetries",
        "browserPageRequests",
    ] {
        assert_eq!(outcome[assertion], 1, "{assertion}");
    }
}
