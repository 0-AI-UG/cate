#![cfg(target_os = "macos")]

use std::{env, fs, path::Path, process::Command};

fn dismiss_search_result(kind: &str, missing_action: &str) {
    let app = env::var_os("CATE_PHASE3_SIGNED_DESKTOP")
        .expect("provide a freshly built signed desktop and use the native console lock");
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["test-native", "--desktop-app-shell"])
        .arg(app)
        .env("CATE_NATIVE_APP_SHELL_SEARCH_DISMISSAL", kind)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    eprint!("{stderr}");
    if !output.status.success() {
        assert!(
            stderr.contains(missing_action),
            "the signed search fixture failed before the expected product assertion\n{stdout}{stderr}"
        );
        panic!("{missing_action}");
    }
    let report = stderr
        .lines()
        .find_map(|line| line.strip_prefix("Native window evidence in "))
        .expect("the native probe did not publish an evidence directory");
    let receipt = fs::read(Path::new(report).join("desktop-app-shell.json")).unwrap();
    let result: serde_json::Value = serde_json::from_slice(&receipt).unwrap();
    assert_eq!(result["nativeSearchDismissed"], kind);
}

#[test]
#[cfg_attr(
    not(feature = "signed-native-tests"),
    ignore = "requires the signed desktop fixture and the macOS console"
)]
fn dismissing_one_mounted_search_match_keeps_the_other_line_and_file() {
    dismiss_search_result("match", "the mounted search did not expose Dismiss match");
}

#[test]
#[ignore = "gap: files-mounted-dismiss-file"]
fn dismissing_one_mounted_search_file_keeps_the_other_file() {
    dismiss_search_result("file", "the mounted search has no file group to dismiss");
}
