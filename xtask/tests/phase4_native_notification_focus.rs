#![cfg(target_os = "macos")]

use std::{env, process::Command};

#[test]
#[ignore = "gap: native-notification-toast-focus-verification"]
fn clicking_a_native_agent_toast_activates_and_focuses_its_inactive_terminal_tab() {
    let app = env::var_os("CATE_NATIVE_FIXTURE_NOTIFICATION_APP")
        .expect("inject the signed agent-resume development bundle");
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["test-native", "--desktop-agent-resume"])
        .arg(app)
        .env("CATE_NATIVE_FIXTURE_NOTIFICATION_FOCUS", "1")
        .output()
        .expect("run the signed notification focus probe");
    assert!(
        output.status.success(),
        "the signed notification focus probe failed\n{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
