#![cfg(all(target_os = "macos", feature = "e2e"))]

use cate_foundation::{SigningKey, prepare_private_directory};
use cate_test_support::TestRun;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn checked(command: &mut Command) {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{command:?} failed: {}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
#[ignore = "gap: desktop-pairing-url-cold-and-warm-delivery"]
fn launch_services_delivers_pairing_links_before_and_after_the_main_window_opens() {
    let source = PathBuf::from(
        std::env::var_os("CATE_TEST_SIGNED_DESKTOP")
            .expect("provide a signed development bundle and take the native console lock"),
    );
    checked(
        Command::new("/usr/bin/codesign")
            .args(["--verify", "--strict"])
            .arg(&source),
    );

    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root();
    for directory in ["data", "data/device", "home", "engines"] {
        prepare_private_directory(&root.join(directory)).unwrap();
    }
    fs::write(
        root.join("data/device/ui-state.json"),
        serde_json::to_vec(&serde_json::json!({
            "onboardingCompleted": true,
            "whatsNewSeenVersion": env!("CARGO_PKG_VERSION"),
        }))
        .unwrap(),
    )
    .unwrap();
    let (release_signer, _) = SigningKey::generate().unwrap();
    let key = root.join("release-key.spki");
    fs::write(&key, release_signer.public_key()).unwrap();

    let app = root.join("Open Requests.app");
    checked(Command::new("/bin/cp").arg("-cR").arg(&source).arg(&app));
    let bundle_id = format!(
        "dev.cate.phase4.open-requests.{}",
        root.file_name().unwrap().to_string_lossy()
    );
    checked(
        Command::new("/usr/bin/plutil")
            .args(["-replace", "CFBundleIdentifier", "-string"])
            .arg(bundle_id)
            .arg(app.join("Contents/Info.plist")),
    );
    checked(
        Command::new("/usr/bin/codesign")
            .args(["--force", "--sign", "-"])
            .arg(&app),
    );
    checked(
        Command::new("/usr/bin/codesign")
            .args(["--verify", "--strict"])
            .arg(&app),
    );

    let probe = root.join("open-requests");
    checked(
        Command::new("/usr/bin/xcrun")
            .args([
                "--sdk",
                "macosx",
                "swiftc",
                "-parse-as-library",
                "-warnings-as-errors",
                "-module-cache-path",
            ])
            .arg(root.join("modules"))
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/e2e/native/phase4_open_requests.swift"
            ))
            .arg("-o")
            .arg(&probe),
    );
    checked(Command::new(probe).arg(&app).arg(root).arg(key));
}
