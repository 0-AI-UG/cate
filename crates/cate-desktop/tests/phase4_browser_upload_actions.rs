#![cfg(all(target_os = "macos", feature = "e2e"))]

use cate_test_support::{FixtureProcess, TestRun};
use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};

const ORIGIN: &str = include_str!(
    "../../../fixtures/browser-surface/launch/phase4_browser_upload_actions_origin.py"
);
const WAIT_FOR_NAVIGATION: &str =
    include_str!("../../../fixtures/browser-surface/launch/phase4_wait_for_browser_navigation.sh");
const CALLER: &str =
    include_str!("../../../fixtures/browser-surface/launch/phase4_browser_upload_actions.sh");

async fn mounted_upload(variant: &str, expected: &[Value]) {
    let xtask = std::env::var_os("CATE_NATIVE_FIXTURE_XTASK")
        .expect("inject the native fixture xtask executable");
    let application = std::env::var_os("CATE_NATIVE_FIXTURE_BROWSER_APP")
        .expect("inject the signed private Browser fixture app");
    let cli = std::env::var("CATE_TEST_CLI").expect("inject the matching fixture cate CLI");
    assert!(Path::new(&cli).is_absolute());

    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root();
    fs::write(
        root.join("outside.txt"),
        b"private file outside the workspace",
    )
    .unwrap();
    let mut origin = FixtureProcess::spawn(
        Command::new("/usr/bin/python3")
            .env_clear()
            .args(["-B", "-c", ORIGIN])
            .current_dir(root),
    )
    .unwrap();
    let ready = origin.read_json("").await.unwrap();
    let port = ready["port"].as_u64().unwrap();
    let caller = root.join("advanced-upload-browser-caller");
    fs::write(
        &caller,
        format!(
            "#!/bin/sh\ncli='{}'\norigin='http://127.0.0.1:{port}/'\nvariant='{variant}'\n{WAIT_FOR_NAVIGATION}\n{CALLER}",
            cli.replace('\'', "'\\''")
        ),
    )
    .unwrap();
    fs::set_permissions(&caller, fs::Permissions::from_mode(0o500)).unwrap();

    let output = tokio::process::Command::new(xtask)
        .args(["test-native", "--desktop-browser-panel-dev"])
        .arg(application)
        .env("CATE_NATIVE_FIXTURE_BROWSER_CLI", caller)
        .env("CATE_NATIVE_FIXTURE_BROWSER_CLI_MODE", "snapshot")
        .env_remove("CATE_NATIVE_BROWSER_SEMANTIC_FIXTURE")
        .kill_on_drop(true)
        .output()
        .await
        .unwrap();
    let caller_log = fs::read_to_string(root.join("actions.log")).unwrap_or_default();
    assert!(
        output.status.success(),
        "{}\n{caller_log}",
        String::from_utf8_lossy(&output.stderr)
    );

    let receipts: Vec<Value> = fs::read_to_string(root.join("events.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(receipts, expected, "{caller_log}");
}

#[tokio::test]
#[ignore = "gap: browser-native-workspace-file-handoff"]
async fn mounted_browser_upload_selects_two_workspace_files_in_order() {
    mounted_upload(
        "multi",
        &[json!({"event": "selected", "files": ["first.txt", "second.txt"]})],
    )
    .await;
}

#[tokio::test]
#[ignore = "gap: browser-native-workspace-file-handoff"]
async fn mounted_browser_upload_drops_a_workspace_file_on_the_page() {
    mounted_upload(
        "drop",
        &[json!({"event": "dropped", "files": ["dropped.txt"]})],
    )
    .await;
}

#[tokio::test]
#[ignore = "gap: browser-native-workspace-file-handoff"]
async fn mounted_browser_upload_uses_both_hidden_input_chooser_routes() {
    let picked = json!({"event": "picked", "files": ["picture.png"]});
    mounted_upload("chooser", &[picked.clone(), picked]).await;
}

#[tokio::test]
#[ignore = "gap: browser-native-workspace-file-handoff"]
async fn mounted_browser_upload_explains_the_outside_file_refusal() {
    mounted_upload("outside", &[]).await;
}
