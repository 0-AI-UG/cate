#![cfg(all(target_os = "macos", feature = "e2e"))]

use cate_protocol::browser_host::BOOTSTRAP_VERSION;
use std::{path::Path, process::Command};

/// The staged host over its real control pipes: typed text, then Command-A,
/// C, X and V with the text only these presses lend and return.
#[test]
fn command_keys_select_copy_cut_and_paste_in_a_live_servo_page() {
    check_live_page("--routed-key-presses");
}

/// Also Command-Z and Shift-Command-Z in a field, and typing, pasting and
/// deleting in an element with `contenteditable`.
#[test]
#[ignore = "gap: browser-field-undo and browser-rich-text-editing"]
fn fields_undo_and_editable_elements_take_text_in_a_live_servo_page() {
    check_live_page("--routed-page-editing");
}

fn check_live_page(mode: &str) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    let host = root.join(format!(
        "target/servo-dev-stage-v{BOOTSTRAP_VERSION}/cate-browser-host"
    ));
    assert!(
        host.is_file(),
        "the audited Servo development stage is required"
    );
    let output = Command::new("python3")
        .arg("-B")
        .arg(root.join("fixtures/browser-surface/launch/run.py"))
        .arg("--host")
        .arg(host)
        .args(["--routed-frames", mode])
        .args(["--browser-protocol-version", &BOOTSTRAP_VERSION.to_string()])
        .current_dir(root)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success()
            && stdout.contains("Metal observed edited form submission and retained frame 1."),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
