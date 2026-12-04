#![cfg(target_os = "macos")]

use std::{env, path::Path, process::Command};

fn verify_signed_relation_layer(mode: &str) {
    run_signed_relation_layer(mode, None);
}

fn run_signed_relation_layer(mode: &str, control: Option<&Path>) {
    let app = env::var_os("CATE_NATIVE_FIXTURE_RELATIONS_APP")
        .expect("inject the signed Relations development bundle for this native test");
    let engine = env::var_os("CATE_NATIVE_FIXTURE_ENGINE")
        .expect("inject the fixture engine that matches the Relations development bundle");
    let seed = env::var_os("CATE_NATIVE_FIXTURE_SEED").expect("inject the matching fixture seeder");
    let mut command = Command::new(env!("CARGO_BIN_EXE_xtask"));
    command
        .args(["test-native", "--desktop-relations"])
        .arg(app)
        .env(mode, "1")
        .env("CATE_NATIVE_FIXTURE_ENGINE", engine)
        .env("CATE_NATIVE_FIXTURE_SEED", seed);
    if let Some(control) = control {
        command.env("CATE_NATIVE_RELATION_MODE_CONTROL_DIR", control);
    }
    let output = command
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

#[test]
#[ignore = "gap: canvas-terminal-context-mode-dims-mounted-relation"]
fn disabling_source_prompt_context_dims_the_mounted_curve_and_chip_until_restored() {
    let control = cate_test_support::TestRun::new_in(Path::new("/private/tmp")).unwrap();
    run_signed_relation_layer("CATE_NATIVE_RELATION_FLOW_COLORS", Some(control.root()));
}
