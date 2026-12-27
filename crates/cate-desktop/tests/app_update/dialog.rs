use super::*;
use cate_client::{DocumentConnectionState, TrustState};
use cate_desktop::{LocalDocumentSession, LocalReconnectSession};
use cate_foundation::paths::{DataPaths, WorkspacePaths};
use cate_model::ClientId;
use cate_protocol::ClientDeclaration;
use cate_test_support::FixtureProcess;
use serde_json::{Value, json};
use std::{io::Write, os::unix::fs::OpenOptionsExt, path::PathBuf};
use tokio::time::timeout;

#[tokio::test]
#[ignore = "gap: signed-update-dialog-focus-and-escape"]
async fn signed_update_dialog_focus_and_escape_leave_the_update_staged() {
    let result = run_native_dialog("escape").await;
    assert_eq!(
        (&result["initialFocusLater"], &result["escaped"]),
        (&json!(true), &json!(true)),
        "the signed ready dialog must focus Later and handle Escape: {result}"
    );
}

#[tokio::test]
#[ignore = "gap: signed-update-dialog-cancel-restart"]
async fn signed_update_dialog_protects_pending_restart_and_restores_controls_after_cancel() {
    let result = run_native_dialog("cancel").await;
    assert_eq!(result["normalQuitCancel"], true, "{result}");
    assert_eq!(result["restartConfirmation"], true, "{result}");
    assert_eq!(result["escapeProtected"], true, "{result}");
    assert_eq!(result["restoredAfterCancel"], true, "{result}");
}

