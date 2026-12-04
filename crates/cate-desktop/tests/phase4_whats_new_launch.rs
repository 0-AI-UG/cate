#![cfg(all(target_os = "macos", feature = "e2e"))]

use cate_foundation::{SigningKey, prepare_private_directory};
use cate_test_support::TestRun;
use std::{
    fs::{self, OpenOptions},
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::Command,
};

#[test]
#[ignore = "gap: whats-new-does-not-open-on-update-launch"]
fn a_signed_update_launch_shows_release_notes_once() {
    let app = PathBuf::from(
        std::env::var_os("CATE_TEST_SIGNED_DESKTOP")
            .expect("provide a signed development bundle and take the native console lock"),
    );
    assert!(
        Command::new("/usr/bin/codesign")
            .args(["--verify", "--strict"])
            .arg(&app)
            .status()
            .unwrap()
            .success()
    );
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root();
    for directory in ["data", "data/device", "home", "engines"] {
        prepare_private_directory(&root.join(directory)).unwrap();
    }
    let state = root.join("data/device/ui-state.json");
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&state)
        .unwrap()
        .write_all(br#"{"onboardingCompleted":true,"whatsNewSeenVersion":"0.0.1"}"#)
        .unwrap();
    let (release_signer, _) = SigningKey::generate().unwrap();
    let key = root.join("release-key.spki");
    fs::write(&key, release_signer.public_key()).unwrap();

    let probe = root.join("whats-new-launch");
    let compiled = Command::new("/usr/bin/xcrun")
        .args([
            "--sdk",
            "macosx",
            "swiftc",
            "-parse-as-library",
            "-warnings-as-errors",
        ])
        .arg("-module-cache-path")
        .arg(root.join("modules"))
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/e2e/native/phase4_whats_new_launch.swift"
        ))
        .arg("-o")
        .arg(&probe)
        .output()
        .unwrap();
    assert!(
        compiled.status.success(),
        "native What's New probe did not compile: {}",
        String::from_utf8_lossy(&compiled.stderr)
    );

    let result = Command::new(probe)
        .arg(app.join("Contents/MacOS/cate-desktop"))
        .arg(root)
        .arg(key)
        .arg(env!("CARGO_PKG_VERSION"))
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "native What's New probe failed: {}{}",
        String::from_utf8_lossy(&result.stderr),
        fs::read_to_string(root.join("desktop.log")).unwrap_or_default()
    );
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(state).unwrap()).unwrap();
    assert_eq!(saved["whatsNewSeenVersion"], env!("CARGO_PKG_VERSION"));
    assert_eq!(saved["onboardingCompleted"], true);
}
