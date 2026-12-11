use cate_foundation::{FileLockMode, JsonStore, PrivateFileLock};
use serde::{Deserialize, Serialize};
use std::{io, path::Path};

/// This device's theme choice (legacy client settings `activeThemeId`,
/// `systemDarkThemeId` and `systemLightThemeId`). `active` is `"system"` to
/// follow the OS appearance. Ids are opaque here; the desktop UI resolves
/// unknown ids to its defaults. `ui_scale` (legacy `uiScale`) zooms the
/// whole interface, from 0.8 to 1.5. `custom_themes` (legacy
/// `customThemes`) holds imported theme files as JSON objects with distinct
/// ids; the desktop UI parses them and skips any it cannot read.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppearancePreferences {
    #[serde(rename = "activeThemeId")]
    pub active: String,
    #[serde(rename = "systemDarkThemeId")]
    pub system_dark: String,
    #[serde(rename = "systemLightThemeId")]
    pub system_light: String,
    #[serde(rename = "uiScale")]
    pub ui_scale: f64,
    #[serde(
        rename = "customThemes",
        default,
        skip_serializing_if = "Vec::is_empty"
    )]
    pub custom_themes: Vec<serde_json::Value>,
}

impl Default for AppearancePreferences {
    fn default() -> Self {
        Self {
            active: "graphite".into(),
            system_dark: "graphite".into(),
            system_light: "light-subtle".into(),
            ui_scale: 1.0,
            custom_themes: Vec::new(),
        }
    }
}

const MAX_ID: usize = 64;
const MAX_CUSTOM_THEMES: usize = 64;

/// Each custom theme is an object with a short id that no other custom
/// theme or the `system` choice uses.
fn valid_custom_themes(themes: &[serde_json::Value]) -> bool {
    let mut ids = std::collections::BTreeSet::new();
    themes.len() <= MAX_CUSTOM_THEMES
        && themes.iter().all(|theme| {
            theme["id"]
                .as_str()
                .is_some_and(|id| !id.is_empty() && id.len() <= MAX_ID && id != "system")
                && ids.insert(theme["id"].as_str())
        })
}

fn valid(preferences: &AppearancePreferences) -> bool {
    [
        &preferences.active,
        &preferences.system_dark,
        &preferences.system_light,
    ]
    .iter()
    .all(|id| !id.is_empty() && id.len() <= MAX_ID)
        && cate_model::settings::SettingsTable::device()
            .validate("uiScale", &serde_json::json!(preferences.ui_scale))
        && valid_custom_themes(&preferences.custom_themes)
}

fn store(directory: &Path) -> io::Result<JsonStore<AppearancePreferences>> {
    JsonStore::new(
        &directory.join("appearance-settings.json"),
        2 * 1024 * 1024,
        valid,
    )
    .map_err(io::Error::other)
}

pub(super) fn load(directory: &Path) -> io::Result<AppearancePreferences> {
    Ok(store(directory)?
        .load_by_key(&Default::default())
        .map_err(io::Error::other)?
        .unwrap_or_default())
}

pub(super) fn save(directory: &Path, preferences: &AppearancePreferences) -> io::Result<()> {
    if !valid(preferences) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "theme ids must be short, non-empty and distinct and the scale 0.8 to 1.5",
        ));
    }
    let _lock = PrivateFileLock::try_acquire(
        &directory.join("appearance-settings.lock"),
        FileLockMode::Exclusive,
    )?;
    let mut store = store(directory)?;
    // Saving requires a read; a corrupt file stays untouched.
    store
        .load_by_key(&Default::default())
        .map_err(io::Error::other)?;
    store.save(preferences).map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;
    use std::{fs, os::unix::fs::PermissionsExt};

    #[test]
    fn appearance_preferences_persist_privately_and_preserve_corrupt_state() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root();
        assert_eq!(load(root).unwrap(), AppearancePreferences::default());
        let chosen = AppearancePreferences {
            active: "nord".into(),
            ..AppearancePreferences::default()
        };
        save(root, &chosen).unwrap();
        assert_eq!(load(root).unwrap(), chosen);
        let path = root.join("appearance-settings.json");
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        assert!(
            save(
                root,
                &AppearancePreferences {
                    active: String::new(),
                    ..chosen.clone()
                }
            )
            .is_err()
        );
        assert_eq!(load(root).unwrap(), chosen);
        fs::write(&path, b"{bad").unwrap();
        assert!(load(root).is_err());
        assert_eq!(fs::read(path).unwrap(), b"{bad");
    }

    #[test]
    fn ui_scale_persists_by_its_catalog_name_and_recovers_per_key() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root();
        let scaled = AppearancePreferences {
            ui_scale: 1.25,
            ..AppearancePreferences::default()
        };
        save(root, &scaled).unwrap();
        let path = root.join("appearance-settings.json");
        let stored: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(stored["uiScale"], serde_json::json!(1.25));
        assert_eq!(load(root).unwrap(), scaled);
        for invalid in [0.5, 2.0, f64::NAN] {
            assert!(
                save(
                    root,
                    &AppearancePreferences {
                        ui_scale: invalid,
                        ..scaled.clone()
                    }
                )
                .is_err()
            );
        }
        // A hand-edited out-of-range scale takes its default beside a valid theme.
        fs::write(&path, br#"{"activeThemeId":"nord","uiScale":9}"#).unwrap();
        let loaded = load(root).unwrap();
        assert_eq!(loaded.active, "nord");
        assert_eq!(loaded.ui_scale, 1.0);
    }

    #[test]
    fn imported_custom_themes_persist_and_a_malformed_list_keeps_the_rest() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root();
        let theme = serde_json::json!({"id": "mine", "name": "Mine", "version": 1});
        let chosen = AppearancePreferences {
            active: "mine".into(),
            custom_themes: vec![theme.clone()],
            ..AppearancePreferences::default()
        };
        save(root, &chosen).unwrap();
        let path = root.join("appearance-settings.json");
        let stored: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(stored["customThemes"][0], theme);
        assert_eq!(load(root).unwrap(), chosen);
        for invalid in [
            vec![theme.clone(), theme.clone()],
            vec![serde_json::json!({"id": "system"})],
            vec![serde_json::json!({"name": "no id"})],
        ] {
            let rejected = AppearancePreferences {
                custom_themes: invalid,
                ..chosen.clone()
            };
            assert!(save(root, &rejected).is_err());
        }
        // A hand-edited duplicate list is dropped beside the valid choice.
        fs::write(
            &path,
            br#"{"activeThemeId":"nord","customThemes":[{"id":"a"},{"id":"a"}]}"#,
        )
        .unwrap();
        let loaded = load(root).unwrap();
        assert_eq!(loaded.active, "nord");
        assert!(loaded.custom_themes.is_empty());
    }
}
