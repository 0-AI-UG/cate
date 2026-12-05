#![cfg(all(target_os = "macos", feature = "e2e"))]

use cate_test_support::{FixtureProcess, TestRun};
use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};

const PRIVATE_ORIGIN: &str =
    include_str!("../../../fixtures/browser-surface/launch/phase4_workspace_upload_origin.py");
const FILE_NAME: &str = "browser-upload-fixture.txt";
const WAIT_FOR_NAVIGATION: &str =
    include_str!("../../../fixtures/browser-surface/launch/phase4_wait_for_browser_navigation.sh");
const CALLER: &str = r#"
set -eu
if [ "${1:-}" != browser ] || [ "${2:-}" != snapshot ]; then
    exec "$cli" "$@"
fi

root=${0%/*}
file=browser-upload-fixture.txt
run_browser() {
    "$cli" browser "$@" --target browser-cli-fixture
}
{
    /bin/cp "$root/$file" "$file"
    run_browser goto "$origin" --tab 1
    wait_for_browser_navigation "Submit attachment"
    run_browser upload --name Attachment --exact "./$file"
    run_browser wait --text "$file" --timeout 8000
    run_browser click --role button --name "Submit attachment" --exact
    run_browser wait --text "Upload received" --timeout 8000
} > "$root/browser-upload.log" 2>&1

# Give the outer fixture its normal authenticated snapshot-step receipt.
exec "$cli" browser tabs --json --target browser-cli-fixture
"#;

#[tokio::test]
#[ignore = "gap: browser-native-workspace-upload-exact-bytes"]
async fn mounted_browser_upload_sends_the_exact_workspace_file() {
    let xtask = std::env::var_os("CATE_NATIVE_FIXTURE_XTASK")
        .expect("inject the native fixture xtask executable");
    let application = std::env::var_os("CATE_NATIVE_FIXTURE_BROWSER_APP")
        .expect("inject the signed private Browser fixture app");
    let cli = std::env::var("CATE_TEST_CLI").expect("inject the real fixture cate CLI");
    assert!(Path::new(&cli).is_absolute());

    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root();
    let mut origin = FixtureProcess::spawn(
        Command::new("/usr/bin/python3")
            .env_clear()
            .args(["-B", "-c", PRIVATE_ORIGIN])
            .arg(root)
            .current_dir(root),
    )
    .unwrap();
    let ready = origin.read_json("").await.unwrap();
    let port = ready["port"].as_u64().unwrap();

    let mut expected = "Uploaded through Cate: Grüße 日本語\r\n"
        .as_bytes()
        .to_vec();
    expected.extend(0..=u8::MAX);
    fs::write(root.join(FILE_NAME), &expected).unwrap();
    let caller = root.join("upload-browser-caller");
    fs::write(
        &caller,
        format!(
            "#!/bin/sh\ncli='{}'\norigin='http://127.0.0.1:{port}/upload'\n{WAIT_FOR_NAVIGATION}\n{CALLER}",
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
    let stderr = String::from_utf8_lossy(&output.stderr);
    let caller_log = fs::read_to_string(root.join("browser-upload.log")).unwrap_or_default();
    assert!(output.status.success(), "{stderr}\n{caller_log}");
    println!("{stderr}");

    let receipts = fs::read_to_string(root.join("uploads.jsonl"))
        .expect("the mounted Browser must make one real upload request");
    let received: Vec<Value> = receipts
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(received, [json!({"name": FILE_NAME, "bytes": expected})]);
}
