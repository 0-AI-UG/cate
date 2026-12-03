#![cfg(target_os = "macos")]

use std::{env, process::Command};

#[test]
#[ignore = "gap: files-tree-virtual-scroll"]
fn scrolling_files_mounts_the_new_range_without_retaining_all_rows() {
    let bundle = env::var_os("CATE_NATIVE_FIXTURE_FILES_ROWS_APP")
        .expect("inject the signed Files development bundle");
    let engine = env::var_os("CATE_NATIVE_FIXTURE_ENGINE")
        .expect("inject the fixture engine that matches the signed bundle");
    let seed = env::var_os("CATE_NATIVE_FIXTURE_SEED").expect("inject its matching fixture seeder");
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["test-native", "--desktop-files"])
        .arg(bundle)
        .env("CATE_NATIVE_VIRTUAL_FILES_ROWS", "1")
        .env("CATE_NATIVE_FIXTURE_ENGINE", engine)
        .env("CATE_NATIVE_FIXTURE_SEED", seed)
        .output()
        .expect("launch the signed Files virtual rows probe");
    if !output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("the Files tree kept")
                && stderr.contains("rows mounted after scrolling"),
            "native fixture failed away from its Files row assertion\n{stdout}{stderr}"
        );
        panic!("scrolling must keep a bounded set of Files rows mounted\n{stdout}{stderr}");
    }
}
