#![cfg(unix)]

use cate_desktop::{DesktopDevice, DesktopDeviceConfig};
use cate_foundation::{SigningKey, paths::DataPaths, prepare_private_directory};
use cate_test_support::TestRun;
use std::{fs, path::Path, time::Duration};

async fn open_device(root: &Path) -> (DesktopDevice, DataPaths) {
    let data = DataPaths::new(&root.join("data")).unwrap();
    let engines = root.join("engines");
    prepare_private_directory(&engines).unwrap();
    let (signer, _) = SigningKey::generate().unwrap();
    let device = DesktopDevice::open(DesktopDeviceConfig {
        data_root: data.root.clone(),
        engine_root: engines,
        release_key: *signer.public_key(),
        client_name: "legacy settings fixture".into(),
        client_features: Vec::new(),
        idle_grace: Duration::from_secs(1),
        feed: None,
        bundled_engine: None,
    })
    .await
    .unwrap();
    (device, data)
}

#[tokio::test]
async fn saving_the_sidebar_skills_switch_updates_the_installed_device_store() {
    let fixture = TestRun::new().unwrap();
    let (mut device, paths) = open_device(fixture.root()).await;
    let settings = device.workspaces();
    let mut preferences = settings.sidebar_preferences().await.unwrap();
    assert!(preferences.show_skills);
    preferences.show_skills = false;
    settings
        .save_sidebar_preferences(preferences.clone())
        .await
        .unwrap();
    assert_eq!(settings.sidebar_preferences().await.unwrap(), preferences);
    let persisted: serde_json::Value =
        serde_json::from_slice(&fs::read(paths.device.join("sidebar-settings.json")).unwrap())
            .unwrap();
    assert_eq!(persisted["showSkillsInWorkspaceOverview"], false);
    assert!(device.finish_exit().await.unwrap().is_empty());
}

#[tokio::test]
async fn an_existing_desktop_device_reads_canvas_settings_changed_from_outside() {
    let fixture = TestRun::new().unwrap();
    let (mut device, paths) = open_device(fixture.root()).await;
    let settings = device.workspaces();
    assert!(!settings.canvas_snapping().await.unwrap());
    assert!(settings.canvas_placement_picker().await.unwrap());
    let mut outside = cate_foundation::JsonStore::new(
        &paths.device.join("canvas-settings.json"),
        512,
        |_: &serde_json::Value| true,
    )
    .unwrap();
    assert_eq!(outside.load_strict().unwrap(), None);
    outside
        .save(&serde_json::json!({"snapToGrid": true}))
        .unwrap();
    assert!(settings.canvas_snapping().await.unwrap());
    assert!(settings.canvas_placement_picker().await.unwrap());
    assert!(device.finish_exit().await.unwrap().is_empty());
}

#[tokio::test]
#[ignore = "gap: legacy-device-ui-state-per-key-normalization"]
async fn hand_edited_ui_state_keeps_usable_fields_and_can_be_saved_again() {
    let fixture = TestRun::new().unwrap();
    let (mut device, paths) = open_device(fixture.root()).await;
    let settings = device.workspaces();
    let mut outside = cate_foundation::JsonStore::new(
        &paths.device.join("ui-state.json"),
        4096,
        |_: &serde_json::Value| true,
    )
    .unwrap();
    assert_eq!(outside.load_strict().unwrap(), None);
    outside
        .save(&serde_json::json!({
            "onboardingCompleted": "yes",
            "whatsNewSeenVersion": "2.0.5"
        }))
        .unwrap();
    let mut state = settings
        .ui_state()
        .await
        .expect("an invalid tour flag must not discard the usable previously seen version");
    assert!(!state.onboarding_completed);
    assert_eq!(state.whats_new_seen_version, "2.0.5");

    state.onboarding_completed = true;
    settings.save_ui_state(state.clone()).await.unwrap();
    assert_eq!(settings.ui_state().await.unwrap(), state);
    assert!(device.finish_exit().await.unwrap().is_empty());
}
