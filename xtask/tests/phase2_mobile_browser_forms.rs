#![cfg(all(target_os = "macos", target_arch = "aarch64"))]

use std::{path::Path, process::Command};

#[test]
#[ignore = "gap: mobile-native-browser-credential-entrypoint"]
fn the_installed_ios_browser_panel_can_mount_its_page_for_form_actions() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let output = Command::new("/bin/bash")
        .args(["ios/fixtures/uniffi/run.sh", "--candidate-app-probe"])
        .current_dir(root)
        .env("CATE_MOBILE_TEST_BROWSER_ENTRYPOINT", "1")
        .output()
        .expect("run the installed app in its disposable iOS simulator");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "the signed UIKit Browser fixture did not settle:\n{stdout}\n{stderr}"
    );
    let evidence = stdout
        .lines()
        .find_map(|line| line.strip_prefix("BROWSER_ENTRYPOINT "))
        .expect("the installed app did not log its native Browser entrypoint");
    let evidence: serde_json::Value = serde_json::from_str(evidence).unwrap();
    println!("{evidence}");
    assert_eq!(evidence["admittedBrowserRow"], true);
    assert_eq!(evidence["terminalCanOpen"], true);
    assert_eq!(
        (
            evidence["browserCanOpen"].as_bool(),
            evidence["mountedWebView"].as_bool()
        ),
        (Some(true), Some(true)),
        "the admitted iOS Browser must mount its page before native fill or capture can reach a form"
    );
}
