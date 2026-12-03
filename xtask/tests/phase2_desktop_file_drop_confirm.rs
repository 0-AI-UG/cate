#![cfg(target_os = "macos")]

use std::{env, process::Command};

fn verify_confirmation(answer: &str, expected: &str) {
    let app = env::var_os("CATE_NATIVE_FIXTURE_FILE_DROP_APP")
        .expect("provide the matching signed development bundle");
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["test-native", "--desktop-file-drop"])
        .arg(app)
        .env("CATE_NATIVE_FIXTURE_FILE_DROP_CONFIRMATION", answer)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() {
        let copied = "the mounted Files pane copied the dropped file before confirmation";
        assert!(
            stderr.contains(copied),
            "the signed fixture failed before the Files import assertion\n{stdout}{stderr}"
        );
        panic!("{copied}");
    }
    assert!(
        stdout.contains(expected),
        "the signed probe did not reach the Files confirmation outcome\n{stdout}{stderr}"
    );
}

#[test]
#[ignore = "gap: files-native-drop-copies-without-confirmation"]
fn dropping_a_native_file_requires_copy_confirmation() {
    verify_confirmation("Copy", "nativeFileDropCopied");
}

#[test]
#[ignore = "gap: files-native-drop-copies-without-confirmation"]
fn cancelling_a_native_file_drop_does_not_import_the_file() {
    verify_confirmation("Cancel", "nativeFileDropCancelled");
}
