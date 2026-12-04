#![cfg(all(target_os = "macos", feature = "e2e"))]

use cate_protocol::browser_host::BOOTSTRAP_VERSION;
use std::{path::Path, process::Command};

fn verify_native_workflow(variant: &str) {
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
        .arg(root.join("fixtures/browser-surface/launch/phase2_browser_advanced_workflows.py"))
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
        "native advanced Browser workflow failed:\n{stdout}\n{stderr}"
    );
    assert!(
        stdout.contains("Interleaved native input reached the matching live Servo slots")
            && stdout.contains(&format!("Native advanced workflow verified: {variant}")),
        "missing the isolated page and Metal witnesses: {stdout}"
    );
    println!("{stdout}");
}

#[test]
fn a_native_modal_approves_only_its_own_page_note() {
    verify_native_workflow("modal");
}

#[test]
fn native_input_edits_a_textarea_and_selects_a_replaced_virtual_row() {
    verify_native_workflow("virtual-editor");
}

#[test]
#[ignore = "gap: browser-native-rich-editable-workflow"]
fn native_input_edits_rich_text_before_selecting_a_replaced_virtual_row() {
    verify_native_workflow("rich-editor");
}

#[test]
fn a_native_click_reaches_the_target_after_the_sticky_footer_exposes_it() {
    verify_native_workflow("sticky-footer");
}

#[test]
fn a_native_click_reaches_an_opaque_nested_frame_before_and_after_parent_replacement() {
    verify_native_workflow("nested-frame");
}

#[test]
#[ignore = "gap: native-browser-interleaved-refocus-loses-keys"]
fn interleaved_native_keystrokes_remain_in_their_two_private_browser_pages() {
    verify_native_workflow("interleaved-keys");
}

#[test]
fn signed_native_checkbox_activation_keeps_the_unchecked_state_after_a_veto() {
    verify_native_workflow("vetoed-checkbox");
}

#[test]
fn a_native_click_delivers_the_exact_failed_post_to_the_page() {
    verify_native_workflow("failed-post");
}

#[test]
fn native_clicks_reach_same_origin_and_cross_origin_child_documents() {
    verify_native_workflow("origin-frames");
}

#[test]
fn native_scrolling_exposes_the_offscreen_link_for_a_real_click() {
    verify_native_workflow("offscreen-link");
}

#[test]
fn native_browser_keeps_the_private_shop_session_while_opening_documentation() {
    verify_native_workflow("shop-and-documentation");
}
