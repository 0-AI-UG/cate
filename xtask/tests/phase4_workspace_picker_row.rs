#![cfg(target_os = "macos")]

use std::{env, fs, path::Path, process::Command};

#[test]
#[cfg_attr(
    not(feature = "signed-native-tests"),
    ignore = "requires the signed desktop fixture and the macOS console"
)]
fn mounted_forget_action_is_beside_its_recent_workspace_below_the_heading() {
    let app = env::var_os("CATE_TEST_SIGNED_DESKTOP")
        .expect("provide a signed desktop and use the native console lock");
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["test-native", "--desktop-workspace-history"])
        .arg(app)
        .env("CATE_NATIVE_WORKSPACE_PICKER_ROW_LAYOUT", "1")
        .output()
        .expect("run the signed workspace history probe");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    let report = stderr
        .lines()
        .find_map(|line| line.strip_prefix("Native window evidence in "))
        .expect("the native probe did not publish an evidence directory");
    let receipt = fs::read(Path::new(report).join("desktop-workspace-history.json")).unwrap();
    let result: serde_json::Value = serde_json::from_slice(&receipt).unwrap();
    assert_eq!(result["forgetAlignedWithRecentRow"], true);
}
