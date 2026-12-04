#![cfg(target_os = "macos")]

use std::{env, process::Command};

#[test]
#[ignore = "gap: files-save-path-dialog-controls"]
fn mounted_save_path_dialog_keeps_the_root_and_requires_replacement_confirmation() {
    let bundle = env::var_os("CATE_NATIVE_FIXTURE_EDITOR_APP")
        .expect("inject the signed Editor development bundle");
    let engine = env::var_os("CATE_NATIVE_FIXTURE_ENGINE").expect("inject its matching engine");
    let seed = env::var_os("CATE_NATIVE_FIXTURE_SEED").expect("inject its matching fixture seeder");
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["test-native", "--desktop-files"])
        .arg(bundle)
        .env("CATE_NATIVE_SAVE_PATH_DIALOG", "1")
        .env("CATE_NATIVE_FIXTURE_ENGINE", engine)
        .env("CATE_NATIVE_FIXTURE_SEED", seed)
        .output()
        .expect("launch the signed Save Path Dialog probe");
    assert!(
        output.status.success(),
        "Save Path Dialog controls failed\n{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
}
