#![cfg(target_os = "macos")]

use std::{env, process::Command};

#[test]
#[ignore = "gap: detached-window-settings-locality"]
fn settings_requested_by_the_focused_detached_editor_stay_in_its_window() {
    let app =
        env::var_os("CATE_NATIVE_FIXTURE_DETACHED_APP").expect("inject the signed fixture app");
    let engine = env::var_os("CATE_NATIVE_FIXTURE_ENGINE").expect("inject the matching engine");
    let seed = env::var_os("CATE_NATIVE_FIXTURE_SEED").expect("inject the matching fixture seeder");
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["test-native", "--desktop-dock"])
        .arg(app)
        .env("CATE_NATIVE_DOCK_LAYOUT_CASE", "detached-panels-settings")
        .env("CATE_NATIVE_FIXTURE_ENGINE", engine)
        .env("CATE_NATIVE_FIXTURE_SEED", seed)
        .output()
        .expect("run the signed detached Settings locality probe");
    if !output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("posted key code")
                && stderr.contains("while the detached Cate window held focus")
                && stderr.contains("detached settings localization:"),
            "native fixture failed before the detached Settings assertion\n{stdout}{stderr}"
        );
        panic!(
            "the Settings search must appear only in the focused detached window\n{stdout}{stderr}"
        );
    }
}
