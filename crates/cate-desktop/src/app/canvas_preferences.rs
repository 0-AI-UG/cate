use super::canvas_wallpaper;
use cate_foundation::{FileLockMode, JsonStore, PrivateFileLock};
use cate_model::canvas::MAX_PLACEMENTS;
use serde::{Deserialize, Serialize};
use std::{
    io,
    path::{Path, PathBuf},
};

/// The grid this device draws behind its canvases and Welcome page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CanvasGridStyle {
    Dots,
    #[default]
    Lines,
    None,
}

const BUILTIN_PREFIX: &str = "builtin:";

/// The picture behind this device's canvases.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CanvasWallpaper {
    /// One that ships with Cate, by its stable id. An id this version does not
    /// know shows no wallpaper.
    Builtin(String),
    /// An own image: the file to copy when set, then the managed copy.
    Own(PathBuf),
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
struct CanvasPreferences {
    snap_to_grid: bool,
    /// How many spots something new can be put at. None are recommended with
    /// 0; the best one is taken with 1.
    placement_spots: u8,
    /// What `placement_spots` replaces: read once from older files.
    #[serde(skip_serializing)]
    placement_picker: Option<bool>,
    grid_style: CanvasGridStyle,
    /// `builtin:<id>`, or the name of the managed copy of an own image.
    #[serde(skip_serializing_if = "Option::is_none")]
    wallpaper: Option<String>,
}

impl Default for CanvasPreferences {
    fn default() -> Self {
        Self {
            snap_to_grid: false,
            placement_spots: MAX_PLACEMENTS as u8,
            placement_picker: None,
            grid_style: CanvasGridStyle::default(),
            wallpaper: None,
        }
    }
}

fn store(directory: &Path) -> io::Result<JsonStore<CanvasPreferences>> {
    JsonStore::new(&directory.join("canvas-settings.json"), 512, |_| true).map_err(io::Error::other)
}

fn load(directory: &Path) -> io::Result<CanvasPreferences> {
    read(&mut store(directory)?)
}

fn read(store: &mut JsonStore<CanvasPreferences>) -> io::Result<CanvasPreferences> {
    let mut preferences = store
        .load_by_key(&Default::default())
        .map_err(io::Error::other)?
        .unwrap_or_default();
    if preferences.placement_picker.take() == Some(false) {
        preferences.placement_spots = 1;
    }
    Ok(preferences)
}

pub(super) fn snapping(directory: &Path) -> io::Result<bool> {
    Ok(load(directory)?.snap_to_grid)
}

pub(super) fn placement_spots(directory: &Path) -> io::Result<u8> {
    Ok(load(directory)?.placement_spots.min(MAX_PLACEMENTS as u8))
}

pub(super) fn grid_style(directory: &Path) -> io::Result<CanvasGridStyle> {
    Ok(load(directory)?.grid_style)
}

pub(super) fn set_grid_style(directory: &Path, style: CanvasGridStyle) -> io::Result<()> {
    edit(directory, |preferences| preferences.grid_style = style)
}

pub(super) fn wallpaper(directory: &Path) -> io::Result<Option<CanvasWallpaper>> {
    let stored = load(directory)?.wallpaper;
    Ok(stored.and_then(|value| named(directory, &value)))
}

fn named(directory: &Path, value: &str) -> Option<CanvasWallpaper> {
    match value.strip_prefix(BUILTIN_PREFIX) {
        Some(id) => Some(CanvasWallpaper::Builtin(id.into())),
        None => canvas_wallpaper::path(directory, value).map(CanvasWallpaper::Own),
    }
}

/// Uses this wallpaper, an own image as a copy. Earlier copies go.
pub(super) fn set_wallpaper(
    directory: &Path,
    wallpaper: Option<&CanvasWallpaper>,
) -> io::Result<Option<CanvasWallpaper>> {
    let value = match wallpaper {
        None => None,
        Some(CanvasWallpaper::Builtin(id)) => Some(format!("{BUILTIN_PREFIX}{id}")),
        Some(CanvasWallpaper::Own(source)) => Some(canvas_wallpaper::import(directory, source)?),
    };
    edit(directory, |preferences| {
        preferences.wallpaper.clone_from(&value);
    })?;
    canvas_wallpaper::prune(directory, value.as_deref());
    Ok(value.and_then(|value| named(directory, &value)))
}

pub(super) fn toggle_snapping(directory: &Path) -> io::Result<bool> {
    toggle(directory, |preferences| &mut preferences.snap_to_grid)
}

