#![cfg(all(target_os = "macos", feature = "e2e"))]

use std::process::Command;

#[test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
fn the_decoded_native_browser_window_png_has_exact_opaque_composited_alpha_samples() {
    let xtask = std::env::var_os("CATE_NATIVE_FIXTURE_XTASK")
        .expect("the native Browser PNG test requires the fixture xtask executable");
    let application = std::env::var_os("CATE_NATIVE_FIXTURE_BROWSER_APP")
        .expect("the native Browser PNG test requires its signed private development app");
    let output = Command::new(xtask)
        .args(["test-native", "--desktop-browser-panel-dev"])
        .arg(application)
        .env("CATE_NATIVE_BROWSER_PNG_SWATCHES", "1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "native Browser PNG fixture failed:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
