#![cfg(target_os = "macos")]

use std::{env, fs, path::Path, process::Command};

#[test]
#[ignore = "gap: native-welcome-settings-cannot-open"]
fn mounted_settings_has_no_scope_tabs_on_welcome() {
    let app = env::var_os("CATE_PHASE3_SIGNED_DESKTOP")
        .expect("provide a freshly built signed desktop and use the native console lock");
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["test-native", "--desktop-app-shell"])
        .arg(app)
        .env("CATE_NATIVE_APP_SHELL_WELCOME_SETTINGS", "1")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    eprint!("{stderr}");
    if !output.status.success() {
        let missing = "Settings did not open in the native Welcome window";
        assert!(
            stderr.contains(missing),
            "the signed fixture failed before the expected Settings assertion\n{stderr}"
        );
        panic!("{missing}");
    }
    let report = stderr
        .lines()
        .find_map(|line| line.strip_prefix("Native window evidence in "))
        .expect("the native probe did not publish an evidence directory");
    let receipt = fs::read(Path::new(report).join("desktop-app-shell.json")).unwrap();
    let result: serde_json::Value = serde_json::from_slice(&receipt).unwrap();
    assert_eq!(result["nativeWelcomeSettingsHasNoScopeTabs"], true);
}