pub(super) fn set_placement_spots(directory: &Path, spots: u8) -> io::Result<()> {
    edit(directory, |preferences| preferences.placement_spots = spots)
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
    let mut preferences = read(&mut store)?;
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
        assert_eq!(placement_spots(root).unwrap(), 1);
        // Unreadable JSON stays intact and blocks writes.
        let corrupt = b"{\"snapToGrid\":";
        fs::write(&path, corrupt).unwrap();
        assert!(snapping(root).is_err());
        assert!(toggle_snapping(root).is_err());
        assert_eq!(fs::read(path).unwrap(), corrupt);
    }

    #[test]
    fn six_spots_are_recommended_until_chosen_otherwise_apart_from_snapping() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root();
        assert_eq!(placement_spots(root).unwrap(), 6);
        // A file written before the setting existed keeps the default.
        let path = root.join("canvas-settings.json");
        fs::write(&path, b"{\"snapToGrid\":true}").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(placement_spots(root).unwrap(), 6);
        set_placement_spots(root, 0).unwrap();
        assert_eq!(placement_spots(root).unwrap(), 0);
        assert!(snapping(root).unwrap());
        assert!(!toggle_snapping(root).unwrap());
        assert_eq!(placement_spots(root).unwrap(), 0);
        // The switch it replaces took the best spot when it was off.
        fs::write(&path, b"{\"placementPicker\":false}").unwrap();
        assert_eq!(placement_spots(root).unwrap(), 1);
        set_placement_spots(root, 3).unwrap();
        assert_eq!(placement_spots(root).unwrap(), 3);
    }

    #[test]
    fn a_wallpaper_is_a_private_copy_and_the_only_one_kept() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root();
        let device = root.join("device");
        fs::create_dir(&device).unwrap();
        fs::set_permissions(&device, fs::Permissions::from_mode(0o700)).unwrap();
        let source = |name: &str, bytes: &[u8]| {
            fs::write(root.join(name), bytes).unwrap();
            root.join(name)
        };
        assert_eq!(wallpaper(&device).unwrap(), None);
        let hill = source("Hill.PNG", b"hill");
        let own = |source| set_wallpaper(&device, Some(&CanvasWallpaper::Own(source)));
        let shown = || match wallpaper(&device).unwrap() {
            Some(CanvasWallpaper::Own(copy)) => copy,
            other => panic!("{other:?}"),
        };
        own(hill.clone()).unwrap();
        let copy = shown();
        fs::remove_file(&hill).unwrap();
        assert_eq!(fs::read(&copy).unwrap(), b"hill");
        assert_eq!(copy.metadata().unwrap().permissions().mode() & 0o777, 0o600);

        // A refused image leaves the wallpaper alone.
        assert!(own(source("notes.txt", b"text")).is_err());
        assert!(own(root.join("missing.png")).is_err());
        assert_eq!(shown(), copy);
        assert!(copy.exists());

        own(source("lake.webp", b"lake")).unwrap();
        let lake = shown();
        assert!(lake.exists() && !copy.exists());
        own(source("same.webp", b"lake")).unwrap();
        assert_eq!(shown(), lake);
        assert!(toggle_snapping(&device).unwrap());
        assert_eq!(shown(), lake);
        assert_eq!(set_wallpaper(&device, None).unwrap(), None);
        assert_eq!(wallpaper(&device).unwrap(), None);
        assert!(!lake.exists());

        // One that ships with Cate is stored by its id and takes the copy away.
        own(source("lake.webp", b"lake")).unwrap();
        let mesa = Some(CanvasWallpaper::Builtin("mesa".into()));
        assert_eq!(set_wallpaper(&device, mesa.as_ref()).unwrap(), mesa);
        assert_eq!(wallpaper(&device).unwrap(), mesa);
        assert!(!lake.exists());
        let stored = fs::read_to_string(device.join("canvas-settings.json")).unwrap();
        assert!(stored.contains(r#""builtin:mesa""#), "{stored}");
    }

    #[test]
    fn an_edited_wallpaper_setting_names_no_file_elsewhere() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root();
        for name in ["../secret.png", "/etc/hosts", "..", ""] {
            let settings = serde_json::json!({ "wallpaper": name });
            let path = root.join("canvas-settings.json");
            fs::write(&path, settings.to_string()).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
            assert_eq!(wallpaper(root).unwrap(), None, "{name}");
        }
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
            assert_eq!(placement_spots(root).unwrap(), 1);
        }
    }
}
