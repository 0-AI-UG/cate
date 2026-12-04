#![cfg(target_os = "macos")]

use std::{env, process::Command};

fn verify_relations(mode: &str, observed_gap: &str, expectation: &str) {
    let bundle = env::var_os("CATE_NATIVE_FIXTURE_RELATIONS_APP")
        .expect("inject the signed Relations development bundle for this native test");
    let engine = env::var_os("CATE_NATIVE_FIXTURE_ENGINE")
        .expect("inject the fixture engine that matches the signed bundle");
    let seed = env::var_os("CATE_NATIVE_FIXTURE_SEED").expect("inject the matching fixture seeder");
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["test-native", "--desktop-relations"])
        .arg(bundle)
        .env("CATE_NATIVE_RELATION_HANDLE_CASE", mode)
        .env("CATE_NATIVE_FIXTURE_ENGINE", engine)
        .env("CATE_NATIVE_FIXTURE_SEED", seed)
        .output()
        .expect("launch the signed Canvas Relations probe");
    if !output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains(observed_gap),
            "native fixture failed away from its relation assertion\n{stdout}{stderr}"
        );
        panic!("{expectation}\n{stdout}{stderr}");
    }
}

#[test]
#[ignore = "gap: desktop-relation-four-ports"]
fn mounted_canvas_nodes_offer_one_relation_port_per_side() {
    verify_relations(
        "ports",
        "instead of four per node",
        "each mounted Canvas node needs one relation port per side",
    );
}

#[test]
#[ignore = "gap: desktop-relation-browser-port-snap"]
fn dragging_to_the_browser_records_the_source_and_destination_ports() {
    verify_relations(
        "browser",
        "the Browser grip drop saved its edge without the explicit right and left ports",
        "a Browser grip drop must preserve the outgoing right and incoming left ports",
    );
}

#[test]
#[ignore = "gap: desktop-relation-empty-drop-picker"]
fn dropping_a_relation_grip_on_empty_canvas_offers_to_create_a_linked_panel() {
    verify_relations(
        "empty",
        "the empty Canvas grip drop did not open the linked-panel picker",
        "an empty Canvas drop must offer a picker that creates and links the selected panel",
    );
}

#[test]
#[ignore = "requires a freshly rebuilt signed desktop and an unlocked macOS console"]
fn focused_canvas_node_exposes_a_grip_for_its_shown_panel() {
    verify_relations(
        "focused-grip",
        "the focused node showed no relation grip",
        "the focused node must expose an actionable relation grip for its shown panel",
    );
}
