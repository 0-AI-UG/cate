use cate_foundation::{FileLockMode, JsonStore, PrivateFileLock};
use serde::{Deserialize, Serialize};
use std::{io, path::Path};

/// This device's General settings (legacy `warnBeforeQuit`, off by default).
#[derive(Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct GeneralPreferences {
    warn_before_quit: bool,
}

fn store(directory: &Path) -> io::Result<JsonStore<GeneralPreferences>> {
    JsonStore::new(&directory.join("general-settings.json"), 512, |_| true)
        .map_err(io::Error::other)
}

pub(super) fn warn_before_quit(directory: &Path) -> io::Result<bool> {
    Ok(store(directory)?
        .load_by_key(&Default::default())
        .map_err(io::Error::other)?
        .unwrap_or_default()
        .warn_before_quit)
}

pub(super) fn toggle_warn_before_quit(directory: &Path) -> io::Result<bool> {
    let _lock = PrivateFileLock::try_acquire(
        &directory.join("general-settings.lock"),
        FileLockMode::Exclusive,
    )?;
    let mut store = store(directory)?;
    let enabled = !store
        .load_by_key(&Default::default())
        .map_err(io::Error::other)?
        .unwrap_or_default()
        .warn_before_quit;
    store
        .save(&GeneralPreferences {
            warn_before_quit: enabled,
        })
        .map_err(io::Error::other)?;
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
}
