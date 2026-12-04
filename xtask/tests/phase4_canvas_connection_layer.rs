#![cfg(target_os = "macos")]

use std::{env, process::Command};

fn verify_signed_relation_layer(mode: &str) {
    let app = env::var_os("CATE_NATIVE_FIXTURE_RELATIONS_APP")
        .expect("inject the signed Relations development bundle for this native test");
    let engine = env::var_os("CATE_NATIVE_FIXTURE_ENGINE")
        .expect("inject the fixture engine that matches the Relations development bundle");
    let seed = env::var_os("CATE_NATIVE_FIXTURE_SEED").expect("inject the matching fixture seeder");
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["test-native", "--desktop-relations"])
        .arg(app)
        .env(mode, "1")
        .env("CATE_NATIVE_FIXTURE_ENGINE", engine)
        .env("CATE_NATIVE_FIXTURE_SEED", seed)
        .output()
        .expect("launch the signed relation layer probe");
    assert!(
        output.status.success(),
        "the signed relation layer probe failed\n{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
#[ignore = "gap: canvas-relation-saved-label-library"]
fn mounted_relation_editor_renames_reuses_and_removes_private_saved_labels() {
    verify_signed_relation_layer("CATE_NATIVE_RELATION_SAVED_LABELS");
}

#[test]
#[ignore = "gap: canvas-relation-native-browser-menu-layer"]
fn a_mounted_relation_menu_receives_hits_above_the_browser_and_leaves_its_chip_in_place() {
    verify_signed_relation_layer("CATE_NATIVE_RELATION_BROWSER_LAYER");
}

#[test]
#[ignore = "gap: canvas-relation-distinct-terminal-flow-colors"]
fn mounted_relation_flow_retains_sender_color_and_distinguishes_terminal_roots() {
    verify_signed_relation_layer("CATE_NATIVE_RELATION_FLOW_COLORS");
}

#[test]
#[ignore = "gap: canvas-disabled-workspace-relation-chips"]
fn mounting_a_workspace_with_relations_disabled_hides_its_declared_relation_chips() {
    verify_signed_relation_layer("CATE_NATIVE_HIDE_DECLARED_RELATIONS");
}
