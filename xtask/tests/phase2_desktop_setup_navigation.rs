#![cfg(target_os = "macos")]

use std::{env, fs, path::Path, process::Command};

#[test]
#[ignore = "gap: native-agent-setup-reveal-focus"]
fn revealing_the_native_setup_terminal_gives_it_the_keyboard() {
    let app = env::var_os("CATE_NATIVE_FIXTURE_SETUP_APP").expect("inject the signed fixture app");
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["test-native", "--desktop-shell"])
        .arg(app)
        .env("CATE_NATIVE_FIXTURE_AGENT_LAUNCHER", "setup-navigation")
        .output()
        .expect("run the isolated signed Providers setup probe");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "the signed setup terminal or explicit focus control did not settle:\n{stderr}"
    );
    let directory = stderr
        .lines()
        .find_map(|line| line.strip_prefix("Native window evidence in "))
        .expect("signed test report directory");
    let report = fs::read_to_string(Path::new(directory).join("desktop-shell.json")).unwrap();
    let witness: serde_json::Value = serde_json::from_str(report.lines().last().unwrap()).unwrap();
    println!("{directory}\n{witness}");
    assert_eq!(witness["providersVisibleBeforeReveal"], true);
    assert_eq!(witness["acceptedTerminalInput"], true);
    assert_eq!(
        witness["focusedExactSetupTerminal"], true,
        "opening the setup terminal should focus its keyboard without a second click"
    );
}
