#![cfg(target_os = "macos")]

use std::process::Command;

#[test]
#[ignore = "gap: browser-device-proxy-live-policy"]
fn mounted_browser_settings_allow_editing_the_device_proxy_url() {
    let xtask = std::env::var_os("CATE_NATIVE_FIXTURE_XTASK")
        .expect("the Browser proxy settings test requires a fixture xtask executable");
    let application = std::env::var_os("CATE_NATIVE_FIXTURE_BROWSER_APP")
        .expect("the Browser proxy settings test requires a signed private development app");
    let output = Command::new(xtask)
        .args(["test-native", "--desktop-browser-concurrent"])
        .arg(application)
        .env("CATE_NATIVE_BROWSER_DETACHED_SETTINGS", "1")
        .env("CATE_NATIVE_BROWSER_PROXY_CONTROLS", "1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "native Browser proxy settings fixture failed:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
