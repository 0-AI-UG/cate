#![cfg(target_os = "macos")]

use std::{env, process::Command};

#[test]
#[cfg_attr(
    not(feature = "signed-native-tests"),
    ignore = "requires the signed desktop fixture and the macOS console"
)]
fn mounted_terminal_tab_keeps_its_caption_and_clears_the_working_status() {
    let app = env::var_os("CATE_NATIVE_FIXTURE_AGENT_TITLE_APP")
        .expect("inject the signed agent-resume development bundle");
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["test-native", "--desktop-agent-resume"])
        .arg(app)
        .env("CATE_NATIVE_FIXTURE_AGENT_TAB_ACTIVITY", "1")
        .output()
        .expect("run the signed agent tab activity probe");
    assert!(
        output.status.success(),
        "the signed agent tab activity probe failed\n{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
