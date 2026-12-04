#![cfg(target_os = "macos")]

use std::{env, fs, path::Path, process::Command};

#[test]
#[ignore = "gap: native-agent-changes-pill-hover-spacing"]
fn mounted_agent_changes_pill_reserves_label_space_only_on_hover() {
    let app = env::var_os("CATE_TEST_SIGNED_DESKTOP").expect("inject the signed Desktop bundle");
    let engine =
        env::var_os("CATE_NATIVE_FIXTURE_ENGINE").expect("inject the matching fixture engine");
    let seed = env::var_os("CATE_NATIVE_FIXTURE_SEED").expect("inject the matching fixture seeder");
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["test-native", "--desktop-review"])
        .arg(app)
        .env("CATE_NATIVE_REVIEW_AGENT_CHANGES", "pill")
        .env("CATE_NATIVE_FIXTURE_ENGINE", engine)
        .env("CATE_NATIVE_FIXTURE_SEED", seed)
        .output()
        .expect("run the signed Agent Changes pill probe");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "the Agent Changes pill probe failed\n{}\n{stderr}",
        String::from_utf8_lossy(&output.stdout)
    );
    let report = stderr
        .lines()
        .find_map(|line| line.strip_prefix("Native window evidence in "))
        .expect("the probe must report its evidence directory");
    let evidence = fs::read_to_string(Path::new(report).join("desktop-review.json")).unwrap();
    let witness: serde_json::Value =
        serde_json::from_str(evidence.lines().last().unwrap()).unwrap();
    let width = |key| {
        witness[key]
            .as_f64()
            .expect("the probe must measure each pill state")
    };
    let collapsed = width("collapsedAgentChangesWidth");
    assert!(width("hoveredAgentChangesWidth") >= collapsed + 8.0);
    assert!((width("restoredAgentChangesWidth") - collapsed).abs() <= 2.0);
}
