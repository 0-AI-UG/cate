#![cfg(all(target_os = "macos", feature = "e2e"))]

use cate_protocol::browser_host::BOOTSTRAP_VERSION;
use std::{path::Path, process::Command};

fn verify_routed_document(variant: &str, witness: &str) {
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
        .arg(root.join("fixtures/browser-surface/launch/phase2_browser_actions.py"))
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
        "native Browser action fixture failed:\n{stdout}\n{stderr}"
    );
    assert!(
        stdout.contains(witness)
            && stdout.contains(&format!("Native routed document verified: {variant}")),
        "the signed driver must witness the rendered result for {variant}: {stdout}"
    );
    println!("{stdout}");
}

fn verify_keyboard_document(variant: &str) {
    verify_routed_document(
        variant,
        "Servo keyboard statuses Busy, Stale and Applied verified",
    );
}

#[test]
fn native_typing_replaces_only_the_selected_text_in_an_input() {
    verify_keyboard_document("input-selection");
}

#[test]
#[ignore = "gap: browser-native-rich-selection-input"]
fn native_typing_keeps_unselected_markup_when_replacing_rich_text() {
    verify_keyboard_document("rich-selection");
}

#[test]
fn native_return_inserts_a_newline_at_the_current_textarea_selection() {
    verify_keyboard_document("textarea-return");
}

#[test]
fn native_typing_follows_focus_from_the_previously_observed_input_to_a_textarea() {
    verify_keyboard_document("textarea-focus");
}

#[test]
fn native_typing_follows_focus_into_a_closed_shadow_root() {
    verify_keyboard_document("closed-shadow-focus");
}

#[test]
#[ignore = "gap: browser-native-focused-frame-typing"]
fn native_typing_follows_focus_into_a_same_origin_frame() {
    verify_keyboard_document("frame-focus");
}

#[test]
fn a_native_click_on_a_wrapped_link_adopts_only_its_next_navigation() {
    verify_routed_document(
        "wrapped-link-navigation",
        "Servo link navigation reported the exact destination, rejected stale adoption, and published both retained frame colors.",
    );
}

#[test]
fn a_native_edit_survives_removal_of_the_fields_cursor_geometry() {
    verify_keyboard_document("retired-editor");
}
