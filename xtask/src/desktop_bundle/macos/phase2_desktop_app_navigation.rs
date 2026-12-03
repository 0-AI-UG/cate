use super::info_plist;
use cate_test_support::TestRun;
use std::{fs, process::Command};

#[test]
#[ignore = "gap: legacy-native-pairing-url-registration"]
fn the_desktop_bundle_registers_cate_pairing_urls_with_launch_services() {
    let fixture = TestRun::new().unwrap();
    let plist = fixture.root().join("Info.plist");
    fs::write(&plist, info_plist("desktop-app-test", "14.0")).unwrap();
    let parsed = Command::new("/usr/bin/plutil")
        .args(["-convert", "json", "-o", "-", "--"])
        .arg(&plist)
        .output()
        .unwrap();
    assert!(
        parsed.status.success(),
        "{}",
        String::from_utf8_lossy(&parsed.stderr)
    );
    let bundle: serde_json::Value = serde_json::from_slice(&parsed.stdout).unwrap();
    assert_eq!(bundle["CFBundleIdentifier"], "com.cate.app");
    assert!(
        bundle["CFBundleURLTypes"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|url_type| url_type["CFBundleURLSchemes"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|scheme| scheme == "cate")),
        "the staged app must receive cate://pair links from Launch Services"
    );
}
