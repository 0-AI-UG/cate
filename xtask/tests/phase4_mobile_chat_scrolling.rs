#![cfg(all(target_os = "macos", target_arch = "aarch64"))]

use std::{path::Path, process::Command};

fn verify_installed_chat_scrolling(mode: &str) {
    let exporter = std::env::var_os("CATE_MOBILE_SWIFT_DIRECT_FIXTURE_BIN")
        .expect("supply the private Direct runtime from ios/fixtures/uniffi/direct_engine.sh");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let output = Command::new("/bin/bash")
        .args(["ios/fixtures/uniffi/run.sh", "--candidate-app-probe"])
        .current_dir(root)
        .env("CATE_MOBILE_SWIFT_DIRECT_FIXTURE_BIN", exporter)
        .env("CATE_MOBILE_TEST_CHAT_SCROLLING", mode)
        .env_remove("CATE_MOBILE_TEST_BROWSER_ENTRYPOINT")
        .output()
        .expect("run the installed UIKit Direct fixture in its disposable simulator");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let receipt = format!("CHAT_SCROLLING {mode}");
    assert!(
        output.status.success() && stdout.lines().any(|line| line == receipt),
        "the installed Conversation fixture did not verify {mode}:\n{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
#[ignore = "gap: mobile-conversation-keyboard-newest-visibility"]
fn the_installed_ios_conversation_keeps_its_newest_message_visible_with_the_keyboard() {
    verify_installed_chat_scrolling("keyboard");
}

#[test]
#[ignore = "gap: mobile-conversation-live-scroll-anchor"]
fn the_installed_ios_conversation_follows_live_text_only_at_its_newest_edge() {
    verify_installed_chat_scrolling("incoming");
}
