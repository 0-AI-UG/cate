#![cfg(all(target_os = "macos", feature = "e2e"))]

use serde_json::Value;
use std::{fs, path::Path, process::Command};

#[test]
#[ignore = "gap: browser-native-password-form-bridge"]
fn mounted_browser_offers_origin_bound_autofill_and_captures_native_form_submissions() {
    let xtask = std::env::var_os("CATE_NATIVE_FIXTURE_XTASK")
        .expect("inject the native fixture xtask executable");
    let application = std::env::var_os("CATE_NATIVE_FIXTURE_BROWSER_APP")
        .expect("inject the signed private Browser fixture app");
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    let output = Command::new(xtask)
        .args(["test-native", "--desktop-browser-panel-dev"])
        .arg(application)
        .env("CATE_NATIVE_BROWSER_PASSWORD_FORMS", "1")
        .env(
            "CATE_NATIVE_PASSWORD_FIXTURE_HTML",
            root.join("fixtures/browser-surface/launch/phase2_password_forms.html"),
        )
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "signed Browser password fixture failed:\n{stdout}\n{stderr}"
    );
    let report = stderr
        .lines()
        .find_map(|line| line.strip_prefix("Native window evidence in "))
        .expect("native runner did not report its evidence directory");
    let result_file = Path::new(report).join("desktop-browser-panel-dev.json");
    let text = fs::read_to_string(&result_file).unwrap();
    let result: Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
    println!("{result}");

    let events = result["credentialEvents"].as_array().unwrap();
    for event in [
        "ready",
        "username-focus",
        "ordinary-focus",
        "autofill-ready",
        "password-focus",
        "formless-ready",
        "formless-click",
        "username-step",
        "step-password-focus",
        "password-enter",
        "native-submit",
    ] {
        assert!(
            events.contains(&Value::from(event)),
            "missing actual native page event {event}"
        );
    }
    let stored = &result["stored"];
    assert_eq!(stored["autofillSeeded"], true);
    assert_eq!(stored["exactOrigin"], true);
    assert_eq!(stored["otherOriginEmpty"], true);
    let checks = [
        (
            "username-first offer and ordinary-field dismissal",
            result["usernameOffer"] == true && result["ordinaryDismissed"] == true,
        ),
        (
            "anchored password popup and paired autofill",
            result["passwordOffer"] == true
                && result["anchored"] == true
                && events.contains(&Value::from("paired-fill"))
                && result["popupDismissed"] == true,
        ),
        ("formless click capture", stored["spaCaptured"] == true),
        ("two-step Enter capture", stored["stepCaptured"] == true),
        (
            "replacement password capture",
            stored["replacementSaved"] == true,
        ),
    ];
    let missing: Vec<_> = checks
        .iter()
        .filter_map(|(name, passed)| (!passed).then_some(*name))
        .collect();
    assert!(
        missing.is_empty(),
        "native Browser password bridge must implement {missing:?}"
    );
}
