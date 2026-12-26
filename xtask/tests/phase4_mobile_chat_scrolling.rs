#![cfg(all(target_os = "macos", target_arch = "aarch64"))]

use std::{path::Path, process::Command};

/// The app's own UI test of its chat view (`ios/Tests/ChatScrollingUITests`),
/// in the simulator its README names.
fn verify_installed_chat_scrolling(case: &str) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let status = Command::new("xcodebuild")
        .args([
            "-project",
            "ios/Cate.xcodeproj",
            "-scheme",
            "CateChatUITests",
        ])
        .args(["-destination", "platform=iOS Simulator,name=Cate Chat Test"])
        .args(["-parallel-testing-enabled", "NO", "CODE_SIGN_IDENTITY=-"])
        .arg(format!(
            "-only-testing:CateChatUITests/ChatScrollingUITests/{case}"
        ))
        .arg("test")
        .current_dir(root)
        .status()
        .expect("run xcodebuild");
    assert!(status.success(), "the chat view did not keep {case}");
}

#[test]
#[ignore = "gap: mobile-conversation-keyboard-newest-visibility"]
fn the_installed_ios_conversation_keeps_its_newest_message_visible_with_the_keyboard() {
    verify_installed_chat_scrolling("testKeyboardKeepsNewestMessageVisible");
}

#[test]
#[ignore = "gap: mobile-conversation-live-scroll-anchor"]
fn the_installed_ios_conversation_follows_live_text_only_at_its_newest_edge() {
    verify_installed_chat_scrolling(
        "testIncomingTextFollowsBottomAndPreservesOlderReadingPosition",
    );
}
