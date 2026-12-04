#![cfg(target_os = "macos")]

use std::{env, process::Command};

#[test]
#[ignore = "gap: desktop-renderer-all-panel-kinds-signed-verification"]
fn all_non_canvas_panel_kinds_mount_together_without_render_errors() {
    let app = env::var_os("CATE_TEST_SIGNED_DESKTOP")
        .expect("provide the signed desktop fixture and take the native console lock");
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["test-native", "--desktop-app-shell"])
        .arg(app)
        .env("CATE_NATIVE_APP_SHELL_ALL_PANELS", "1")
        .output()
        .expect("run the signed desktop panel catalog fixture");

    assert!(
        output.status.success(),
        "the signed panel catalog fixture failed\n{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
