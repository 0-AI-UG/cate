#![cfg(all(target_os = "macos", feature = "e2e"))]

use cate_protocol::browser_host::BOOTSTRAP_VERSION;
use std::{path::Path, process::Command};

fn verify_routed_document(variant: &str, witness: &str) -> String {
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
    stdout.into_owned()
}

fn verify_keyboard_document(variant: &str) {
    verify_routed_document(
        variant,
        "Servo keyboard statuses Busy, Stale and Applied verified",
    );
}

fn native_page_result(stdout: &str) -> serde_json::Value {
    let diagnostic = stdout
        .lines()
        .find_map(|line| line.strip_prefix("Native page result: "))
        .expect("the private native document must report its input result");
    serde_json::from_str(diagnostic).unwrap()
}

#[test]
fn native_typing_replaces_only_the_selected_text_in_an_input() {
    verify_keyboard_document("input-selection");
}

fn verify_immutable_input(variant: &str) {
    let stdout = verify_routed_document(
        variant,
        &format!("The native {variant} input reported its value and event state."),
    );
    let reply = stdout
        .lines()
        .find_map(|line| line.strip_prefix("Native noneditable text reply: "))
        .expect("the real Browser keyboard boundary must report its outcome");
    let state = native_page_result(&stdout);
    assert_eq!(state["pointerHit"], true);
    assert_eq!(state["focused"], variant == "readonly");
    assert_eq!(state["readOnly"], variant == "readonly");
    assert_eq!(state["disabled"], variant == "disabled");
    assert!(
        reply == "1" && state["value"] == "original" && state["events"] == serde_json::json!([]),
        "expected Unavailable with unchanged value and no input events for {variant}, observed status {reply} and {state}"
    );
}

#[test]
#[ignore = "gap: browser-native-immutable-control-refusal"]
fn native_readonly_input_refuses_writes_and_keeps_its_value() {
    verify_immutable_input("readonly");
}

#[test]
#[ignore = "gap: browser-native-immutable-control-refusal"]
fn native_disabled_input_refuses_writes_and_keeps_its_value() {
    verify_immutable_input("disabled");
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

#[test]
fn repeated_native_snapshots_keep_the_scrolled_section_on_one_document() {
    let output = verify_routed_document(
        "scroll-observation",
        "Repeated native snapshots kept the scrolled section on the same document generation.",
    );
    assert!(output.contains("without a second navigation"));
}

#[test]
fn native_input_changes_the_value_of_the_same_named_field_without_navigation() {
    verify_routed_document(
        "named-value",
        "The original Name input reported its exact changed value on the same document.",
    );
}

#[test]
fn native_back_restores_the_exact_prior_page_in_the_same_browser() {
    verify_routed_document(
        "history-back",
        "Native Back restored the exact prior page and its pixels under a fresh generation.",
    );
}

#[test]
#[ignore = "gap: browser-native-country-select-keyboard"]
fn native_keys_change_the_exact_country_options_in_order() {
    let stdout = verify_routed_document(
        "native-select",
        "The original combobox reported its received keys and selection sequence.",
    );
    let state = native_page_result(&stdout);
    assert_eq!(state["focused"], true);
    assert_eq!(
        state["keys"],
        serde_json::json!(["ArrowDown", "ArrowDown", "Home", "Enter"])
    );
    assert_eq!(state["value"], "");
    assert_eq!(
        state["changes"],
        serde_json::json!([["de", "Germany"], ["us", "United States"], ["", "Pick one"]]),
        "accepted native keys must change the focused HTML select through its exact options"
    );
}

#[test]
#[ignore = "gap: browser-native-javascript-confirm-response"]
fn clicking_confirm_and_pressing_enter_accepts_the_native_javascript_dialog() {
    let stdout = verify_routed_document(
        "native-js-confirm",
        "The private page reported its JavaScript window operation.",
    );
    let state = native_page_result(&stdout);
    assert_eq!(state["question"], "Continue workflow?");
    assert_eq!(state["trusted"], true);
    assert_eq!(
        state["answer"], true,
        "the native confirmation should be accepted"
    );
}

#[test]
#[ignore = "gap: browser-native-javascript-confirm-response"]
fn typing_and_pressing_enter_returns_the_exact_native_javascript_prompt_text() {
    let stdout = verify_routed_document(
        "native-js-prompt",
        "The private page reported its JavaScript window operation.",
    );
    let state = native_page_result(&stdout);
    assert_eq!(state["question"], "Workflow label?");
    assert_eq!(state["trusted"], true);
    assert_eq!(
        state["answer"], "release-ready",
        "the native prompt should return the submitted text"
    );
}

#[test]
#[ignore = "gap: browser-native-popup-opener"]
fn a_trusted_browser_click_opens_a_page_that_retains_its_javascript_opener() {
    let stdout = verify_routed_document(
        "native-js-popup",
        "The private page reported its JavaScript window operation.",
    );
    let state = native_page_result(&stdout);
    assert_eq!(state["trusted"], true);
    assert_eq!(
        (state["opened"].as_bool(), state["opener"].as_bool()),
        (Some(true), Some(true)),
        "the trusted page action should open the new page with its opener relationship"
    );
}

#[test]
fn raw_native_clicks_hit_the_frontmost_element_and_do_not_activate_disabled_buttons() {
    let stdout = verify_routed_document("obstructed-click", "Native page result: ");
    let state = native_page_result(&stdout);
    assert_eq!(state["hits"], serde_json::json!(["overlay", "disabled"]));
    assert_eq!(state["trusted"], true);
    assert_eq!(state["disabled"], true);
    assert_eq!(
        state["activations"],
        serde_json::json!([{"id": "overlay", "trusted": true}])
    );
}

#[test]
fn native_in_page_history_proposes_and_restores_the_url_without_reloading() {
    let stdout = verify_routed_document(
        "in-page-history",
        "Native Back restored the exact prior page and its pixels under a fresh generation.",
    );
    assert!(stdout.contains(
        "The private origin served only the original document during both in-page navigations."
    ));
}

#[test]
fn servo_distinguishes_failed_main_documents_from_a_successful_load() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    let host = root.join(format!(
        "target/servo-dev-stage-v{BOOTSTRAP_VERSION}/cate-browser-host"
    ));
    let profile = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
    let output = Command::new(host)
        .args(["--servo-frame-probe", "--profile"])
        .arg(profile.root())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "the audited Servo main-resource probe failed:\n{stdout}\n{stderr}"
    );
    assert!(
        stdout.contains(
            "Servo distinguished a complete document from a disconnected and a truncated response"
        ) && stdout.contains("Servo reported the title of the current successful document"),
        "expected the signed candidate to verify both failed main-document loads: {stdout}"
    );
    println!("{stdout}");
}

