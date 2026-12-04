#![cfg(target_os = "macos")]

use std::{env, process::Command};

#[test]
#[ignore = "gap: browser-password-manager-full-content-area"]
fn mounted_browser_password_manager_uses_the_complete_content_area() {
    let app = env::var_os("CATE_NATIVE_FIXTURE_BROWSER_APP")
        .expect("provide the signed private Browser development fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["test-native", "--desktop-browser-panel-dev"])
        .arg(app)
        .env("CATE_NATIVE_BROWSER_PASSWORD_MANAGER_CONTENT", "1")
        .output()
        .expect("run the signed Browser Password manager content fixture");
    assert!(
        output.status.success(),
        "the signed Browser Password manager content fixture failed\n{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
