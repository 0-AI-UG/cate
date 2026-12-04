#![cfg(target_os = "macos")]

use std::{env, process::Command};

#[test]
#[ignore = "gap: desktop-canvas-keep-awake-hover"]
fn the_canvas_keep_awake_button_opens_duration_choices_on_hover() {
    let bundle = env::var_os("CATE_NATIVE_FIXTURE_CANVAS_POWER_APP")
        .expect("inject the signed Canvas development bundle");
    let engine = env::var_os("CATE_NATIVE_FIXTURE_ENGINE")
        .expect("inject the fixture engine that matches the signed bundle");
    let seed = env::var_os("CATE_NATIVE_FIXTURE_SEED").expect("inject the matching fixture seeder");
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["test-native", "--desktop-power"])
        .arg(bundle)
        .env("CATE_NATIVE_CANVAS_KEEP_AWAKE", "1")
        .env("CATE_NATIVE_FIXTURE_ENGINE", engine)
        .env("CATE_NATIVE_FIXTURE_SEED", seed)
        .output()
        .expect("launch the signed Canvas power probe");
    if !output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        panic!(
            "the Canvas Keep Awake button must expose duration choices, count down, and toggle\n{stdout}{stderr}"
        );
    }
}
