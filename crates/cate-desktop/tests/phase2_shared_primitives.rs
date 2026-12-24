#![cfg(all(target_os = "macos", feature = "e2e"))]

use serde_json::Value;
use std::process::Command;

#[test]
#[ignore = "gap: native-loading-button-busy-semantics"]
fn mounted_loading_button_reports_busy_and_disabled_to_accessibility() {
    let fixture = std::env::var_os("CATE_NATIVE_FIXTURE_SHARED_PRIMITIVES")
        .expect("inject the signed phase2_shared_primitives example");
    let observer = std::env::var_os("CATE_NATIVE_FIXTURE_SHARED_CONTROLS_AX")
        .expect("inject the shared controls Accessibility fixture");
    let mut app = Command::new(fixture).arg("loading").spawn().unwrap();
    let output = Command::new(observer).arg(app.id().to_string()).output();
    let _ = app.kill();
    app.wait().unwrap();
    let output = output.unwrap();
    assert!(
        output.status.success(),
        "could not observe the owned loading button: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let outcome: Value = serde_json::from_slice(&output.stdout).unwrap();
    println!("{outcome}");
    assert_eq!(outcome["label"], "Saving");
    assert!(
        outcome["enabled"] == false && outcome["busy"] == true,
        "the mounted Saving button needs native disabled and busy states"
    );
}
