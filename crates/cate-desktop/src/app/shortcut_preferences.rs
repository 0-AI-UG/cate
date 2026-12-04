use cate_foundation::{FileLockMode, JsonStore, PrivateFileLock};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, io, path::Path};

/// One stored chord (legacy `StoredShortcut`): the key as legacy names it
/// (`"k"`, `"→"`, `"\t"`), and its modifiers. An empty key disables the
/// action.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoredShortcut {
    pub key: String,
    pub command: bool,
    pub shift: bool,
    pub option: bool,
    pub control: bool,
}

/// This device's shortcut overrides by legacy action id (client setting
/// `customShortcuts`). Only differences from the defaults are stored;
/// unknown action ids are kept, so a newer or older Cate's overrides
/// survive.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShortcutPreferences {
    #[serde(rename = "customShortcuts", default)]
    pub custom: BTreeMap<String, StoredShortcut>,
}

const MAX_OVERRIDES: usize = 512;

fn valid(preferences: &ShortcutPreferences) -> bool {
    preferences.custom.len() <= MAX_OVERRIDES
        && serde_json::to_value(&preferences.custom).is_ok_and(|value| {
            cate_model::settings::SettingsTable::device().validate("customShortcuts", &value)
        })
        && preferences
            .custom
            .iter()
            .all(|(id, shortcut)| !id.is_empty() && id.len() <= 128 && shortcut.key.len() <= 32)
}

fn store(directory: &Path) -> io::Result<JsonStore<ShortcutPreferences>> {
    JsonStore::new(&directory.join("shortcut-settings.json"), 256 * 1024, valid)
        .map_err(io::Error::other)
}

pub(super) fn load(directory: &Path) -> io::Result<ShortcutPreferences> {
    Ok(store(directory)?
        .load_by_key(&Default::default())
        .map_err(io::Error::other)?
        .unwrap_or_default())
}

pub(super) fn save(directory: &Path, preferences: &ShortcutPreferences) -> io::Result<()> {
    if !valid(preferences) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "shortcut overrides need short action ids and keys",
        ));
    }
    let _lock = PrivateFileLock::try_acquire(
        &directory.join("shortcut-settings.lock"),
        FileLockMode::Exclusive,
    )?;
    let mut store = store(directory)?;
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

    fn chord(key: &str, command: bool) -> StoredShortcut {
        StoredShortcut {
            key: key.into(),
            command,
            ..StoredShortcut::default()
        }
    }

    #[test]
    fn a_malformed_hand_edited_override_leaves_the_device_defaults_in_effect() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let path = fixture.root().join("shortcut-settings.json");
        let edited = br#"{"customShortcuts":{"toggleTool":{"key":42,"command":"yes"}}}"#;
        fs::write(&path, edited).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();

        assert_eq!(
            load(fixture.root()).unwrap(),
            ShortcutPreferences::default()
        );
        assert_eq!(fs::read(path).unwrap(), edited);
    }

    #[test]
    fn overrides_persist_privately_by_legacy_name_and_keep_unknown_actions() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root();
        assert_eq!(load(root).unwrap(), ShortcutPreferences::default());
        let preferences = ShortcutPreferences {
            custom: [
                ("commandPalette".to_owned(), chord("j", true)),
                ("gone".to_owned(), chord("q", true)),
                ("toggleSidebar".to_owned(), chord("", false)),
            ]
            .into(),
        };
        save(root, &preferences).unwrap();
        assert_eq!(load(root).unwrap(), preferences);
        let path = root.join("shortcut-settings.json");
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        let stored: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            stored["customShortcuts"]["commandPalette"],
            serde_json::json!({"key": "j", "command": true, "shift": false, "option": false, "control": false})
        );
        assert_eq!(stored["customShortcuts"]["toggleSidebar"]["key"], "");
        fs::write(&path, b"{bad").unwrap();
        assert!(load(root).is_err());
        assert_eq!(fs::read(path).unwrap(), b"{bad");
    }
}
