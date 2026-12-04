#![cfg(all(target_os = "macos", feature = "e2e"))]

use cate_protocol::browser_host::BOOTSTRAP_VERSION;
use std::{path::Path, process::Command};

#[test]
fn explicit_manual_slot_retirement_reopens_the_page_without_losing_a_live_unsaved_form() {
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
        .arg(root.join("fixtures/browser-surface/launch/phase2_browser_memory.py"))
        .arg(host)
        .arg(BOOTSTRAP_VERSION.to_string())
        .current_dir(root)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "native Browser memory retention fixture failed:\n{stdout}\n{stderr}"
    );
    assert!(
        stdout.contains(
            "Servo explicitly retired and reopened the manual slot while preserving the original unsaved form."
        ),
        "the retired manual slot and surviving form must both be verified: {stdout}"
    );
    println!("{stdout}");
}
