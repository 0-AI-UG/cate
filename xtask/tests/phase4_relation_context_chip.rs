#![cfg(target_os = "macos")]

use std::{env, process::Command};

fn verify_signed_relation_context_chip(mode: &str) {
    let app = env::var_os("CATE_NATIVE_FIXTURE_RELATION_CONTEXT_APP")
        .expect("inject the signed agent-resume development bundle");
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["test-native", "--desktop-agent-resume"])
        .arg(app)
        .env("CATE_NATIVE_FIXTURE_RELATION_CONTEXT_CHIP", mode)
        .output()
        .expect("run the signed relation context chip probe");
    assert!(
        output.status.success(),
        "the signed relation context chip probe failed\n{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
#[ignore = "gap: relation-context-armed-chip"]
fn mounted_armed_relation_context_spells_out_the_next_prompt() {
    verify_signed_relation_context_chip("once");
}

#[test]
#[ignore = "gap: relation-context-off-hover-chip"]
fn mounted_off_relation_context_collapses_until_the_pointer_hovers() {
    verify_signed_relation_context_chip("off");
}
