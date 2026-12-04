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

#[tokio::test]
async fn desktop_ui_state_saves_an_edit_and_rereads_an_independent_write() {
    let fixture = TestRun::new().unwrap();
    let (mut device, paths) = open_device(fixture.root()).await;
    let settings = device.workspaces();
    let mut outside = cate_foundation::JsonStore::new(
        &paths.device.join("ui-state.json"),
        4096,
        |_: &serde_json::Value| true,
    )
    .unwrap();
    assert!(outside.load_strict().unwrap().is_none());
    outside
        .save(&serde_json::json!({"onboardingCompleted": true}))
        .unwrap();
    let mut state = settings.ui_state().await.unwrap();
    assert!(state.onboarding_completed);
    assert_eq!(state.sidebar_width, None);

    state.sidebar_width = Some(312.0);
    settings.save_ui_state(state.clone()).await.unwrap();
    let mut persisted = outside.load_strict().unwrap().unwrap();
    assert_eq!(persisted["sidebarWidth"], 312.0);
    assert_eq!(persisted["onboardingCompleted"], true);

    persisted["onboardingCompleted"] = serde_json::Value::Bool(false);
    outside.save(&persisted).unwrap();
    state.onboarding_completed = false;
    assert_eq!(settings.ui_state().await.unwrap(), state);
    assert!(device.finish_exit().await.unwrap().is_empty());
}

#[tokio::test]
async fn recent_picker_history_keeps_the_ssh_target_and_forgets_only_the_selected_closed_row() {
    use cate_desktop::DesktopWorkspace;
    use cate_transport::machine::MachineTarget;
    use std::os::unix::ffi::OsStrExt;

    let fixture = TestRun::new().unwrap();
    let (mut device, paths) = open_device(fixture.root()).await;
    let local_path = fixture.root().join("Older");
    fs::create_dir(&local_path).unwrap();
    let local = DesktopWorkspace::Local(local_path.clone());
    let target = "ssh studio".parse().unwrap();
    let remote = DesktopWorkspace::Remote {
        target: MachineTarget::Ssh(target),
        folder: "/Recent".into(),
    };
    let encoded_local = serde_json::json!(local_path.as_os_str().as_bytes());
    let mut store = cate_foundation::JsonStore::new(
        &paths.device.join("local-workspace-history.json"),
        4096,
        |_: &serde_json::Value| true,
    )
    .unwrap();
    assert!(store.load_strict().unwrap().is_none());
    store
        .save(&serde_json::json!({
            "format": 2,
            "history": {
                "recent": [
                    {"target": {"kind": "ssh", "command": "ssh studio"}, "folder": "/Recent"},
                    encoded_local
                ],
                "sidebar": [encoded_local]
            }
        }))
        .unwrap();

    let workspaces = device.workspaces();
    let history = workspaces.history();
    let initial = history.list().await.unwrap();
    assert_eq!(initial.recent, [remote.clone(), local.clone()]);
    assert_eq!(initial.sidebar, [local.clone()]);
    assert!(history.restore(&remote).await.unwrap());
    let restored = history.list().await.unwrap();
    assert_eq!(restored.recent, initial.recent);
    assert_eq!(restored.sidebar, [local.clone(), remote.clone()]);

    assert!(!history.forget_closed(&remote).await.unwrap());
    assert_eq!(history.list().await.unwrap(), restored);
    assert!(history.close(&remote).await.unwrap());
    assert!(history.forget_closed(&remote).await.unwrap());
    let removed = history.list().await.unwrap();
    assert_eq!(removed.recent, [local.clone()]);
    assert_eq!(removed.sidebar, [local]);
    assert!(!history.restore(&remote).await.unwrap());
    assert!(device.finish_exit().await.unwrap().is_empty());

    let (mut reopened, _) = open_device(fixture.root()).await;
    assert_eq!(
        reopened.workspaces().history().list().await.unwrap(),
        removed
    );
    assert!(reopened.finish_exit().await.unwrap().is_empty());
}

#[tokio::test]
#[ignore = "gap: native-canvas-wallpaper-preference"]
async fn a_selected_bundled_wallpaper_survives_other_canvas_settings_and_reopen() {
    use serde_json::{Value, json};

    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let (mut device, paths) = open_device(fixture.root()).await;
    let path = paths.device.join("canvas-settings.json");
    assert!(
        open_device_canvas_preferences(&path)
            .load_strict()
            .unwrap()
            .is_none()
    );

    let choices = ["builtin:lighthouse", "builtin:snowy-pass", ""];
    let mut observed = Vec::new();
    for choice in choices {
        let mut stored = open_device_canvas_preferences(&path);
        stored.load_strict().unwrap();
        stored
            .save(&json!({
                "canvasBackgroundImagePath": choice,
                "canvasBackgroundImageOpacity": 0.6,
                "snapToGrid": false,
                "placementPicker": true,
            }))
            .unwrap();
        let settings = device.workspaces();
        assert!(settings.toggle_canvas_snapping().await.unwrap());
        assert!(!settings.toggle_canvas_placement_picker().await.unwrap());

        let reopened: Value = open_device_canvas_preferences(&path)
            .load_strict()
            .unwrap()
            .unwrap();
        assert_eq!(reopened["snapToGrid"], true);
        assert_eq!(reopened["placementPicker"], false);
        observed.push((
            reopened.get("canvasBackgroundImagePath").cloned(),
            reopened.get("canvasBackgroundImageOpacity").cloned(),
        ));
    }
    assert!(device.finish_exit().await.unwrap().is_empty());
    let (mut reopened_device, _) = open_device(fixture.root()).await;
    assert!(
        reopened_device
            .workspaces()
            .canvas_snapping()
            .await
            .unwrap()
    );
    assert!(
        !reopened_device
            .workspaces()
            .canvas_placement_picker()
            .await
            .unwrap()
    );
    assert!(reopened_device.finish_exit().await.unwrap().is_empty());

    assert_eq!(
        observed,
        choices.map(|choice| (Some(json!(choice)), Some(json!(0.6)))),
        "updating actual desktop Canvas preferences must preserve the selected bundled wallpaper and clear choice"
    );
}

fn open_device_canvas_preferences(path: &Path) -> cate_foundation::JsonStore<serde_json::Value> {
    cate_foundation::JsonStore::new(path, 512, |_| true).unwrap()
}
