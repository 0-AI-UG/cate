#![cfg(target_os = "macos")]

use cate_protocol::browser_host::BOOTSTRAP_VERSION;
use std::{path::Path, process::Command};

const CHECKBOX_FIXTURE: &str =
    include_str!("../../../fixtures/browser-surface/launch/phase2_ax_styled_checkbox.py");

fn click_styled_checkbox(kind: &str) {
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
        .args(["-I", "-B", "-c", CHECKBOX_FIXTURE])
        .arg(root)
        .arg(host)
        .arg(BOOTSTRAP_VERSION.to_string())
        .arg(kind)
        .current_dir(root)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "the signed headless Browser {kind} checkbox failed:\n{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    println!("{stdout}");
}

#[test]
#[ignore = "requires the audited Servo development stage"]
fn native_pointer_activates_a_boxless_checkbox_through_its_wrapping_label() {
    click_styled_checkbox("nested");
}

#[test]
#[ignore = "requires the audited Servo development stage"]
fn native_pointer_activates_a_transparent_checkbox_through_its_associated_label() {
    click_styled_checkbox("associated");
}
