#![cfg(target_os = "macos")]

use std::{env, fs, path::Path, process::Command};

#[test]
#[ignore = "requires a matching signed desktop and an unlocked macOS console"]
fn shift_selecting_a_second_node_returns_keyboard_input_to_the_canvas() {
    let result = signed_canvas("nested-canvas-multi-selection-focus");
    assert_eq!(result["canvasKeyboardWithBothNodesSelected"], true);
}

#[test]
#[ignore = "requires a matching signed desktop and an unlocked macOS console"]
fn retiring_the_selected_terminal_preserves_another_keyboard_owner() {
    let result = signed_canvas("nested-canvas-external-focus");
    assert_eq!(result["terminalRetiredWithoutStealingTextFieldFocus"], true);
}

fn signed_canvas(mode: &str) -> serde_json::Value {
    let bundle = env::var_os("CATE_NATIVE_FIXTURE_CANVAS_SELECTION_APP")
        .expect("provide the matching signed desktop bundle");
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["test-native", "--desktop-dock"])
        .arg(bundle)
        .env("CATE_NATIVE_DOCK_LAYOUT_CASE", mode)
        .output()
        .expect("launch the signed Canvas focus probe");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let diagnostics = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stdout}{diagnostics}");

    let report = diagnostics
        .lines()
        .find_map(|line| line.strip_prefix("Native window evidence in "))
        .expect("the signed Dock probe reported no evidence directory");
    let result: serde_json::Value =
        serde_json::from_slice(&fs::read(Path::new(report).join("desktop-dock.json")).unwrap())
            .unwrap();
    println!("signed Canvas focus evidence in {report}: {result}");
    result
}
