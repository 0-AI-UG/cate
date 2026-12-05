use cate_foundation::{FileLockMode, JsonStore, PrivateFileLock};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, io, path::Path};

/// This device's cosmetic shell state (legacy `ui-state.json` device
/// document): kept apart from the settings files, which hold preferences.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DesktopUiState {
    /// The sidebar's dragged width; `None` uses the default.
    #[serde(rename = "sidebarWidth", skip_serializing_if = "Option::is_none")]
    pub sidebar_width: Option<f32>,
    /// The version whose "What's New" was shown (`""` before the first).
    #[serde(rename = "whatsNewSeenVersion")]
    pub whats_new_seen_version: String,
    /// The sidebar's Settled threads are listed (legacy `sidebarSettledOpen`).
    #[serde(
        rename = "sidebarSettledOpen",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub sidebar_settled_open: bool,
    /// Snoozed sidebar threads by panel, until a Unix time in milliseconds
    /// (legacy `sidebarThreadSnoozes`).
    #[serde(
        rename = "sidebarThreadSnoozes",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub sidebar_thread_snoozes: BTreeMap<String, i64>,
    /// The first-run tour was finished or skipped (legacy
    /// `onboardingCompleted`); absent means the tour has yet to run.
    #[serde(
        rename = "onboardingCompleted",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub onboarding_completed: bool,
    /// The main window's last frame as `[x, y, width, height]` in screen
    /// points (legacy boot `geometry`), restored at the next launch.
    #[serde(rename = "mainWindowBounds", skip_serializing_if = "Option::is_none")]
    pub main_window_bounds: Option<[f32; 4]>,
    /// Collapsed sidebar disclosures by workspace-scoped key, such as
    /// `<workspace>:canvas:<canvas>` or `<workspace>:skills` (legacy
    /// `sidebarTreeCollapsed`). Always written so a cleared list stays clear.
    #[serde(rename = "sidebarTreeCollapsed")]
    pub sidebar_tree_collapsed: Vec<String>,
}

const MAX_VERSION: usize = 64;
pub const MAX_THREAD_SNOOZES: usize = 64;
const MAX_SNOOZE_KEY: usize = 128;
const MAX_WINDOW_COORDINATE: f32 = 65_536.0;
const MIN_WINDOW_SIDE: f32 = 100.0;
const MAX_COLLAPSED: usize = 256;
const MAX_COLLAPSED_KEY: usize = 256;

impl DesktopUiState {
    /// Collapses or expands the sidebar tree row `key` (legacy
    /// `toggleCollapsed`); the oldest keys give way at the stored limit.
    pub fn toggle_collapsed(&mut self, key: &str) {
        let keys = &mut self.sidebar_tree_collapsed;
        if let Some(index) = keys.iter().position(|shown| shown == key) {
            keys.remove(index);
        } else {
            keys.push(key.to_owned());
            let excess = keys.len().saturating_sub(MAX_COLLAPSED);
            keys.drain(..excess);
        }
    }

    pub fn valid(&self) -> bool {
        self.sidebar_width
            .is_none_or(|width| width.is_finite() && (0.0..=4096.0).contains(&width))
            && self.whats_new_seen_version.len() <= MAX_VERSION
            && !self
                .whats_new_seen_version
                .contains(|c: char| c.is_control())
            && self.main_window_bounds.is_none_or(|[x, y, width, height]| {
                [x, y]
                    .iter()
                    .all(|value| value.abs() <= MAX_WINDOW_COORDINATE)
                    && [width, height]
                        .iter()
                        .all(|side| (MIN_WINDOW_SIDE..=MAX_WINDOW_COORDINATE).contains(side))
            })
            && self.sidebar_thread_snoozes.len() <= MAX_THREAD_SNOOZES
            && self.sidebar_thread_snoozes.iter().all(|(panel, until)| {
                !panel.is_empty()
                    && panel.len() <= MAX_SNOOZE_KEY
                    && !panel.contains(|c: char| c.is_control())
                    && *until > 0
            })
            && self.sidebar_tree_collapsed.len() <= MAX_COLLAPSED
            && self.sidebar_tree_collapsed.iter().all(|key| {
                !key.is_empty()
                    && key.len() <= MAX_COLLAPSED_KEY
                    && !key.contains(|c: char| c.is_control())
            })
    }
}

fn store(directory: &Path) -> io::Result<JsonStore<DesktopUiState>> {
    JsonStore::new(
        &directory.join("ui-state.json"),
        16 * 1024,
        DesktopUiState::valid,
    )
    .map_err(io::Error::other)
}

