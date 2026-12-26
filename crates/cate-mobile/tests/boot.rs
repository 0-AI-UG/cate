mod common;

use common::{Phone, Stored};
use serde_json::{Value, json};
#[cfg(target_os = "macos")]
use std::path::Path;

/// The state of a phone that knows no computer, as the app's decoder test
/// reads it too (`ios/Tests/CoreStateTests.swift`).
const GOLDEN: &str = include_str!("golden/boot-state.json");

#[test]
fn a_first_launch_is_ready_with_an_empty_state_the_app_reads() {
    let phone = Phone::booted();
    let mut state = phone.state.clone();
    let client = state["clientId"].as_str().unwrap().to_owned();
    assert_eq!(client.len(), 64);
    state["clientId"] = json!("client");
    let golden: Value = serde_json::from_str(GOLDEN).unwrap();
    assert_eq!(
        state,
        golden,
        "{}",
        serde_json::to_string_pretty(&state).unwrap()
    );
}

#[test]
fn the_device_key_is_made_once_and_the_client_keeps_its_id() {
    let first = Phone::booted();
    let client = first.state["clientId"].clone();
    let stored = first.stop();
    let key = stored.keychain["device-key"].clone();

    let mut second = Phone::start(stored);
    second.until("ready", |phone| phone.ready);
    assert_eq!(second.state["clientId"], client);
    assert_eq!(second.stored.keychain["device-key"], key);
}

#[test]
fn a_stored_key_that_does_not_hold_is_replaced() {
    let mut stored = Stored::default();
    stored
        .keychain
        .insert("device-key".into(), "{\"format\":1}".into());
    let mut phone = Phone::start(stored);
    phone.until("ready", |phone| phone.ready);
    assert_ne!(phone.stored.keychain["device-key"], "{\"format\":1}");
}

#[test]
fn where_links_open_is_kept_on_the_phone() {
    let mut phone = Phone::booted();
    phone
        .call("links.setTarget", json!({ "target": "external" }))
        .unwrap();
    phone.until("the new target", |phone| {
        phone.state["linkOpenTarget"] == "external"
    });
    let mut again = Phone::start(phone.stop());
    again.until("ready", |phone| phone.ready);
    assert_eq!(again.state["linkOpenTarget"], "external");
}

#[test]
fn the_search_is_trimmed_and_an_unknown_method_fails() {
    let mut phone = Phone::booted();
    phone
        .call("search.set", json!({ "query": "  api " }))
        .unwrap();
    assert_eq!(phone.state["search"]["query"], "api");
    assert_eq!(
        phone.call("panel.create", json!({})).unwrap_err(),
        "unknown core method panel.create"
    );
    assert!(phone.call("search.set", json!({})).is_err());
}

/// The app's own decoder reads the golden state.
#[cfg(target_os = "macos")]
#[test]
fn the_apps_decoder_reads_the_boot_state() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    let out = tempfile_dir();
    let binary = out.join("core-state-tests");
    let status = std::process::Command::new("xcrun")
        .args(["swiftc", "-parse-as-library"])
        .args(
            [
                "ios/Cate/Core/CoreModels.swift",
                "ios/Cate/Core/CanvasModel.swift",
                "ios/Tests/CoreStateTests.swift",
            ]
            .map(|file| root.join(file)),
        )
        .arg("-o")
        .arg(&binary)
        .status()
        .unwrap();
    assert!(status.success(), "the app's decoder does not compile");
    let status = std::process::Command::new(&binary)
        .arg(root.join("crates/cate-mobile/tests/golden/boot-state.json"))
        .status()
        .unwrap();
    std::fs::remove_dir_all(&out).unwrap();
    assert!(status.success(), "the app does not read the state");
}

#[cfg(target_os = "macos")]
fn tempfile_dir() -> std::path::PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("swift-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The app's own links are the Rust Connect's, on the one host.
#[test]
fn the_app_claims_the_links_of_the_one_connect_host() {
    let xcconfig = include_str!("../../../ios/Signing.xcconfig");
    let host = format!(
        "CATE_CONNECT_HOST = {}",
        cate_protocol::pairing::CONNECT_HOST
    );
    assert!(xcconfig.lines().any(|line| line == host), "{host}");
}
