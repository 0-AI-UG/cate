#![cfg(target_os = "macos")]

use std::{env, process::Command};

#[test]
#[ignore = "gap: signed-agent-changes-button-does-not-open-filtered-review"]
fn a_signed_terminal_agent_changes_click_opens_its_filtered_review() {
    let bundle = env::var_os("CATE_TEST_SIGNED_DESKTOP").expect("inject the signed Desktop bundle");
    let engine =
        env::var_os("CATE_NATIVE_FIXTURE_ENGINE").expect("inject the matching fixture engine");
    let seed = env::var_os("CATE_NATIVE_FIXTURE_SEED").expect("inject the matching fixture seeder");
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["test-native", "--desktop-review"])
        .arg(bundle)
        .env("CATE_NATIVE_REVIEW_AGENT_CHANGES", "1")
        .env("CATE_NATIVE_FIXTURE_ENGINE", engine)
        .env("CATE_NATIVE_FIXTURE_SEED", seed)
        .output()
        .expect("run the signed terminal Agent Changes probe");
    if output.status.success() {
        return;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("Agent Changes did not show only the selected terminal session")
            && stderr.contains("visible Review files: []; terminal Agent Changes controls: 1"),
        "the signed fixture failed before the expected Review observation\n{stdout}{stderr}"
    );
    panic!(
        "the Agent Changes click must open only its terminal session's Review\n{stdout}{stderr}"
    );
}
