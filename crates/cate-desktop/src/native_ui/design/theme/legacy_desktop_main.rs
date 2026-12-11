use super::{AppearancePreferences, resolve};

#[test]
fn an_explicit_light_theme_stays_light_when_the_system_is_dark() {
    let preference = AppearancePreferences {
        active: "one-light".into(),
        ..AppearancePreferences::default()
    };
    let theme = resolve(&preference, true);

    assert_eq!(theme.id, "one-light");
    assert!(!theme.dark);
}

#[tokio::test]
async fn saving_and_reopening_device_appearance_projects_the_selected_light_chrome() {
    use super::{KitTheme, project};
    use cate_desktop::{DesktopDevice, DesktopDeviceConfig};
    use cate_foundation::{SigningKey, paths::DataPaths, prepare_private_directory};
    use cate_test_support::TestRun;
    use std::{fs, time::Duration};

    let fixture = TestRun::new().unwrap();
    let data_root = fixture.root().join("data");
    let engine_root = fixture.root().join("engines");
    prepare_private_directory(&engine_root).unwrap();
    let (release_signer, _) = SigningKey::generate().unwrap();
    let config = || DesktopDeviceConfig {
        data_root: data_root.clone(),
        engine_root: engine_root.clone(),
        release_key: *release_signer.public_key(),
        client_name: "Appearance settings fixture".into(),
        client_features: Vec::new(),
        idle_grace: Duration::from_secs(5),
        feed: None,
        bundled_engine: None,
    };
    let mut device = DesktopDevice::open(config()).await.unwrap();
    let before = device.workspaces().appearance_preferences().await.unwrap();
    assert_eq!(before.active, "graphite");
    let dark = resolve(&before, true);
    assert!(dark.dark);

    let selected = AppearancePreferences {
        active: "one-light".into(),
        ..before
    };
    device
        .workspaces()
        .save_appearance_preferences(selected.clone())
        .await
        .unwrap();
    let path = DataPaths::new(&data_root)
        .unwrap()
        .device
        .join("appearance-settings.json");
    let stored: AppearancePreferences = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(stored, selected);
    assert!(device.finish_exit().await.unwrap().is_empty());
    drop(device);

    let mut reopened = DesktopDevice::open(config()).await.unwrap();
    let restored = reopened
        .workspaces()
        .appearance_preferences()
        .await
        .unwrap();
    assert_eq!(restored, selected);
    let native = resolve(&restored, true);
    assert_eq!(native.id, "one-light");
    assert!(!native.dark);

    let mut kit = KitTheme::default();
    project(dark, &mut kit);
    let before_background = kit.colors.background;
    project(native, &mut kit);
    assert_ne!(kit.colors.background, before_background);
    assert_eq!(kit.colors.background, native.app.surface[0]);
    assert!(reopened.finish_exit().await.unwrap().is_empty());
}

#[test]
#[ignore = "gap: theme-native-boot-background"]
fn light_theme_boot_projects_the_exact_legacy_background() {
    use super::{KitTheme, project};

    let preference = AppearancePreferences {
        active: "light-subtle".into(),
        ..AppearancePreferences::default()
    };
    let theme = resolve(&preference, true);
    assert_eq!(theme.id, "light-subtle");
    assert!(!theme.dark);

    let mut kit = KitTheme::default();
    project(theme, &mut kit);
    let background = kit.colors.background.to_rgb();
    let rgb =
        [background.r, background.g, background.b].map(|channel| (channel * 255.0).round() as u8);
    let [r, g, b] = rgb;
    assert_eq!(format!("#{r:02x}{g:02x}{b:02x}"), "#f4f3f0");
}