pub(super) fn load(directory: &Path) -> io::Result<DesktopUiState> {
    Ok(store(directory)?
        .load_strict()
        .map_err(io::Error::other)?
        .unwrap_or_default())
}

pub(super) fn save(directory: &Path, state: &DesktopUiState) -> io::Result<()> {
    if !state.valid() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the shell state is out of range",
        ));
    }
    let _lock =
        PrivateFileLock::try_acquire(&directory.join("ui-state.lock"), FileLockMode::Exclusive)?;
    let mut store = store(directory)?;
    // Saving requires a read; a corrupt file stays untouched.
    store.load_strict().map_err(io::Error::other)?;
    store.save(state).map_err(io::Error::other)
}

#[cfg(test)]
#[path = "phase2_desktop_workspace_collapse.rs"]
mod phase2_desktop_workspace_collapse;

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;
    use std::{fs, os::unix::fs::PermissionsExt};

    #[test]
    fn toggling_a_tree_row_adds_or_removes_its_key_within_the_limit() {
        let mut state = DesktopUiState::default();
        state.toggle_collapsed("w:canvas:a");
        state.toggle_collapsed("w:canvas:b");
        state.toggle_collapsed("w:canvas:a");
        assert_eq!(state.sidebar_tree_collapsed, ["w:canvas:b"]);
        for index in 0..MAX_COLLAPSED {
            state.toggle_collapsed(&format!("w:canvas:{index}"));
        }
        assert_eq!(state.sidebar_tree_collapsed.len(), MAX_COLLAPSED);
        assert_eq!(state.sidebar_tree_collapsed[0], "w:canvas:0");
        assert!(state.valid());
    }

    #[test]
    fn ui_state_persists_privately_and_preserves_corrupt_state() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root();
        assert_eq!(load(root).unwrap(), DesktopUiState::default());
        let chosen = DesktopUiState {
            sidebar_width: Some(312.0),
            whats_new_seen_version: "0.4.0".into(),
            sidebar_settled_open: true,
            sidebar_thread_snoozes: BTreeMap::from([("agent-panel".into(), 1_800_000_000_000)]),
            onboarding_completed: true,
            main_window_bounds: Some([40.0, -20.0, 1280.0, 800.0]),
            sidebar_tree_collapsed: vec!["w1:skills".into()],
        };
        save(root, &chosen).unwrap();
        assert_eq!(load(root).unwrap(), chosen);
        let path = root.join("ui-state.json");
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        assert!(
            save(
                root,
                &DesktopUiState {
                    sidebar_width: Some(f32::NAN),
                    ..chosen.clone()
                }
            )
            .is_err()
        );
        assert_eq!(load(root).unwrap(), chosen);
        for bounds in [
            [f32::NAN, 0.0, 800.0, 600.0],
            [0.0, 0.0, 20.0, 600.0],
            [0.0, 1e9, 800.0, 600.0],
        ] {
            let invalid = DesktopUiState {
                main_window_bounds: Some(bounds),
                ..chosen.clone()
            };
            assert!(save(root, &invalid).is_err(), "{bounds:?}");
        }
        assert_eq!(load(root).unwrap(), chosen);
        let mut crowded = chosen.clone();
        crowded.sidebar_thread_snoozes = (0..=MAX_THREAD_SNOOZES)
            .map(|index| (format!("panel-{index}"), 1))
            .collect();
        assert!(save(root, &crowded).is_err());
        fs::write(&path, b"{bad").unwrap();
        assert!(load(root).is_err());
        assert_eq!(fs::read(path).unwrap(), b"{bad");
    }

    #[test]
    fn onboarding_completion_reads_alone_and_is_left_out_until_set() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root();
        let path = root.join("ui-state.json");
        // A file seeded with only the legacy key loads with defaults elsewhere.
        // The store reads only a private (0600) file.
        fs::write(&path, br#"{"onboardingCompleted":true}"#).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(
            load(root).unwrap(),
            DesktopUiState {
                onboarding_completed: true,
                ..DesktopUiState::default()
            }
        );
        save(root, &DesktopUiState::default()).unwrap();
        assert!(
            !fs::read_to_string(&path)
                .unwrap()
                .contains("onboardingCompleted")
        );
        assert!(!load(root).unwrap().onboarding_completed);
        let completed = DesktopUiState {
            onboarding_completed: true,
            ..DesktopUiState::default()
        };
        save(root, &completed).unwrap();
        let saved: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["onboardingCompleted"], serde_json::Value::Bool(true));
        assert_eq!(load(root).unwrap(), completed);
    }
}
