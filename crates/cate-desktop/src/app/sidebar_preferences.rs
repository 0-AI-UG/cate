use cate_foundation::{FileLockMode, JsonStore, PrivateFileLock};
use serde::{Deserialize, Serialize};
use std::{io, path::Path};

/// This device's sidebar settings (legacy client settings
/// `showSkillsInWorkspaceOverview` and `sidebarTintOpacity`, with their
/// legacy defaults).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SidebarPreferences {
    #[serde(rename = "showSkillsInWorkspaceOverview")]
    pub show_skills: bool,
    /// How opaque the sidebar background is.
    #[serde(rename = "sidebarTintOpacity")]
    pub tint_opacity: f32,
}

impl Default for SidebarPreferences {
    fn default() -> Self {
        Self {
            show_skills: true,
            tint_opacity: 1.0,
        }
    }
}

pub const SIDEBAR_TINT_OPACITIES: std::ops::RangeInclusive<f32> = 0.3..=1.0;

impl SidebarPreferences {
    pub fn valid(&self) -> bool {
        SIDEBAR_TINT_OPACITIES.contains(&self.tint_opacity)
    }
}

fn store(directory: &Path) -> io::Result<JsonStore<SidebarPreferences>> {
    JsonStore::new(
        &directory.join("sidebar-settings.json"),
        512,
        SidebarPreferences::valid,
    )
    .map_err(io::Error::other)
}

pub(super) fn load(directory: &Path) -> io::Result<SidebarPreferences> {
    Ok(store(directory)?
        .load_by_key(&Default::default())
        .map_err(io::Error::other)?
        .unwrap_or_default())
}

pub(super) fn save(directory: &Path, preferences: &SidebarPreferences) -> io::Result<()> {
    if !preferences.valid() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "sidebar settings are out of range",
        ));
    }
    let _lock = PrivateFileLock::try_acquire(
        &directory.join("sidebar-settings.lock"),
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
    fn sidebar_preferences_default_like_legacy_persist_privately_and_keep_corrupt_state() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root();
        assert_eq!(
            load(root).unwrap(),
            SidebarPreferences {
                show_skills: true,
                tint_opacity: 1.0,
            }
        );
        assert!(!root.join("sidebar-settings.json").exists());

        let chosen = SidebarPreferences {
            show_skills: false,
            tint_opacity: 0.65,
        };
        save(root, &chosen).unwrap();
        assert_eq!(load(root).unwrap(), chosen);
        let path = root.join("sidebar-settings.json");
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        for tint_opacity in [0.29, 1.01, f32::NAN, f32::INFINITY] {
            assert!(
                save(
                    root,
                    &SidebarPreferences {
                        tint_opacity,
                        ..chosen.clone()
                    }
                )
                .is_err()
            );
        }
        assert_eq!(load(root).unwrap(), chosen);
        let writer = PrivateFileLock::try_acquire(
            &root.join("sidebar-settings.lock"),
            FileLockMode::Exclusive,
        )
        .unwrap();
        assert!(save(root, &SidebarPreferences::default()).is_err());
        drop(writer);
        assert_eq!(load(root).unwrap(), chosen);

        // Legacy key names and bounds; a missing key keeps its legacy default.
        fs::write(&path, br#"{"sidebarTintOpacity":0.3}"#).unwrap();
        assert_eq!(
            load(root).unwrap(),
            SidebarPreferences {
                tint_opacity: 0.3,
                ..Default::default()
            }
        );
        fs::write(&path, br#"{"showSkillsInWorkspaceOverview":false}"#).unwrap();
        assert!(!load(root).unwrap().show_skills);
        fs::write(
            &path,
            br#"{"sidebarTintOpacity":0.2,"showSkillsInWorkspaceOverview":false}"#,
        )
        .unwrap();
        assert_eq!(
            load(root).unwrap(),
            SidebarPreferences {
                show_skills: false,
                ..Default::default()
            }
        );
        fs::write(&path, b"{bad").unwrap();
        assert!(load(root).is_err());
        assert!(save(root, &chosen).is_err());
        assert_eq!(fs::read(path).unwrap(), b"{bad");
    }
}
