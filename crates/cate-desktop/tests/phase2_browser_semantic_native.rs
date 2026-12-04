#![cfg(all(target_os = "macos", feature = "e2e"))]

use cate_test_support::TestRun;
use serde_json::Value;
use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};

const CLI_PROBE: &str =
    include_str!("../../../fixtures/browser-surface/launch/phase2_semantic_browser_cli.sh");

#[test]
#[ignore = "gap: browser-native-semantic-observation-actionability"]
fn mounted_browser_preserves_observed_state_and_checks_semantic_input() {
    let xtask = std::env::var_os("CATE_NATIVE_FIXTURE_XTASK")
        .expect("inject the native fixture xtask executable");
    let application = std::env::var_os("CATE_NATIVE_FIXTURE_BROWSER_APP")
        .expect("inject the signed private Browser fixture app");
    let cli = std::env::var("CATE_TEST_CLI").expect("inject the real fixture cate CLI");
    assert!(Path::new(&cli).is_absolute());
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let wrapper = fixture.root().join("semantic-browser-caller");
    fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\ncli='{}'\n{CLI_PROBE}",
            cli.replace('\'', "'\\''")
        ),
    )
    .unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o500)).unwrap();

    let output = Command::new(xtask)
        .args(["test-native", "--desktop-browser-panel-dev"])
        .arg(application)
        .env("CATE_NATIVE_FIXTURE_BROWSER_CLI", wrapper)
        .env("CATE_NATIVE_FIXTURE_BROWSER_CLI_MODE", "snapshot")
        .env("CATE_NATIVE_BROWSER_SEMANTIC_FIXTURE", "1")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "the signed and mounted Browser fixture did not report its CLI requests:\n{stdout}\n{stderr}"
    );
    let report = stderr
        .lines()
        .find_map(|line| line.strip_prefix("Native window evidence in "))
        .expect("native runner did not report its evidence directory");
    let report = Path::new(report).join("desktop-browser-panel-dev.json");
    let text = fs::read_to_string(&report).unwrap();
    let result: Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
    let events = result["browserSemanticEvents"].as_array().unwrap();
    let receipts = result["browserSemanticReceipts"].as_object().unwrap();
    assert!(events.contains(&Value::from("ready")), "{events:?}");
    assert_eq!(
        receipts["arm"]["status"], 0,
        "the native coordinate control failed"
    );
    assert!(events.contains(&Value::from("armed")), "{events:?}");
    for (name, receipt) in receipts {
        println!(
            "{name}: status {}, diagnostic {}",
            receipt["status"], receipt["error"]
        );
    }
    println!("confirmed page events: {events:?}");

    let mut missing = Vec::new();
    for step in [
        "snapshot-with-image",
        "snapshot-without-image",
        "baseline-reuse",
    ] {
        if receipts[step]["status"] != 0 {
            missing.push(step);
        }
    }
    let contains = |step: &str, detail: &str| {
        ["output", "error"].iter().any(|key| {
            receipts[step][*key]
                .as_str()
                .is_some_and(|text| text.contains(detail))
        })
    };
    if events.contains(&Value::from("moving")) || !contains("moving", "element-not-stable") {
        missing.push("moving");
    }
    if receipts["wrapped"]["status"] != 0 || !events.contains(&Value::from("wrapped-first")) {
        missing.push("wrapped");
    }
    if receipts["transient-cover"]["status"] != 0
        || !events.contains(&Value::from("transient"))
        || !contains("persistent-cover", "covered by <div#consent>")
        || !contains("persistent-cover", "dismiss")
        || events.contains(&Value::from("persistent"))
    {
        missing.push("cover");
    }
    if !events.contains(&Value::from("checkbox"))
        || !contains("checked", "browser-check-postcondition-failed")
    {
        missing.push("checked");
    }
    assert!(
        missing.is_empty(),
        "native Browser must return observations and semantic action results for {missing:?}"
    );
}
