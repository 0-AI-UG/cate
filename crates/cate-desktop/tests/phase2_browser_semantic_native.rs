#![cfg(all(target_os = "macos", feature = "e2e"))]

use cate_test_support::TestRun;
use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};

const CLI_PROBE: &str =
    include_str!("../../../fixtures/browser-surface/launch/phase2_semantic_browser_cli.sh");

enum BrowserFixture {
    Actions,
    Locators,
    AccessibilityProjection,
    DurableElementIds,
}

fn mounted_semantic_browser(mode: BrowserFixture) -> Value {
    let locators = matches!(mode, BrowserFixture::Locators);
    let ax_projection = matches!(mode, BrowserFixture::AccessibilityProjection);
    let durable_ids = matches!(mode, BrowserFixture::DurableElementIds);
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
            "#!/bin/sh\ncli='{}'\nlocators={}\nax_projection={}\ndurable_ids={}\n{CLI_PROBE}",
            cli.replace('\'', "'\\''"),
            u8::from(locators),
            u8::from(ax_projection),
            u8::from(durable_ids),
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
        .env(
            "CATE_NATIVE_BROWSER_AX_PROJECTION",
            if ax_projection { "1" } else { "0" },
        )
        .env(
            "CATE_NATIVE_BROWSER_DURABLE_IDS",
            if durable_ids { "1" } else { "0" },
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
    if matches!(mode, BrowserFixture::Actions | BrowserFixture::Locators) {
        assert_eq!(
            receipts["arm"]["status"], 0,
            "the native coordinate control failed"
        );
        assert!(events.contains(&Value::from("armed")), "{events:?}");
    }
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
    let result = mounted_semantic_browser(BrowserFixture::Actions);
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
    let result = mounted_semantic_browser(BrowserFixture::Locators);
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

#[test]
#[ignore = "gap: browser-native-compact-ax-observation"]
fn mounted_browser_snapshot_compacts_text_and_retains_structured_states() {
    let report = mounted_semantic_browser(BrowserFixture::AccessibilityProjection);
    let receipt = &report["browserSemanticReceipts"]["ax-projection"];
    assert_eq!(
        receipt["status"], 0,
        "the live Browser snapshot must reply: {receipt}"
    );
    let reply: Value = serde_json::from_str(receipt["output"].as_str().unwrap()).unwrap();
    assert_eq!(reply["outcome"]["panel"]["id"], "browser-cli-fixture");
    let snapshot = &reply["outcome"]["result"];
    let text = snapshot["text"]
        .as_str()
        .or_else(|| snapshot["state"].as_str())
        .expect("the Browser must return a human-readable snapshot");

    let mut remember_id = None;
    let rows: Vec<_> = text
        .lines()
        .filter(|line| line.trim_start().starts_with("- "))
        .map(|line| {
            let (label, flags) = line.split_once(" [").unwrap_or((line, ""));
            let flags: Vec<_> = flags
                .split(['[', ']', ','])
                .map(str::trim)
                .filter(|flag| !flag.is_empty())
                .filter(|flag| {
                    if let Some(id) = flag.strip_prefix("id=") {
                        if label == "- checkbox \"Remember me\"" {
                            remember_id = Some(id.parse::<u32>().unwrap());
                        }
                        false
                    } else {
                        true
                    }
                })
                .collect();
            let label = match label {
                "- StaticText \"Some prose\"" => "- text \"Some prose\"",
                other => other,
            };
            (label, flags)
        })
        .collect();
    assert_eq!(
        rows,
        [
            ("- link \"Docs\"", vec![]),
            ("- text \"Some prose\"", vec![]),
            ("- checkbox \"Remember me\"", vec!["focused"]),
            ("- button \"Menu\"", vec!["collapsed", "level=2"]),
        ],
        "unnamed containers, list markers, whitespace and duplicate owner text must be omitted"
    );

    let remember_id = remember_id.expect("the visible checkbox must have a snapshot element id");
    let checkbox = snapshot["elements"]
        .as_array()
        .and_then(|elements| elements.iter().find(|element| element["id"] == remember_id))
        .expect("the same checkbox must be available as a structured element");
    assert_eq!(
        checkbox["states"],
        json!({ "checked": "false", "required": false, "readonly": false, "focused": true })
    );
}

#[test]
#[ignore = "gap: browser-native-durable-snapshot-element-ids"]
fn mounted_browser_clicks_an_earlier_snapshot_id_and_refuses_an_unissued_id() {
    let report = mounted_semantic_browser(BrowserFixture::DurableElementIds);
    let reply = |step: &str, status: i32| {
        let receipt = &report["browserSemanticReceipts"][step];
        assert_eq!(receipt["status"], status, "{step}: {receipt}");
        let reply: Value = serde_json::from_str(receipt["output"].as_str().unwrap()).unwrap();
        let outcome = reply["outcome"].clone();
        assert_eq!(outcome["panel"]["id"], "browser-cli-fixture", "{step}");
        outcome
    };
    let first = reply("durable-first", 0);
    assert_eq!(reply("durable-add", 0)["kind"], "done");
    assert_eq!(reply("durable-wait", 0)["kind"], "done");
    let second = reply("durable-second", 0);
    assert_eq!(first["tab"], second["tab"]);
    assert_eq!(first["navigation"], second["navigation"]);
    let id = |snapshot: &Value, label: &str| {
        let prefix = format!("- button \"{label}\" ");
        snapshot["result"]["text"]
            .as_str()
            .unwrap()
            .lines()
            .filter_map(|line| line.trim_start().strip_prefix(&prefix))
            .map(|flags| {
                let (_, id) = flags.rsplit_once("id=").unwrap();
                id.strip_suffix(']').unwrap().parse::<u32>().unwrap()
            })
            .next()
    };
    let original = id(&first, "Durable original").unwrap();
    assert_eq!(id(&second, "Durable original"), Some(original));
    assert_eq!(id(&first, "New sibling"), None);
    let sibling = id(&second, "New sibling").unwrap();
    assert_ne!(sibling, original);
    assert_ne!(original, 999);
    assert_ne!(sibling, 999);

    let clicked = reply("durable-click-old", 0);
    assert_eq!(clicked["kind"], "done");
    assert_eq!(clicked["tab"], second["tab"]);
    assert_eq!(clicked["navigation"], second["navigation"]);
    let unknown = reply("durable-click-unknown", 1);
    assert_eq!(unknown["kind"], "failed");
    assert_eq!(unknown["tab"], second["tab"]);
    assert_eq!(
        unknown["message"],
        "element 999 is not in the page; take a new snapshot"
    );
    let mut events: Vec<_> = report["browserSemanticEvents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|event| event.as_str().unwrap())
        .collect();
    events.sort_unstable();
    assert_eq!(events, ["durable-added", "durable-clicked", "ready"]);
}
