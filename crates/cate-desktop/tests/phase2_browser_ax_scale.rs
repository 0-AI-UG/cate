#![cfg(all(target_os = "macos", feature = "e2e"))]

use std::process::Command;

#[test]
#[ignore = "gap: browser-native-large-ax-tree"]
fn a_rendered_page_exposes_all_ten_thousand_controls_within_the_observation_budget() {
    let xtask = std::env::var_os("CATE_NATIVE_FIXTURE_XTASK")
        .expect("the Browser Accessibility test requires a fixture xtask executable");
    let application = std::env::var_os("CATE_NATIVE_FIXTURE_BROWSER_APP")
        .expect("the Browser Accessibility test requires a signed private development app");
    let output = Command::new(xtask)
        .args(["test-native", "--desktop-browser-title-drag"])
        .arg(application)
        .env("CATE_NATIVE_BROWSER_AX_SCALE", "1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "native Browser Accessibility fixture failed:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
