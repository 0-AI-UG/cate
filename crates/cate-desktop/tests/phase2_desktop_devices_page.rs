#![cfg(all(target_os = "macos", feature = "e2e"))]

use cate_client::DocumentConnectionState;
use cate_desktop::{
    DesktopDevice, DesktopDeviceConfig, DirectAccessCommand, DirectAccessResponse,
    LocalDocumentSession, LocalReconnectSession,
};
use cate_foundation::{
    SigningKey,
    paths::{DataPaths, WorkspacePaths},
    prepare_private_directory,
};
use cate_model::ClientId;
use cate_protocol::{ClientDeclaration, pairing::format_direct_device_key, runtime_rpc};
use cate_test_support::{FixtureProcess, TestRun};
use serde_json::Value;
use std::{
    fs,
    net::UdpSocket,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};
use tokio::{sync::OnceCell, time::timeout};

#[tokio::test]
#[ignore = "gap: signed-devices-invite-confirmation-and-qr"]
async fn signed_share_asks_before_enabling_access_and_displays_invitation_and_qr() {
    let result = devices().await;
    assert_eq!(result["initialOff"], true, "{result}");
    assert_eq!(result["offAfterDismiss"], true, "{result}");
    assert_eq!(result["accessWarning"], true, "{result}");
    assert_eq!(result["codeCopied"], true, "{result}");
    assert_eq!(result["createRequiresListener"], false, "{result}");
    assert_eq!(result["codeDisplayed"], true, "{result}");
    assert_eq!(result["qrVisible"], true, "{result}");
    assert_eq!(result["countdownVisible"], true, "{result}");
}

#[tokio::test]
#[ignore = "gap: signed-devices-copy-display-and-confirmation"]
async fn signed_share_copies_the_displayed_code_and_confirms_copy() {
    let result = devices().await;
    assert_eq!(result["codeCopied"], true, "{result}");
    assert_eq!(result["copyAffordance"], true, "{result}");
    assert_eq!(result["codeDisplayed"], true, "{result}");
    assert_eq!(result["copyConfirmation"], true, "{result}");
}

#[tokio::test]
#[ignore = "gap: signed-devices-expired-copy-control"]
async fn signed_share_disables_the_copy_control_when_an_invitation_expires() {
    let result = devices().await;
    assert_eq!(result["expiredPending"], false, "{result}");
    assert_eq!(result["expiredCopyDisabled"], true, "{result}");
}

#[tokio::test]
#[ignore = "gap: signed-devices-renew-invitation-confirmation"]
async fn signed_share_asks_again_after_new_code_and_changed_access() {
    let result = devices().await;
    assert_eq!(result["invitationCancelled"], true, "{result}");
    assert_eq!(result["distinctReplacementCodes"], true, "{result}");
    assert_eq!(result["newCodeAffordance"], true, "{result}");
    assert_eq!(result["anywhereAccessAffordance"], true, "{result}");
}

#[tokio::test]
#[ignore = "gap: signed-devices-network-narrowing-confirmation"]
async fn signed_share_widens_access_and_confirms_before_narrowing() {
    let result = devices().await;
    assert_eq!(result["narrowedImmediately"], false, "{result}");
    assert_eq!(result["anywhereAccessAffordance"], true, "{result}");
}

#[tokio::test]
#[ignore = "gap: signed-devices-named-roster-with-local-device"]
async fn signed_share_lists_all_devices_with_local_identity_and_revokes_after_confirmation() {
    let result = devices().await;
    assert_eq!(result["guestRetainedAfterCancel"], true, "{result}");
    assert_eq!(result["guestRevokedAfterConfirm"], true, "{result}");
    assert_eq!(result["hostMarkedThisDevice"], true, "{result}");
}

#[tokio::test]
#[ignore = "gap: signed-devices-live-expiry-countdown"]
async fn signed_share_displays_a_minutes_seconds_expiry_countdown() {
    let result = devices().await;
    assert_eq!(result["staticTwoMinuteExpiry"], true, "{result}");
    assert_eq!(result["countdownVisible"], true, "{result}");
}

#[tokio::test]
async fn signed_share_cancels_then_confirms_revocation_against_the_current_runtime_roster() {
    let result = devices().await;
    assert_eq!(result["guestRetainedAfterCancel"], true, "{result}");
    assert_eq!(result["guestRevokedAfterConfirm"], true, "{result}");
}

