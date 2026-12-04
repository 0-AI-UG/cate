#![cfg(target_os = "macos")]

use std::{env, process::Command};

#[test]
#[ignore = "gap: desktop-ssh-withdrawn-prompt-field-isolation"]
fn withdrawing_a_mounted_ssh_prompt_does_not_leave_its_answer_in_the_next_field() {
    let app = env::var_os("CATE_NATIVE_FIXTURE_REMOTE_PICKER_APP")
        .expect("inject the signed Remote Picker development bundle");
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["test-native", "--desktop-remote-picker"])
        .arg(app)
        .env("CATE_NATIVE_FIXTURE_MACHINE_PROMPT_ONLY", "1")
        .env_remove("CATE_NATIVE_FIXTURE_ENGINE")
        .env_remove("CATE_NATIVE_FIXTURE_SEED")
        .output()
        .expect("launch the signed SSH prompt probe");
    assert!(
        output.status.success(),
        "the signed SSH prompt probe failed\n{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
