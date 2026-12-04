#![cfg(target_os = "macos")]

use std::{env, process::Command};

fn verify_retention(mode: &str) {
    let app = env::var_os("CATE_TEST_SIGNED_DESKTOP")
        .expect("provide the signed desktop fixture and take the native console lock");
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["test-native", "--desktop-review"])
        .arg(app)
        .env("CATE_NATIVE_REPOSITORY_DIFF_ROWS", mode)
        .output()
        .expect("run the signed repository diff retention probe");

    assert!(
        output.status.success(),
        "the signed repository diff retention probe failed\n{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
#[ignore = "gap: repository-diff-offscreen-keyboard-focus"]
fn mounted_repository_diff_releases_its_protected_row_on_blur() {
    verify_retention("focus");
}

#[test]
#[ignore = "gap: repository-diff-offscreen-selection"]
fn mounted_repository_diff_releases_its_selected_intermediate_row_on_clear() {
    verify_retention("selection");
}
