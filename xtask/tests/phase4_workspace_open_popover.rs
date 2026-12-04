#![cfg(target_os = "macos")]

use std::{env, fs, path::Path, process::Command};

#[test]
#[ignore = "gap: native-open-workspace-sidebar-popover"]
fn mounted_workspace_picker_anchors_to_its_sidebar_trigger_and_dismisses_outside() {
    let app = env::var_os("CATE_TEST_SIGNED_DESKTOP")
        .expect("provide a signed desktop and use the native console lock");
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["test-native", "--desktop-app-shell"])
        .arg(app)
        .env("CATE_NATIVE_APP_SHELL_WORKSPACE_POPOVER", "1")
        .output()
        .expect("run the signed workspace popover probe");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    let report = stderr
        .lines()
        .find_map(|line| line.strip_prefix("Native window evidence in "))
        .expect("the native probe did not publish an evidence directory");
    let receipt = fs::read(Path::new(report).join("desktop-app-shell.json")).unwrap();
    let result: serde_json::Value = serde_json::from_slice(&receipt).unwrap();
    assert_eq!(result["workspacePopoverAnchoredAndDismissed"], true);
}
