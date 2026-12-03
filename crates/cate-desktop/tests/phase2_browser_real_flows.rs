#![cfg(all(target_os = "macos", feature = "e2e"))]

use cate_protocol::browser_host::BOOTSTRAP_VERSION;
use std::{path::Path, process::Command};

#[test]
fn isolated_live_browser_slots_keep_interleaved_entry_and_click_counts_separate() {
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
        .arg(root.join("fixtures/browser-surface/launch/phase2_browser_real_flows.py"))
        .arg(host)
        .arg(BOOTSTRAP_VERSION.to_string())
        .current_dir(root)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "native Browser workflow isolation failed:\n{stdout}\n{stderr}"
    );
    assert!(
        stdout.contains(
            "Interleaved native input reached the matching live Servo slots: first text with two clicks, second text with one."
        ),
        "each live page must witness only its own actions: {stdout}"
    );
    println!("{stdout}");
}
