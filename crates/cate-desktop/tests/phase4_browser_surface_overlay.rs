#![cfg(all(target_os = "macos", feature = "e2e"))]

use std::{fs, path::Path, process::Command};

#[test]
#[ignore = "gap: browser-surface-late-menu-occlusion-verification"]
fn a_late_browser_menu_covers_the_guest_until_dismissed() {
    let xtask = std::env::var_os("CATE_NATIVE_FIXTURE_XTASK")
        .expect("the Browser overlay test requires a fixture xtask executable");
    let application = std::env::var_os("CATE_NATIVE_FIXTURE_BROWSER_APP")
        .expect("the Browser overlay test requires a signed private development app");
    let output = Command::new(xtask)
        .args(["test-native", "--desktop-browser-panel-dev"])
        .arg(application)
        .env("CATE_NATIVE_BROWSER_SURFACE_OVERLAY", "1")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "native Browser overlay fixture failed:\n{stdout}\n{stderr}"
    );
    let evidence_dir = stderr
        .lines()
        .find_map(|line| line.strip_prefix("Native window evidence in "))
        .expect("the runner must identify the captured fixture evidence");
    let result_file = Path::new(evidence_dir).join("desktop-browser-panel-dev.json");
    let evidence = fs::read_to_string(&result_file).unwrap();
    let result: serde_json::Value = serde_json::from_str(evidence.lines().last().unwrap()).unwrap();
    assert_eq!(result["lateOverlayCoveredGuest"], 1);
    assert_eq!(result["hiddenOverlayRevealedGuest"], 1);
    assert_eq!(result["browserPageRequests"], 1);
    println!("{}\n{result}", result_file.display());
}