async fn run_native_dialog(scenario: &str) -> Value {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root().canonicalize().unwrap();
    let installation = root.join("apps");
    let data_root = root.join("d");
    let engine_root = root.join("engines");
    let home = root.join("home");
    let workspace = root.join("Update Fixture Workspace");
    for path in [&installation, &data_root, &engine_root, &home, &workspace] {
        prepare_private_directory(path).unwrap();
    }

    let previous = PathBuf::from(std::env::var_os("CATE_TEST_SIGNED_DESKTOP").unwrap())
        .canonicalize()
        .unwrap();
    let installed = installation.join(updater::INSTALLED);
    run(Command::new("/bin/cp")
        .arg("-cR")
        .arg(previous)
        .arg(&installed));
    run(Command::new("/usr/bin/codesign")
        .args(["--verify", "--strict", "--deep"])
        .arg(&installed));
    let version = env!("CARGO_PKG_VERSION");
    assert_eq!(
        String::from_utf8_lossy(
            &run(Command::new("/usr/libexec/PlistBuddy")
                .args(["-c", "Print :CFBundleShortVersionString"])
                .arg(installed.join("Contents/Info.plist")))
            .stdout
        )
        .trim(),
        version
    );
    let next = format!(
        "{}.0.0",
        version.split('.').next().unwrap().parse::<u64>().unwrap() + 1
    );
    let staged = installation.join(updater::STAGED);
    let pins = updater::Pins {
        previous: code_hash(&installed),
        candidate: signed_app(&staged, &next, "int main(void) { return 73; }"),
    };
    let archive = root.join("candidate.tar.gz");
    pack(&staged, &archive);
    let feed = updater::prepare(
        &installation,
        EngineReleaseChannel::Stable,
        pins.clone(),
        Some(("https://127.0.0.1:1/candidate.tar.gz", &archive)),
    )
    .unwrap();
    let (signer, _) = SigningKey::generate().unwrap();
    let feed_key = root.join("feed-key.spki");
    write_private(&feed_key, signer.public_key());
    let records = data_root.join("app-updates");
    let version_records = records.join(version);
    prepare_private_directory(&records).unwrap();
    prepare_private_directory(&version_records).unwrap();
    write_private(&version_records.join("feed.json"), feed.as_bytes());
    write_private(
        &version_records.join("feed.sig"),
        &signer
            .sign(&updater::signing_message(feed.as_bytes()))
            .unwrap(),
    );
    write_private(
        &data_root.join("app-update.json"),
        &serde_json::to_vec(&json!({
            "channel": "stable",
            "manifestUrl": "https://127.0.0.1:1/feed.json",
            "signatureUrl": "https://127.0.0.1:1/feed.sig",
            "feedKey": feed_key,
        }))
        .unwrap(),
    );
    let (engine_release, _) = SigningKey::generate().unwrap();
    let release_key = root.join("release-key.spki");
    write_private(&release_key, engine_release.public_key());
    let paths = DataPaths::new(&data_root).unwrap();
    prepare_private_directory(&paths.device).unwrap();
    write_private(
        &paths.device.join("ui-state.json"),
        br#"{"whatsNewSeenVersion":"","onboardingCompleted":true}"#,
    );
    write_private(
        &paths.device.join("general-settings.json"),
        br#"{"warnBeforeQuit":true}"#,
    );

    let paths = WorkspacePaths::new(&workspace, &paths).unwrap();
    let fixture_engine =
        std::env::var_os("CATE_TEST_ENGINE").expect("inject a native fixture engine");
    let mut engine = FixtureProcess::spawn(
        Command::new(fixture_engine)
            .env_clear()
            .current_dir(&root)
            .arg("serve")
            .arg(paths.workspace())
            .arg("--data-root")
            .arg(paths.data_root()),
    )
    .unwrap();
    assert_eq!(
        engine.read_json("").await.unwrap()["runtime_id"],
        paths.runtime_id()
    );
    let mut client = LocalReconnectSession::new(
        LocalDocumentSession::new(ClientId::new("signed-update-dialog").unwrap()),
        paths.socket(),
        ClientDeclaration {
            kind: Default::default(),
            public_key: vec![111],
            name: "private update dialog".into(),
            features: vec![],
        },
    );
    client.enable_trust().unwrap();
    timeout(Duration::from_secs(8), async {
        while client.session().core().state() != DocumentConnectionState::Live
            || client.session().trust().unwrap().state() != TrustState::AwaitingDecision
        {
            client.step().await.unwrap();
        }
        client.decide_trust(true).unwrap();
        while !client.session().workspace_ready()
            || client.session().trust().unwrap().state() != TrustState::Trusted
        {
            client.step().await.unwrap();
        }
    })
    .await
    .expect("isolated workspace did not become trusted");

    let executable = installed.join(EXECUTABLE);
    // Keep an independent read lease on the private pair. If the dialog
    // incorrectly accepts the restart, activation still cannot exchange it.
    let lease = managed_app_launch(&executable).unwrap().unwrap();
    let helper = compile_probe(&root);
    let output = Command::new(helper)
        .args([scenario])
        .arg(executable)
        .arg(&workspace)
        .arg(&data_root)
        .arg(&engine_root)
        .arg(&release_key)
        .arg(&home)
        .arg(root.join("desktop.log"))
        .output()
        .unwrap();
    client.stop();
    assert_eq!(code_hash(&installed), pins.previous);
    assert_eq!(code_hash(&staged), pins.candidate);
    assert!(!installation.join(".cate-app-update.json").exists());
    drop(lease);
    assert!(
        output.status.success(),
        "signed fixture failed before its update assertions: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        fs::read_to_string(root.join("desktop.log")).unwrap_or_default(),
    );
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    println!(
        "{scenario} signed update dialog, both code hashes and staged transaction unchanged: {result}"
    );
    result
}

fn write_private(path: &Path, bytes: &[u8]) {
    fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)
        .unwrap()
        .write_all(bytes)
        .unwrap();
}

fn compile_probe(root: &Path) -> PathBuf {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/e2e/native");
    let helper = root.join("update-dialog-probe");
    run(Command::new("/usr/bin/xcrun")
        .args([
            "--sdk",
            "macosx",
            "swiftc",
            "-j",
            "1",
            "-parse-as-library",
            "-warnings-as-errors",
            "-module-cache-path",
        ])
        .arg(root.join("swift-cache"))
        .arg(source.join("macos_update_ready_dialog.swift"))
        .arg("-o")
        .arg(&helper));
    helper
}
