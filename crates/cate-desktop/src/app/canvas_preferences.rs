use cate_foundation::{FileLockMode, JsonStore, PrivateFileLock};
use serde::{Deserialize, Serialize};
use std::{io, path::Path};

/// The grid this device draws behind its canvases and Welcome page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CanvasGridStyle {
    Dots,
    #[default]
    Lines,
    None,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
struct CanvasPreferences {
    snap_to_grid: bool,
    /// Legacy `placementPicker`: new panels wait for a picked spot.
    placement_picker: bool,
    grid_style: CanvasGridStyle,
    /// Electron `worktreeTint`: panels take a wash of their checkout's color.
    worktree_tint: bool,
}

impl Default for CanvasPreferences {
    fn default() -> Self {
        Self {
            snap_to_grid: false,
            placement_picker: true,
            grid_style: CanvasGridStyle::default(),
            worktree_tint: false,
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

pub(super) fn grid_style(directory: &Path) -> io::Result<CanvasGridStyle> {
    Ok(load(directory)?.grid_style)
}

pub(super) fn worktree_tint(directory: &Path) -> io::Result<bool> {
    Ok(load(directory)?.worktree_tint)
}

pub(super) fn set_grid_style(directory: &Path, style: CanvasGridStyle) -> io::Result<()> {
    edit(directory, |preferences| preferences.grid_style = style)
}

pub(super) fn toggle_snapping(directory: &Path) -> io::Result<bool> {
    toggle(directory, |preferences| &mut preferences.snap_to_grid)
}

pub(super) fn toggle_placement_picker(directory: &Path) -> io::Result<bool> {
    toggle(directory, |preferences| &mut preferences.placement_picker)
}

pub(super) fn toggle_worktree_tint(directory: &Path) -> io::Result<bool> {
    toggle(directory, |preferences| &mut preferences.worktree_tint)
}

/// Flips one preference under the settings lock, keeping the others.
fn toggle(
    directory: &Path,
    field: impl FnOnce(&mut CanvasPreferences) -> &mut bool,
) -> io::Result<bool> {
    edit(directory, |preferences| {
        let value = field(preferences);
        *value = !*value;
        *value
    })
}

fn edit<T>(directory: &Path, change: impl FnOnce(&mut CanvasPreferences) -> T) -> io::Result<T> {
    let _lock = PrivateFileLock::try_acquire(
        &directory.join("canvas-settings.lock"),
        FileLockMode::Exclusive,
    )?;
    let mut store = store(directory)?;
    let mut preferences = store
        .load_by_key(&Default::default())
        .map_err(io::Error::other)?
        .unwrap_or_default();
    let result = change(&mut preferences);
    store.save(&preferences).map_err(io::Error::other)?;
    Ok(result)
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

    #[test]
    fn changing_grid_style_preserves_existing_canvas_preferences() {
        let fixture = TestRun::new().unwrap();
        let root = fixture.root();
        assert_eq!(grid_style(root).unwrap(), CanvasGridStyle::Lines);
        let path = root.join("canvas-settings.json");
        fs::write(&path, br#"{"snapToGrid":true,"placementPicker":false}"#).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(grid_style(root).unwrap(), CanvasGridStyle::Lines);
        for style in [
            CanvasGridStyle::Dots,
            CanvasGridStyle::None,
            CanvasGridStyle::Lines,
        ] {
            set_grid_style(root, style).unwrap();
            assert_eq!(grid_style(root).unwrap(), style);
            assert!(snapping(root).unwrap());
            assert!(!placement_picker(root).unwrap());
        }
    }
}
