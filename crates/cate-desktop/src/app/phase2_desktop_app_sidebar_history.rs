use super::*;
use cate_foundation::SigningKey;
use cate_test_support::TestRun;
use std::num::NonZeroU64;

fn pair_direct(root: &std::path::Path, scope: [u8; 32]) -> DirectPairingPin {
    let directory = root.join("pairing");
    cate_foundation::prepare_private_directory(&directory).unwrap();
    let lease =
        PrivateFileLock::try_acquire(&directory.join("pairing.lock"), FileLockMode::Exclusive)
            .unwrap();
    let (runtime, _) = SigningKey::generate().unwrap();
    let (device, _) = SigningKey::generate().unwrap();
    let mut store = JsonStore::new(
        &directory.join("pairing.json"),
        4096,
        |_: &serde_json::Value| true,
    )
    .unwrap();
    assert!(store.load_strict().unwrap().is_none());
    store
        .save(&serde_json::json!({
            "format": 1,
            "workspace": scope,
            "runtime_key": runtime.public_key().as_slice(),
            "device_key": device.public_key().as_slice(),
            "direct": "127.0.0.1:1234"
        }))
        .unwrap();
    drop(lease);
    DirectPairingPin::capture(&directory).unwrap()
}

#[tokio::test]
async fn the_sidebar_reorders_paired_and_local_workspaces_in_one_durable_list() {
    let fixture = TestRun::new().unwrap();
    let alpha = DesktopWorkspace::Local(fixture.root().join("alpha"));
    let beta = DesktopWorkspace::Local(fixture.root().join("beta"));
    let paired = DesktopWorkspace::Direct {
        scope: [27; 32],
        workspace: None,
    };
    let history = DeviceWorkspaceHistory::new(fixture.root().to_owned());
    assert!(history.remember_open(alpha.clone()).await.unwrap());
    assert!(history.remember_open(beta.clone()).await.unwrap());
    let pin = pair_direct(fixture.root(), [27; 32]);
    assert!(
        history
            .remember_direct([27; 32], None, pin, true)
            .await
            .unwrap()
    );
    assert_eq!(
        history.list().await.unwrap().sidebar,
        [alpha.clone(), beta.clone(), paired.clone()]
    );

    let front = [paired.clone(), alpha.clone(), beta.clone()];
    assert!(history.reorder(&front).await.unwrap());
    assert!(!history.reorder(&front).await.unwrap());
    let end = [alpha.clone(), beta.clone(), paired.clone()];
    assert!(history.reorder(&end).await.unwrap());

    let reopened = DeviceWorkspaceHistory::new(fixture.root().to_owned());
    assert_eq!(reopened.list().await.unwrap().sidebar, end);
    let mut navigation = reopened.navigation().await.unwrap();
    let window = NonZeroU64::MIN;
    navigation.open_window(window, Some(&alpha)).unwrap();
    assert_eq!(navigation.active_workspace(window), Some(&alpha));
    assert!(reopened.close(&alpha).await.unwrap());
    assert!(reopened.close(&beta).await.unwrap());
    navigation.step().await.unwrap();
    assert_eq!(navigation.active_workspace(window), Some(&paired));
    assert_eq!(reopened.list().await.unwrap().sidebar, [paired]);
}
