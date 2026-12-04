#![cfg(target_os = "macos")]

use std::{env, process::Command};

#[test]
#[ignore = "requires a freshly rebuilt signed desktop and an unlocked macOS console"]
fn command_t_creates_a_terminal_only_on_the_active_secondary_canvas() {
    let bundle = env::var_os("CATE_NATIVE_FIXTURE_ACTIVE_CANVAS_APP")
        .expect("provide the matching signed desktop bundle");
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["test-native", "--desktop-dock"])
        .arg(bundle)
        .env("CATE_NATIVE_DOCK_LAYOUT_CASE", "active-canvas-shortcut")
        .output()
        .unwrap();
    let result = String::from_utf8_lossy(&output.stdout);
    let diagnostics = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success()
            && result.contains("\"commandTCreatesTerminalOnActiveCanvas\":true")
            && result.contains("\"primaryCanvasUnchanged\":true"),
        "{result}{diagnostics}"
    );
}
