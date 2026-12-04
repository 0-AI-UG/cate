#![cfg(all(target_os = "macos", feature = "e2e"))]

use cate_protocol::browser_host::BOOTSTRAP_VERSION;
use std::{path::Path, process::Command};

fn drive(variant: &str) -> String {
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
        .arg(root.join("fixtures/browser-surface/launch/phase2_page_driver_contract.py"))
        .arg(host)
        .arg(BOOTSTRAP_VERSION.to_string())
        .arg(variant)
        .current_dir(root)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "signed native {variant}:\n{stdout}\n{stderr}"
    );
    assert!(stdout.contains(&format!("Native page-driver document verified: {variant}")));
    println!("{stdout}");
    stdout.into_owned()
}

#[test]
fn host_click_at_retained_coordinates_still_reaches_a_document_after_growth() {
    let evidence = drive("growth");
    assert!(evidence.contains("Metal observed same-page button activation pixels"));
    assert!(evidence.contains("acknowledged growth at the same viewport and scroll offset"));
}

#[test]
fn host_wheel_applies_and_the_same_loaded_document_acknowledges_scroll() {
    let evidence = drive("scroll");
    assert!(evidence.contains("Metal observed same-page scroll pixels"));
    assert!(evidence.contains("acknowledged its changed scroll offset"));
}

#[test]
#[ignore = "gap: browser-driver-noneditable-typing"]
fn host_rejects_text_for_a_focused_noneditable_button() {
    let evidence = drive("noneditable");
    let status = evidence
        .lines()
        .find_map(|line| line.strip_prefix("Native noneditable text reply: "))
        .unwrap();
    assert_eq!(
        status, "1",
        "expected Unavailable for the focused noneditable control"
    );
}

#[test]
#[ignore = "gap: browser-driver-nested-editor-typing"]
fn host_types_into_a_focused_roleless_editor_in_nested_same_origin_frames() {
    let evidence = drive("nested-editor");
    assert!(evidence.contains("Servo keyboard statuses Busy, Stale and Applied verified"));
}
