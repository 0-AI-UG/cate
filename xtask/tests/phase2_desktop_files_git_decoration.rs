#![cfg(target_os = "macos")]

use std::{env, process::Command};

#[test]
#[ignore = "gap: files-tree-git-decoration-badges"]
fn the_files_tree_distinguishes_modified_added_renamed_and_untracked_rows() {
    let bundle =
        env::var_os("CATE_NATIVE_FIXTURE_FILES_GIT_APP").expect("inject the signed Files bundle");
    let engine = env::var_os("CATE_NATIVE_FIXTURE_ENGINE")
        .expect("inject the fixture engine that matches the signed bundle");
    let seed = env::var_os("CATE_NATIVE_FIXTURE_SEED").expect("inject its matching fixture seeder");
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["test-native", "--desktop-files"])
        .arg(bundle)
        .env("CATE_NATIVE_FILES_GIT_DECORATIONS", "1")
        .env("CATE_NATIVE_FIXTURE_ENGINE", engine)
        .env("CATE_NATIVE_FIXTURE_SEED", seed)
        .output()
        .expect("launch the signed Files Git decoration probe");
    if !output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("the mounted Files tree did not expose Git decorations"),
            "native fixture failed away from its Files Git badge assertion\n{stdout}{stderr}"
        );
        panic!(
            "the Files tree must expose distinct decorations for changed rows\n{stdout}{stderr}"
        );
    }
}
