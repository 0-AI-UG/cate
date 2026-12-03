use cate_foundation::{FileLockMode, JsonStore, PrivateFileLock};
use serde::{Deserialize, Serialize};
use std::{io, path::Path};

/// How this device shows diffs in every Review panel (legacy client
/// settings `reviewSplitDiff`, `reviewWordDiff`, `reviewWrapLines`, with
/// their legacy defaults: unified, word differences on, no wrapping).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ReviewPreferences {
    #[serde(rename = "reviewSplitDiff")]
    pub split: bool,
    #[serde(rename = "reviewWordDiff")]
    pub word_diff: bool,
    #[serde(rename = "reviewWrapLines")]
    pub wrap: bool,
}

impl Default for ReviewPreferences {
    fn default() -> Self {
        Self {
            split: false,
            word_diff: true,
            wrap: false,
        }
    }
}

fn store(directory: &Path) -> io::Result<JsonStore<ReviewPreferences>> {
    JsonStore::new(&directory.join("review-settings.json"), 512, |_| true).map_err(io::Error::other)
}

pub(super) fn load(directory: &Path) -> io::Result<ReviewPreferences> {
    Ok(store(directory)?
        .load_by_key(&Default::default())
        .map_err(io::Error::other)?
        .unwrap_or_default())
}

pub(super) fn save(directory: &Path, preferences: ReviewPreferences) -> io::Result<()> {
    let _lock = PrivateFileLock::try_acquire(
        &directory.join("review-settings.lock"),
        FileLockMode::Exclusive,
    )?;
    let mut store = store(directory)?;
    // Saving requires a read; a corrupt file stays untouched.
    store
        .load_by_key(&Default::default())
        .map_err(io::Error::other)?;
    store.save(&preferences).map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;
    use std::{fs, os::unix::fs::PermissionsExt};

    #[test]
    fn review_preferences_default_like_legacy_persist_privately_and_keep_corrupt_state() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root();
        assert_eq!(load(root).unwrap(), ReviewPreferences::default());
        assert!(!root.join("review-settings.json").exists());

        let changed = ReviewPreferences {
            split: true,
            word_diff: false,
            wrap: true,
        };
        save(root, changed).unwrap();
        assert_eq!(load(root).unwrap(), changed);
        let path = root.join("review-settings.json");
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        // Legacy key names; a missing key keeps its legacy default.
        fs::write(&path, br#"{"reviewWrapLines":true}"#).unwrap();
        assert_eq!(
            load(root).unwrap(),
            ReviewPreferences {
                wrap: true,
                ..Default::default()
            }
        );

        let writer = PrivateFileLock::try_acquire(
            &root.join("review-settings.lock"),
            FileLockMode::Exclusive,
        )
        .unwrap();
        assert!(save(root, changed).is_err());
        drop(writer);

        fs::write(
            &path,
            b"{\"reviewSplitDiff\":\"yes\",\"reviewWrapLines\":true}",
        )
        .unwrap();
        assert_eq!(
            load(root).unwrap(),
            ReviewPreferences {
                wrap: true,
                ..Default::default()
            }
        );
        let corrupt = b"{\"reviewSplitDiff\":";
        fs::write(&path, corrupt).unwrap();
        assert!(load(root).is_err());
        assert!(save(root, changed).is_err());
        assert_eq!(fs::read(path).unwrap(), corrupt);
    }
}
