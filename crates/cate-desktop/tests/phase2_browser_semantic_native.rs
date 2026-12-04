#![cfg(all(target_os = "macos", feature = "e2e"))]

use cate_test_support::TestRun;
use serde_json::Value;
use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};

const CLI_PROBE: &str =
    include_str!("../../../fixtures/browser-surface/launch/phase2_semantic_browser_cli.sh");

fn mounted_semantic_browser(locators: bool) -> Value {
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
            "#!/bin/sh\ncli='{}'\nlocators={}\n{CLI_PROBE}",
            cli.replace('\'', "'\\''"),
            u8::from(locators),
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
        .env(
            "CATE_NATIVE_BROWSER_SEMANTIC_LOCATORS",
            if locators { "1" } else { "0" },
        )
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
    println!("{}", report.display());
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
    result
}

#[test]
#[ignore = "gap: browser-native-semantic-observation-actionability"]
fn mounted_browser_preserves_observed_state_and_checks_semantic_input() {
    let result = mounted_semantic_browser(false);
    let events = result["browserSemanticEvents"].as_array().unwrap();
    let receipts = result["browserSemanticReceipts"].as_object().unwrap();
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

#[test]
#[ignore = "gap: browser-native-role-name-locator-matching"]
fn mounted_browser_finds_partial_and_case_sensitive_exact_role_name_matches() {
    let result = mounted_semantic_browser(true);
    let receipts = result["browserSemanticReceipts"].as_object().unwrap();
    let matches = |step: &str| {
        let receipt = &receipts[step];
        assert_eq!(
            receipt["status"], 0,
            "the authenticated Browser find command must return matches for {step}: {}",
            receipt["error"],
        );
        let result: Value = serde_json::from_str(receipt["output"].as_str().unwrap()).unwrap();
        result["elements"]
            .as_array()
            .unwrap()
            .iter()
            .map(|element| {
                let role = element["role"].as_str().unwrap().to_owned();
                let name = element["name"]
                    .as_str()
                    .unwrap()
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ");
                (role, name)
            })
            .collect::<Vec<_>>()
    };
    let expected = |role: &str, name: &str| (role.to_owned(), name.to_owned());
    assert_eq!(
        matches("locator-partial"),
        [expected("button", "Save draft"), expected("button", "Save")]
    );
    assert_eq!(
        matches("locator-whitespace"),
        [expected("link", "Saved items")]
    );
    assert_eq!(
        matches("locator-role-only"),
        [
            expected("textbox", "Focused textbox"),
            expected("textbox", "Email")
        ]
    );
    assert_eq!(matches("locator-exact"), [expected("button", "Save")]);
    assert!(matches("locator-exact-case").is_empty());
}
