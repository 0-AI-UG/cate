use cate_client::NotificationSettings;
use cate_foundation::{FileLockMode, JsonStore, PrivateFileLock};
use serde::{Deserialize, Serialize};
use std::{io, path::Path};

#[derive(Clone, Copy)]
pub enum NotificationPreferenceChange {
    Enabled(bool),
    OnlyWhenUnfocused(bool),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Preferences {
    #[serde(rename = "notificationsEnabled")]
    enabled: bool,
    #[serde(rename = "notifyOnlyWhenUnfocused")]
    only_when_unfocused: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        let defaults = NotificationSettings::default();
        Self {
            enabled: defaults.enabled,
            only_when_unfocused: defaults.only_when_unfocused,
        }
    }
}

fn store(directory: &Path) -> io::Result<JsonStore<Preferences>> {
    JsonStore::new(&directory.join("notification-settings.json"), 512, |_| true)
        .map_err(io::Error::other)
}

fn read(store: &mut JsonStore<Preferences>) -> io::Result<NotificationSettings> {
    Ok(store
        .load_by_key(&Default::default())
        .map_err(io::Error::other)?
        .map_or_else(NotificationSettings::default, |record| {
            NotificationSettings {
                enabled: record.enabled,
                only_when_unfocused: record.only_when_unfocused,
            }
        }))
}

pub(super) fn load(directory: &Path) -> io::Result<NotificationSettings> {
    read(&mut store(directory)?)
}

pub(super) fn change(
    directory: &Path,
    change: NotificationPreferenceChange,
) -> io::Result<NotificationSettings> {
    let _lock = PrivateFileLock::try_acquire(
        &directory.join("notification-settings.lock"),
        FileLockMode::Exclusive,
    )?;
    let mut store = store(directory)?;
    let mut settings = read(&mut store)?;
    match change {
        NotificationPreferenceChange::Enabled(enabled) => settings.enabled = enabled,
        NotificationPreferenceChange::OnlyWhenUnfocused(only) => {
            settings.only_when_unfocused = only
        }
    }
    store
        .save(&Preferences {
            enabled: settings.enabled,
            only_when_unfocused: settings.only_when_unfocused,
        })
        .map_err(io::Error::other)?;
    Ok(settings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;
    use std::{fs, os::unix::fs::PermissionsExt};

    #[test]
    fn notification_preferences_persist_each_choice_and_preserve_corrupt_state() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root();
        assert_eq!(load(root).unwrap(), NotificationSettings::default());
        change(root, NotificationPreferenceChange::Enabled(false)).unwrap();
        change(root, NotificationPreferenceChange::OnlyWhenUnfocused(false)).unwrap();
        assert_eq!(
            load(root).unwrap(),
            NotificationSettings {
                enabled: false,
                only_when_unfocused: false,
            }
        );
        let path = root.join("notification-settings.json");
        let stored: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            stored,
            serde_json::json!({"notificationsEnabled": false, "notifyOnlyWhenUnfocused": false})
        );
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        fs::write(&path, b"{bad").unwrap();
        assert!(change(root, NotificationPreferenceChange::Enabled(true)).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"{bad");
        // Catalog names only: a legacy-shaped file keeps its defaults.
        fs::write(&path, br#"{"enabled":false,"notificationsEnabled":false}"#).unwrap();
        assert_eq!(
            load(root).unwrap(),
            NotificationSettings {
                enabled: false,
                only_when_unfocused: true,
            }
        );
    }
}
