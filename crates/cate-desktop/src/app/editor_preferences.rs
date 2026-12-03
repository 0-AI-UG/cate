use cate_foundation::{FileLockMode, JsonStore, PrivateFileLock};
use serde::{Deserialize, Serialize};
use std::{io, path::Path};

/// This device's editor settings (legacy client settings `editorFontSize`
/// and `editorFontFamily`, with their legacy defaults).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EditorPreferences {
    #[serde(rename = "editorFontSize")]
    pub font_size: u8,
    /// Empty uses the default monospace font.
    #[serde(rename = "editorFontFamily")]
    pub font_family: String,
}

impl Default for EditorPreferences {
    fn default() -> Self {
        Self {
            font_size: 12,
            font_family: String::new(),
        }
    }
}

pub const EDITOR_FONT_SIZES: std::ops::RangeInclusive<u8> = 8..=32;
const MAX_TEXT: usize = 1024;

impl EditorPreferences {
    pub fn valid(&self) -> bool {
        EDITOR_FONT_SIZES.contains(&self.font_size)
            && self.font_family.len() <= MAX_TEXT
            && !self.font_family.contains(|c: char| c.is_control())
    }
}

fn store(directory: &Path) -> io::Result<JsonStore<EditorPreferences>> {
    JsonStore::new(
        &directory.join("editor-settings.json"),
        2048,
        EditorPreferences::valid,
    )
    .map_err(io::Error::other)
}

pub(super) fn load(directory: &Path) -> io::Result<EditorPreferences> {
    Ok(store(directory)?
        .load_by_key(&Default::default())
        .map_err(io::Error::other)?
        .unwrap_or_default())
}

pub(super) fn save(directory: &Path, preferences: &EditorPreferences) -> io::Result<()> {
    if !preferences.valid() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "editor settings are out of range",
        ));
    }
    let _lock = PrivateFileLock::try_acquire(
        &directory.join("editor-settings.lock"),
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
    fn legacy_editor_preferences_overlay_device_defaults_and_persist_only_valid_edits() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root();
        let path = root.join("editor-settings.json");
        assert_eq!(load(root).unwrap().font_size, 12);

        fs::write(&path, br#"{"editorFontFamily":"Menlo"}"#).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let loaded = load(root).unwrap();
        assert_eq!(loaded.font_size, 12);
        assert_eq!(loaded.font_family, "Menlo");

        let edited = EditorPreferences {
            font_size: 14,
            ..loaded
        };
        save(root, &edited).unwrap();
        let expected = serde_json::json!({"editorFontSize":14,"editorFontFamily":"Menlo"});
        let persisted = fs::read(&path).unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&persisted).unwrap(),
            expected
        );
        assert!(
            save(
                root,
                &EditorPreferences {
                    font_size: 100,
                    ..edited.clone()
                }
            )
            .is_err()
        );
        assert_eq!(load(root).unwrap(), edited);
        assert_eq!(fs::read(path).unwrap(), persisted);
    }

    #[test]
    fn legacy_device_preference_schema_rejects_workspace_keys_and_duplicates() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root();
        let path = root.join("editor-settings.json");
        fs::write(&path, br#"{"editorFontSize":14}"#).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(load(root).unwrap().font_size, 14);

        // A workspace key is ignored beside the valid device key.
        let mixed = br#"{"editorFontSize":14,"alwaysAvailable":true}"#;
        fs::write(&path, mixed).unwrap();
        assert_eq!(load(root).unwrap().font_size, 14);
        assert_eq!(fs::read(&path).unwrap(), mixed);
        let duplicate = br#"{"editorFontSize":14,"editorFontSize":16}"#;
        fs::write(&path, duplicate).unwrap();
        assert!(load(root).is_err());
        assert_eq!(fs::read(&path).unwrap(), duplicate);
    }

    #[test]
    fn editor_preferences_default_like_legacy_persist_privately_and_keep_corrupt_state() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root();
        assert_eq!(load(root).unwrap(), EditorPreferences::default());
        assert_eq!(load(root).unwrap().font_size, 12);
        assert!(!root.join("editor-settings.json").exists());

        let chosen = EditorPreferences {
            font_size: 16,
            font_family: "JetBrains Mono".into(),
        };
        save(root, &chosen).unwrap();
        assert_eq!(load(root).unwrap(), chosen);
        let path = root.join("editor-settings.json");
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        for invalid in [
            EditorPreferences {
                font_size: 7,
                ..chosen.clone()
            },
            EditorPreferences {
                font_size: 33,
                ..chosen.clone()
            },
            EditorPreferences {
                font_family: "Mono\nInjected".into(),
                ..chosen.clone()
            },
        ] {
            assert!(save(root, &invalid).is_err());
        }
        assert_eq!(load(root).unwrap(), chosen);
        // Legacy key names; a missing key keeps its legacy default.
        fs::write(&path, br#"{"editorFontFamily":"Menlo"}"#).unwrap();
        assert_eq!(
            load(root).unwrap(),
            EditorPreferences {
                font_family: "Menlo".into(),
                ..Default::default()
            }
        );
        fs::write(
            &path,
            br#"{"editorFontSize":40,"editorFontFamily":"Menlo"}"#,
        )
        .unwrap();
        assert_eq!(
            load(root).unwrap(),
            EditorPreferences {
                font_family: "Menlo".into(),
                ..Default::default()
            }
        );
        fs::write(&path, b"{bad").unwrap();
        assert!(load(root).is_err());
        assert!(save(root, &chosen).is_err());
        assert_eq!(fs::read(path).unwrap(), b"{bad");
    }
}