fn native_signup_password_pair() -> serde_json::Value {
    let output = verify_routed_document("signup-password-pair", "Native page result: ");
    assert!(!output.contains("synthetic-signup-20!"));
    assert!(!output.contains("already-set"));
    let state = native_page_result(&output);
    assert_eq!(state["originallyEmpty"], true);
    assert_eq!(state["filled"], 2);
    assert_eq!(state["existingPreserved"], true);
    state
}

#[test]
fn native_signup_password_pair_keeps_both_values_out_of_results() {
    native_signup_password_pair();
}

#[test]
#[ignore = "gap: browser-native-signup-input-events"]
fn native_signup_password_pair_notifies_both_fields_of_input() {
    assert_eq!(
        native_signup_password_pair()["edited"],
        serde_json::json!([true, true]),
        "each changed password field should notify the page through an input event"
    );
}

#[test]
#[ignore = "gap: browser-native-loading-slot-retirement"]
fn signed_browser_protects_a_slot_while_its_main_document_is_loading() {
    let output = verify_routed_document(
        "loading-retirement",
        "The private origin withheld headers while the driver tried to retire the loading page.",
    );
    assert!(output.contains("A separate empty native slot can be retired and becomes stale."));
    assert!(
        output.contains("Loading native page: retire=2 select=0"),
        "the loading slot should refuse retirement and remain selectable: {output}"
    );
}

#[test]
fn signed_closed_select_keeps_distinct_labels_and_values_for_boxless_options() {
    let output = verify_routed_document(
        "native-select",
        "The original combobox reported its received keys and selection sequence.",
    );
    let state = native_page_result(&output);
    assert_eq!(
        state["options"],
        serde_json::json!([
            {"label": "Pick one", "value": "", "hasBox": false},
            {"label": "Germany", "value": "de", "hasBox": false},
            {"label": "United States", "value": "us", "hasBox": false},
        ])
    );
}

#[test]
fn signed_native_file_inputs_keep_their_single_and_multiple_selection_metadata() {
    let output = verify_routed_document("file-control-metadata", "Native page result: ");
    let report = native_page_result(&output);
    assert_eq!(report["trusted"], true);
    assert_eq!(
        report["fields"],
        serde_json::json!([
            {"label": "One document", "accept": "application/pdf", "multiple": false, "empty": true},
            {"label": "Several images", "accept": "image/*", "multiple": true, "empty": true},
        ])
    );
}

#[test]
fn signed_native_password_pixels_mask_different_values_and_change_when_cleared() {
    verify_routed_document(
        "password-mask",
        "Signed Browser pixels masked two different values and changed when the field was cleared.",
    );
}

#[test]
fn signed_native_viewport_reports_the_exact_page_size_and_both_scroll_offsets() {
    let output = verify_routed_document("viewport-extents", "Native page result: ");
    let report = native_page_result(&output);
    assert_eq!(report["trusted"], true);
    assert_eq!(
        report["initial"],
        serde_json::json!({"viewport": [64, 64], "page": [128, 200], "offset": [0, 0]})
    );
    assert_eq!(
        report["current"],
        serde_json::json!({"viewport": [64, 64], "page": [128, 200], "offset": [64, 136]})
    );
}
