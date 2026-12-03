#![cfg(target_os = "macos")]

use std::{env, process::Command};

#[test]
#[ignore = "gap: terminal-image-drop-indicator"]
fn a_native_image_drag_into_the_terminal_exposes_the_paste_path_indicator() {
    let bundle =
        env::var_os("CATE_NATIVE_FIXTURE_NODE_DRAG_APP").expect("inject the signed Canvas bundle");
    let engine =
        env::var_os("CATE_NATIVE_FIXTURE_ENGINE").expect("inject the matching fixture engine");
    let seed = env::var_os("CATE_NATIVE_FIXTURE_SEED").expect("inject the matching fixture seeder");
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["test-native", "--desktop-canvas-drop"])
        .arg(bundle)
        .env("CATE_NATIVE_TERMINAL_IMAGE_INDICATOR", "1")
        .env("CATE_NATIVE_FIXTURE_ENGINE", engine)
        .env("CATE_NATIVE_FIXTURE_SEED", seed)
        .output()
        .expect("run the signed terminal image drag probe");
    if !output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("the mounted terminal did not expose Drop to paste path"),
            "native fixture failed before its image drag assertion\n{stdout}{stderr}"
        );
        panic!(
            "the terminal must expose its image-drop feedback inside the Canvas\n{stdout}{stderr}"
        );
    }
}
