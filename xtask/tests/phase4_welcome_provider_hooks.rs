#![cfg(target_os = "macos")]

use std::{env, fs, path::Path, process::Command};

#[test]
#[ignore = "gap: native-provider-hooks-without-workspace"]
fn mounted_provider_hooks_ask_for_a_workspace_without_offering_modes() {
    let app = env::var_os("CATE_TEST_SIGNED_DESKTOP")
        .expect("provide a signed desktop fixture and take the native console lock");
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["test-native", "--desktop-app-shell"])
        .arg(app)
        .env("CATE_NATIVE_APP_SHELL_WELCOME_SETTINGS", "providers")
        .output()
        .expect("run the private signed Welcome Providers probe");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "signed Welcome Providers probe failed\n{}{stderr}",
        String::from_utf8_lossy(&output.stdout)
    );
    let report = stderr
        .lines()
        .find_map(|line| line.strip_prefix("Native window evidence in "))
        .expect("the native probe did not publish an evidence directory");
    let receipt = fs::read(Path::new(report).join("desktop-app-shell.json")).unwrap();
    let witness: serde_json::Value = serde_json::from_slice(&receipt).unwrap();
    assert_eq!(witness["nativeWelcomeProvidersAsksForWorkspace"], true);
}
