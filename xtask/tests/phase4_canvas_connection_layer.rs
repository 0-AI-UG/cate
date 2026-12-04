#![cfg(target_os = "macos")]

use std::{env, process::Command};

#[test]
#[ignore = "gap: canvas-relation-saved-label-library"]
fn mounted_relation_editor_renames_reuses_and_removes_private_saved_labels() {
    let app = env::var_os("CATE_NATIVE_FIXTURE_RELATIONS_APP")
        .expect("inject the signed Relations development bundle for this native test");
    let engine = env::var_os("CATE_NATIVE_FIXTURE_ENGINE")
        .expect("inject the fixture engine that matches the Relations development bundle");
    let seed = env::var_os("CATE_NATIVE_FIXTURE_SEED").expect("inject the matching fixture seeder");
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["test-native", "--desktop-relations"])
        .arg(app)
        .env("CATE_NATIVE_RELATION_SAVED_LABELS", "1")
        .env("CATE_NATIVE_FIXTURE_ENGINE", engine)
        .env("CATE_NATIVE_FIXTURE_SEED", seed)
        .output()
        .expect("launch the signed saved relationship labels probe");
    assert!(
        output.status.success(),
        "the signed saved relationship labels probe failed\n{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
