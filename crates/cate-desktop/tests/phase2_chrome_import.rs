#![cfg(all(target_os = "macos", feature = "e2e"))]

use cate_test_support::TestRun;
use serde_json::Value;
use std::{fs, io::Write, os::unix::fs::OpenOptionsExt, path::Path, process::Command};

const PRIVATE_CSV: &[u8] = concat!(
    "name,url,username,password,note\r\n",
    "\"Fixture, Inc\",https://import.example.test/login,fixture-user,\"fixture,quoted\"\"value\",\r\n",
    "Unsupported,ftp://import.example.test,ignored-fixture,ignored-fixture,\r\n",
)
.as_bytes();

#[test]
#[ignore = "gap: browser-native-password-import-entrypoint"]
fn signed_password_settings_offers_import_for_private_csv_and_profile_sources() {
    let xtask = std::env::var_os("CATE_NATIVE_FIXTURE_XTASK")
        .expect("inject the native fixture xtask executable");
    let application = std::env::var_os("CATE_NATIVE_FIXTURE_BROWSER_APP")
        .expect("inject the signed private Desktop app");
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let csv = fixture.root().join("chrome-passwords.csv");
    fs::create_dir(fixture.root().join("Default")).unwrap();
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&csv)
        .unwrap()
        .write_all(PRIVATE_CSV)
        .unwrap();

    let output = Command::new(xtask)
        .args(["test-native", "--desktop-shell"])
        .arg(application)
        .env("CATE_NATIVE_FIXTURE_PASSWORD_IMPORT_ROOT", fixture.root())
        .env("CATE_NATIVE_BROWSER_PASSWORD_FORMS", "1")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "the signed Settings and in-memory vault fixture did not settle:\n{stdout}\n{stderr}"
    );
    let report = stderr
        .lines()
        .find_map(|line| line.strip_prefix("Native window evidence in "))
        .expect("native runner did not report its evidence directory");
    let report = Path::new(report).join("desktop-shell.json");
    let text = fs::read_to_string(report).unwrap();
    let outcome: Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
    println!("{outcome}");
    assert_eq!(outcome["savedPasswordsMounted"], true);
    assert_eq!(outcome["fixtureVaultEmpty"], true);
    assert_eq!(outcome["syntheticCSVPresent"], true);
    assert_eq!(outcome["privateProfilePresent"], true);
    assert_eq!(fs::read(csv).unwrap(), PRIVATE_CSV);
    assert!(
        !outcome["enabledImportActions"]
            .as_array()
            .unwrap()
            .is_empty(),
        "mounted Settings → Passwords should expose an enabled import command before a private source can be selected"
    );
}
