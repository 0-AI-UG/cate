#![cfg(all(target_os = "macos", feature = "e2e"))]

use cate_foundation::{
    SigningKey,
    paths::{DataPaths, WorkspacePaths},
    prepare_private_directory,
};
use cate_test_support::TestRun;
use cate_transport::LocalListener;
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex},
};
use tokio::sync::OnceCell;

#[path = "phase2_desktop_availability/peer.rs"]
mod peer;
use peer::{AvailabilityPeer, Change};

#[tokio::test]
#[ignore = "gap: signed-availability-laptop-presets"]
async fn signed_laptop_availability_has_ordered_presets_and_drops_command_retention() {
    let result = observe().await;
    assert_eq!(result["commandRetentionChanged"], true, "{result}");
    assert_eq!(
        result["manualKeepAwakeInitiallySupported"], true,
        "{result}"
    );
    assert_eq!(result["laptopModePresent"], true, "{result}");
    assert_eq!(result["laptopPresetsPresent"], true, "{result}");
}

#[tokio::test]
#[ignore = "gap: signed-availability-server-recommendation"]
async fn signed_availability_recommends_first_always_available_on_a_server() {
    let result = observe().await;
    assert_eq!(result["manualKeepAwakeUnavailable"], true, "{result}");
    assert_eq!(result["serverModePresent"], true, "{result}");
    assert_eq!(result["recommendedPresetPresent"], true, "{result}");
}

#[tokio::test]
#[ignore = "gap: signed-availability-paired-device-warning"]
async fn signed_availability_warns_paired_devices_then_keeps_the_workspace_available() {
    let result = observe().await;
    assert_eq!(result["pairedDeviceInShare"], true, "{result}");
    assert_eq!(result["alwaysAvailableChanged"], true, "{result}");
    assert_eq!(result["pairedDeviceWarning"], true, "{result}");
    assert_eq!(result["stayAvailableAffordance"], true, "{result}");
}

#[tokio::test]
#[ignore = "gap: signed-availability-custom-triggers-and-inline-share"]
async fn signed_availability_names_custom_retention_and_offers_sharing_with_no_devices() {
    let result = observe().await;
    assert_eq!(result["emptyDevicesInShare"], true, "{result}");
    assert_eq!(result["customCommandOnlyPolicyObserved"], true, "{result}");
    assert_eq!(result["customTriggersPresent"], true, "{result}");
    assert_eq!(result["inlineShareAffordance"], true, "{result}");
}

#[tokio::test]
#[ignore = "gap: signed-availability-manual-retry-and-runtime-version"]
async fn signed_availability_replaces_loading_with_the_error_and_a_manual_retry() {
    let result = observe().await;
    assert_eq!(result["loadingVisible"], true, "{result}");
    assert_eq!(result["automaticErrorVisible"], true, "{result}");
    assert_eq!(result["recoveredAutomatically"], true, "{result}");
    assert_eq!(result["loadingRemovedOnError"], true, "{result}");
    assert_eq!(result["runtimeErrorDetailVisible"], true, "{result}");
    assert_eq!(result["explicitRetryAffordance"], true, "{result}");
    assert_eq!(result["runtimeVersionVisible"], true, "{result}");
}

#[tokio::test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
async fn signed_availability_recovers_and_writes_only_the_typed_lifetime_policy() {
    let result = observe().await;
    assert_eq!(result["laptopModePresent"], true, "{result}");
    assert_eq!(result["laptopPresetsPresent"], true, "{result}");
    assert_eq!(result["serverModePresent"], true, "{result}");
    assert_eq!(result["recommendedPresetPresent"], true, "{result}");
    assert_eq!(result["automaticErrorVisible"], true, "{result}");
    assert_eq!(result["recoveredAutomatically"], true, "{result}");
    assert_eq!(result["commandRetentionChanged"], true, "{result}");
    assert_eq!(result["alwaysAvailableChanged"], true, "{result}");
    assert_eq!(result["savingDisablesControls"], true, "{result}");
}

async fn observe() -> &'static Value {
    static RESULT: OnceCell<Result<Value, tokio::task::JoinError>> = OnceCell::const_new();
    RESULT
        .get_or_init(|| async { tokio::spawn(run_ui()).await })
        .await
        .as_ref()
        .expect("the shared signed Availability fixture failed")
}

async fn run_ui() -> Value {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root().canonicalize().unwrap();
    let workspace = root.join("Availability Fixture");
    prepare_private_directory(&workspace).unwrap();
    let paths = WorkspacePaths::new(&workspace, &DataPaths::new(&root.join("d")).unwrap()).unwrap();
    prepare_private_directory(paths.directory()).unwrap();
    let listener = LocalListener::bind(&paths.socket()).unwrap();
    let peer = Arc::new(Mutex::new(AvailabilityPeer::new(root.clone())));
    let listener_task = tokio::spawn(peer::serve(listener, Arc::clone(&peer)));

    let release_key = root.join("release-key.spki");
    let (release_signer, _) = SigningKey::generate().unwrap();
    fs::write(&release_key, release_signer.public_key()).unwrap();
    let bundle = PathBuf::from(
        std::env::var_os("CATE_TEST_SIGNED_DESKTOP").expect("inject a private signed Cate .app"),
    )
    .canonicalize()
    .unwrap();
    assert_success(
        Command::new("/usr/bin/codesign")
            .args(["--verify", "--strict"])
            .arg(&bundle),
    );
    let helper = root.join("availability-probe");
    assert_success(
        Command::new("/usr/bin/xcrun")
            .args([
                "--sdk",
                "macosx",
                "swiftc",
                "-parse-as-library",
                "-warnings-as-errors",
                "-module-cache-path",
            ])
            .arg(root.join("swift-cache"))
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/e2e/native/availability_settings.swift"
            ))
            .arg("-o")
            .arg(&helper),
    );

    let output = tokio::process::Command::new(helper)
        .arg(bundle.join("Contents/MacOS/cate-desktop"))
        .arg(&root)
        .arg(release_key)
        .arg(workspace)
        .output()
        .await
        .unwrap();
    listener_task.abort();
    let state = peer.lock().unwrap();
    assert!(
        output.status.success(),
        "private Availability fixture failed: {}\n{}\nruntime methods: {:?}",
        String::from_utf8_lossy(&output.stderr),
        fs::read_to_string(root.join("desktop.log")).unwrap_or_default(),
        state.methods,
    );
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(state.read_attempts >= 2, "{:?}", state.methods);
    assert_eq!(
        state.changes,
        [
            Change::Activity {
                revision: 3,
                agents: true,
                commands: false,
                clients: true
            },
            Change::Available {
                revision: 4,
                available: true
            },
            Change::Activity {
                revision: 5,
                agents: false,
                commands: false,
                clients: true
            },
            Change::Available {
                revision: 6,
                available: false
            },
        ],
    );
    assert!(
        !state
            .methods
            .iter()
            .any(|method| method == cate_protocol::runtime_rpc::SET_KEEP_AWAKE)
    );
    println!("signed Availability observations {result}");
    result
}

fn assert_success(command: &mut Command) {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