async fn devices() -> &'static Value {
    static RESULT: OnceCell<Result<Value, tokio::task::JoinError>> = OnceCell::const_new();
    let result = RESULT
        .get_or_init(|| async { tokio::spawn(run_devices()).await })
        .await
        .as_ref()
        .expect("the shared signed Share fixture failed");
    println!("signed Share observations {result}");
    result
}

async fn run_devices() -> Value {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root().canonicalize().unwrap();
    let workspace = root.join("Devices Fixture");
    let host_data = root.join("d");
    let guest_data = root.join("guest/d");
    let guest_engines = root.join("guest/engines");
    for path in [&workspace, &host_data, &guest_data, &guest_engines] {
        prepare_private_directory(path).unwrap();
    }
    let (release_signer, _) = SigningKey::generate().unwrap();
    let release_key = root.join("release-key.spki");
    fs::write(&release_key, release_signer.public_key()).unwrap();
    let mut guest = DesktopDevice::open(DesktopDeviceConfig {
        data_root: guest_data,
        engine_root: guest_engines,
        release_key: *release_signer.public_key(),
        client_name: "private signed Share guest".into(),
        client_features: Vec::new(),
        idle_grace: Duration::from_secs(30),
        feed: None,
        bundled_engine: None,
    })
    .await
    .unwrap();
    let guest_key = format_direct_device_key(guest.workspaces().identity().public_key()).unwrap();
    guest.finish_exit().await.unwrap();
    drop(guest);

    let data = DataPaths::new(&host_data).unwrap();
    let paths = WorkspacePaths::new(&workspace, &data).unwrap();
    let engine =
        std::env::var_os("CATE_TEST_ENGINE").expect("inject a native compatible fixture engine");
    let mut engine = FixtureProcess::spawn(
        Command::new(engine)
            .env_clear()
            .current_dir(&workspace)
            .arg("serve")
            .arg(&workspace)
            .arg("--data-root")
            .arg(&data.root),
    )
    .unwrap();
    let ready = engine.read_json("").await.unwrap();
    assert_eq!(ready["runtime_id"], paths.runtime_id());

    let bundle = PathBuf::from(
        std::env::var_os("CATE_TEST_SIGNED_DESKTOP").expect("inject a private signed Cate .app"),
    )
    .canonicalize()
    .unwrap();
    successful(
        Command::new("/usr/bin/codesign")
            .args(["--verify", "--strict"])
            .arg(&bundle),
    );
    let helper = root.join("devices-page");
    successful(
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
                "/tests/e2e/native/devices_page.swift",
            ))
            .arg("-o")
            .arg(&helper),
    );

    let bind = UdpSocket::bind("127.0.0.1:0").unwrap();
    let address = bind.local_addr().unwrap();
    drop(bind);
    let output = Command::new(&helper)
        .arg(bundle.join("Contents/MacOS/cate-desktop"))
        .arg(&root)
        .arg(release_key)
        .arg(&workspace)
        .arg(address.to_string())
        .arg(guest_key)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "private Share fixture failed: {}\n{}\n{}",
        String::from_utf8_lossy(&output.stderr),
        fs::read_to_string(root.join("host/desktop.log")).unwrap_or_default(),
        fs::read_to_string(root.join("guest/desktop.log")).unwrap_or_default(),
    );
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        direct_network(&paths).await.mode,
        runtime_rpc::DirectNetworkMode::Off,
        "the signed narrowing action must reach the real runtime policy owner",
    );
    result
}

async fn direct_network(paths: &WorkspacePaths) -> runtime_rpc::DirectNetworkSnapshot {
    let mut observer = LocalReconnectSession::new(
        LocalDocumentSession::new(ClientId::new("share-network-observer").unwrap()),
        paths.socket(),
        ClientDeclaration {
            public_key: vec![111],
            name: "private Share network observer".into(),
            features: vec![],
        },
    );
    timeout(Duration::from_secs(6), async {
        while observer.session().core().state() != DocumentConnectionState::Live {
            observer.step().await.unwrap();
        }
        assert!(observer.request_direct_access(DirectAccessCommand::InspectNetwork));
        loop {
            observer.step().await.unwrap();
            if let Some(result) = observer.take_direct_access_reply() {
                let DirectAccessResponse::Network(snapshot) = result.unwrap() else {
                    panic!("the actual runtime did not return its network policy");
                };
                return snapshot;
            }
        }
    })
    .await
    .expect("the private runtime did not report its network policy")
}

fn successful(command: &mut Command) {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
