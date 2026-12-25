#![cfg(all(target_os = "macos", feature = "e2e"))]

use cate_test_support::{FixtureProcess, TestRun};
use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};

const ORIGIN: &str =
    include_str!("../../../fixtures/browser-surface/launch/phase4_page_operation_origin.py");
const WAIT_FOR_NAVIGATION: &str =
    include_str!("../../../fixtures/browser-surface/launch/phase4_wait_for_browser_navigation.sh");
const CALLER: &str =
    include_str!("../../../fixtures/browser-surface/launch/phase4_page_operation_cli.sh");

async fn run_mounted_page_operations(mode: &str) {
    let xtask = std::env::var_os("CATE_NATIVE_FIXTURE_XTASK").expect("inject the fixture xtask");
    let application = std::env::var_os("CATE_NATIVE_FIXTURE_BROWSER_APP")
        .expect("inject the signed private Browser fixture");
    let cli = std::env::var("CATE_TEST_CLI").expect("inject the matching fixture cate CLI");
    assert!(Path::new(&cli).is_absolute());
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root();
    let mut origin = FixtureProcess::spawn(
        Command::new("/usr/bin/python3")
            .env_clear()
            .args(["-B", "-c", ORIGIN])
            .current_dir(root),
    )
    .unwrap();
    let ready = origin.read_json("").await.unwrap();
    let port = ready["port"].as_u64().unwrap();
    let caller = root.join("page-operation-caller");
    fs::write(
        &caller,
        format!(
            "#!/bin/sh\ncli='{}'\norigin='http://127.0.0.1:{port}/controls'\nmode={mode}\n{WAIT_FOR_NAVIGATION}\n{CALLER}",
            cli.replace('\'', "'\\''"),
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
    let stderr = String::from_utf8_lossy(&output.stderr);
    let caller_log = fs::read_to_string(root.join("page-operation.log")).unwrap_or_default();
    assert!(output.status.success(), "{stderr}\n{caller_log}");
    println!("{stderr}\n{caller_log}");
}

#[tokio::test]
#[ignore = "requires a signed desktop and its matching browser host"]
async fn mounted_browser_cli_reads_edits_selects_and_captures_the_live_document() {
    run_mounted_page_operations("document").await;
}

#[tokio::test]
#[ignore = "requires a signed desktop and its matching browser host"]
async fn mounted_browser_cli_routes_pointer_form_dialog_and_diagnostic_operations() {
    run_mounted_page_operations("controls").await;
}
