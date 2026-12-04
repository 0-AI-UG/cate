#![cfg(target_os = "macos")]

use std::{env, fs, path::Path, process::Command};

#[test]
#[ignore = "requires a fresh signed desktop bundle and an unlocked macOS console"]
fn mounted_providers_keep_seven_compact_hook_control_groups() {
    let app = env::var_os("CATE_TEST_SIGNED_DESKTOP").expect("inject a fresh signed desktop app");
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["test-native", "--desktop-shell"])
        .arg(app)
        .env("CATE_NATIVE_FIXTURE_AGENT_LAUNCHER", "1")
        .env("CATE_NATIVE_FIXTURE_PROVIDER_CONTROLS", "1")
        .output()
        .expect("run the private signed Providers probe");
    let stderr = String::from_utf8_lossy(&output.stderr);
    eprint!("{stderr}");
    assert!(output.status.success(), "signed Providers check failed");
    let directory = stderr
        .lines()
        .find_map(|line| line.strip_prefix("Native window evidence in "))
        .expect("signed test report directory");
    let evidence = fs::read_to_string(Path::new(directory).join("desktop-shell.json")).unwrap();
    let witness: serde_json::Value = serde_json::from_str(evidence.trim()).unwrap();
    assert_eq!(witness["providerNames"], 7);
    assert_eq!(witness["compactHookGroups"], 7);
}
