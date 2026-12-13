use cate_foundation::{FileLockMode, JsonStore, PrivateFileLock};
use serde::{Deserialize, Serialize};
use std::{io, path::Path};

/// This device's General and Updates settings (legacy `warnBeforeQuit` and
/// `betaUpdatesEnabled`, both off by default).
#[derive(Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
struct GeneralPreferences {
    warn_before_quit: bool,
    beta_updates_enabled: bool,
}

fn store(directory: &Path) -> io::Result<JsonStore<GeneralPreferences>> {
    JsonStore::new(&directory.join("general-settings.json"), 512, |_| true)
        .map_err(io::Error::other)
}

fn load(directory: &Path) -> io::Result<GeneralPreferences> {
    Ok(store(directory)?
        .load_by_key(&Default::default())
        .map_err(io::Error::other)?
        .unwrap_or_default())
}

pub(super) fn warn_before_quit(directory: &Path) -> io::Result<bool> {
    Ok(load(directory)?.warn_before_quit)
}

pub(super) fn beta_updates(directory: &Path) -> io::Result<bool> {
    Ok(load(directory)?.beta_updates_enabled)
}

pub(super) fn toggle_warn_before_quit(directory: &Path) -> io::Result<bool> {
    toggle(directory, |preferences| &mut preferences.warn_before_quit)
}

pub(super) fn toggle_beta_updates(directory: &Path) -> io::Result<bool> {
    toggle(directory, |preferences| {
        &mut preferences.beta_updates_enabled
    })
}

/// Flips one preference under the settings lock, keeping the others.
fn toggle(
    directory: &Path,
    field: impl FnOnce(&mut GeneralPreferences) -> &mut bool,
) -> io::Result<bool> {
    let _lock = PrivateFileLock::try_acquire(
        &directory.join("general-settings.lock"),
        FileLockMode::Exclusive,
    )?;
    let mut store = store(directory)?;
    let mut preferences = store
        .load_by_key(&Default::default())
        .map_err(io::Error::other)?
        .unwrap_or_default();
    let value = field(&mut preferences);
    *value = !*value;
    let enabled = *value;
    store.save(&preferences).map_err(io::Error::other)?;
    Ok(enabled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;
    use std::{fs, os::unix::fs::PermissionsExt};

    #[test]
    fn quit_warning_is_private_durable_and_preserves_malformed_settings() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root();
        assert!(!warn_before_quit(root).unwrap());
        assert!(!root.join("general-settings.json").exists());
        assert!(toggle_warn_before_quit(root).unwrap());
        assert!(warn_before_quit(root).unwrap());
        let path = root.join("general-settings.json");
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        let writer = PrivateFileLock::try_acquire(
            &root.join("general-settings.lock"),
            FileLockMode::Exclusive,
        )
        .unwrap();
        assert!(toggle_warn_before_quit(root).is_err());
        assert!(warn_before_quit(root).unwrap());
        drop(writer);
        assert!(!toggle_warn_before_quit(root).unwrap());
        assert!(!warn_before_quit(root).unwrap());

        fs::write(&path, b"{\"warnBeforeQuit\":\"unexpected\",\"junk\":1}").unwrap();
        assert!(!warn_before_quit(root).unwrap());
        assert!(toggle_warn_before_quit(root).unwrap());
        let corrupt = b"{\"warnBeforeQuit\":";
        fs::write(&path, corrupt).unwrap();
        assert!(warn_before_quit(root).is_err());
        assert!(toggle_warn_before_quit(root).is_err());
        assert_eq!(fs::read(path).unwrap(), corrupt);
    }

    #[test]
    fn beta_updates_and_the_quit_warning_keep_each_other() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root();
        // A file from before the beta setting.
        fs::write(
            root.join("general-settings.json"),
            b"{\"warnBeforeQuit\":true}",
        )
        .unwrap();
        assert!(!beta_updates(root).unwrap());
        assert!(toggle_beta_updates(root).unwrap());
        assert!(warn_before_quit(root).unwrap());
        assert!(!toggle_warn_before_quit(root).unwrap());
        assert!(beta_updates(root).unwrap());
        assert!(!toggle_beta_updates(root).unwrap());
    }
}
