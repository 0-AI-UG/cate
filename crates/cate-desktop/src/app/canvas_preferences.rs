use cate_foundation::{FileLockMode, JsonStore, PrivateFileLock};
use serde::{Deserialize, Serialize};
use std::{io, path::Path};

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
struct CanvasPreferences {
    snap_to_grid: bool,
    /// Legacy `placementPicker`: new panels wait for a picked spot.
    placement_picker: bool,
}

impl Default for CanvasPreferences {
    fn default() -> Self {
        Self {
            snap_to_grid: false,
            placement_picker: true,
        }
    }
}

fn store(directory: &Path) -> io::Result<JsonStore<CanvasPreferences>> {
    JsonStore::new(&directory.join("canvas-settings.json"), 512, |_| true).map_err(io::Error::other)
}

fn load(directory: &Path) -> io::Result<CanvasPreferences> {
    Ok(store(directory)?
        .load_by_key(&Default::default())
        .map_err(io::Error::other)?
        .unwrap_or_default())
}

pub(super) fn snapping(directory: &Path) -> io::Result<bool> {
    Ok(load(directory)?.snap_to_grid)
}

pub(super) fn placement_picker(directory: &Path) -> io::Result<bool> {
    Ok(load(directory)?.placement_picker)
}

pub(super) fn toggle_snapping(directory: &Path) -> io::Result<bool> {
    toggle(directory, |preferences| &mut preferences.snap_to_grid)
}

pub(super) fn toggle_placement_picker(directory: &Path) -> io::Result<bool> {
    toggle(directory, |preferences| &mut preferences.placement_picker)
}

/// Flips one preference under the settings lock, keeping the others.
fn toggle(
    directory: &Path,
    field: impl FnOnce(&mut CanvasPreferences) -> &mut bool,
) -> io::Result<bool> {
    let _lock = PrivateFileLock::try_acquire(
        &directory.join("canvas-settings.lock"),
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
    fn canvas_snapping_is_private_durable_and_recovers_per_key() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root();
        assert!(!snapping(root).unwrap());
        assert!(!root.join("canvas-settings.json").exists());
        assert!(toggle_snapping(root).unwrap());
        assert!(snapping(root).unwrap());
        let path = root.join("canvas-settings.json");
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        let writer = PrivateFileLock::try_acquire(
            &root.join("canvas-settings.lock"),
            FileLockMode::Exclusive,
        )
        .unwrap();
        assert!(toggle_snapping(root).is_err());
        assert!(snapping(root).unwrap());
        drop(writer);
        assert!(!toggle_snapping(root).unwrap());
        assert!(!snapping(root).unwrap());

        // An invalid value takes its default beside the valid keys.
        fs::write(
            &path,
            b"{\"snapToGrid\":\"unexpected\",\"placementPicker\":false}",
        )
        .unwrap();
        assert!(!snapping(root).unwrap());
        assert!(!placement_picker(root).unwrap());
        // Unreadable JSON stays intact and blocks writes.
        let corrupt = b"{\"snapToGrid\":";
        fs::write(&path, corrupt).unwrap();
        assert!(snapping(root).is_err());
        assert!(toggle_snapping(root).is_err());
        assert_eq!(fs::read(path).unwrap(), corrupt);
    }

    #[test]
    fn the_placement_picker_is_on_by_default_and_toggles_apart_from_snapping() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root();
        assert!(placement_picker(root).unwrap());
        // A file written before the setting existed keeps the default.
        let path = root.join("canvas-settings.json");
        fs::write(&path, b"{\"snapToGrid\":true}").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(placement_picker(root).unwrap());
        assert!(!toggle_placement_picker(root).unwrap());
        assert!(!placement_picker(root).unwrap());
        assert!(snapping(root).unwrap());
        assert!(!toggle_snapping(root).unwrap());
        assert!(!placement_picker(root).unwrap());
        assert!(toggle_placement_picker(root).unwrap());
        assert!(!snapping(root).unwrap());
    }
}
