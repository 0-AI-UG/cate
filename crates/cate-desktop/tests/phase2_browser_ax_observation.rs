#![cfg(target_os = "macos")]

use std::process::Command;

#[test]
#[ignore = "gap: browser-native-ax-hierarchy"]
fn a_rendered_browser_form_exposes_its_text_field_and_button_under_the_page() {
    let xtask = std::env::var_os("CATE_NATIVE_FIXTURE_XTASK")
        .expect("the native Browser AX test requires the fixture xtask executable");
    let application = std::env::var_os("CATE_NATIVE_FIXTURE_BROWSER_APP")
        .expect("the native Browser AX test requires its signed private development app");
    let output = Command::new(xtask)
        .args(["test-native", "--desktop-browser-title-drag"])
        .arg(application)
        .env("CATE_NATIVE_BROWSER_AX_FIELDS", "1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "native Browser AX fixture failed:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
