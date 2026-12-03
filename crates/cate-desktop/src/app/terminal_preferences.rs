use cate_foundation::{FileLockMode, JsonStore, PrivateFileLock};
use serde::{Deserialize, Serialize};
use std::{io, path::Path};

/// This device's terminal settings (legacy client settings `terminalFontFamily`,
/// `terminalFontSize`, `terminalScrollSpeed`, `terminalContrast`,
/// `terminalCursorBlink`, `terminalOptionIsMeta`, `linkOpenTarget`, and the
/// default shell path).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TerminalPreferences {
    /// Empty uses the default terminal font.
    #[serde(rename = "terminalFontFamily")]
    pub font_family: String,
    /// 0 uses the default size.
    #[serde(rename = "terminalFontSize")]
    pub font_size: u8,
    #[serde(rename = "terminalScrollSpeed")]
    pub scroll_speed: f32,
    /// Minimum WCAG contrast ratio; 1 uses theme colors exactly.
    #[serde(rename = "terminalContrast")]
    pub contrast: f32,
    /// Off by default: each blink repaints the terminal.
    #[serde(rename = "terminalCursorBlink")]
    pub cursor_blink: bool,
    #[serde(rename = "terminalOptionIsMeta")]
    pub option_is_meta: bool,
    /// Empty resolves `$SHELL`, then a platform default.
    #[serde(rename = "defaultShellPath")]
    pub default_shell: String,
    /// Where a Command-clicked web link opens; a loopback link always opens
    /// in Cate and Shift-Command-click always in the system browser.
    #[serde(rename = "linkOpenTarget")]
    pub link_open_target: LinkOpenTarget,
}

/// Legacy `linkOpenTarget`: `ask` asks on the first click and remembers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LinkOpenTarget {
    #[default]
    Ask,
    Cate,
    External,
}

impl Default for TerminalPreferences {
    fn default() -> Self {
        Self {
            font_family: String::new(),
            font_size: 0,
            scroll_speed: 1.0,
            contrast: 4.5,
            cursor_blink: false,
            option_is_meta: true,
            default_shell: String::new(),
            link_open_target: LinkOpenTarget::Ask,
        }
    }
}

pub const MAX_TERMINAL_FONT_SIZE: u8 = 32;
pub const TERMINAL_SCROLL_SPEEDS: std::ops::RangeInclusive<f32> = 0.25..=3.0;
pub const TERMINAL_CONTRASTS: std::ops::RangeInclusive<f32> = 1.0..=21.0;
const MAX_TEXT: usize = 1024;

impl TerminalPreferences {
    pub fn valid(&self) -> bool {
        self.font_size <= MAX_TERMINAL_FONT_SIZE
            && TERMINAL_SCROLL_SPEEDS.contains(&self.scroll_speed)
            && TERMINAL_CONTRASTS.contains(&self.contrast)
            && [&self.font_family, &self.default_shell]
                .iter()
                .all(|text| text.len() <= MAX_TEXT && !text.contains(['\0', '\n']))
    }
}

fn store(directory: &Path) -> io::Result<JsonStore<TerminalPreferences>> {
    JsonStore::new(
        &directory.join("terminal-settings.json"),
        4096,
        TerminalPreferences::valid,
    )
    .map_err(io::Error::other)
}

pub(super) fn load(directory: &Path) -> io::Result<TerminalPreferences> {
    Ok(store(directory)?
        .load_by_key(&Default::default())
        .map_err(io::Error::other)?
        .unwrap_or_default())
}

pub(super) fn save(directory: &Path, preferences: &TerminalPreferences) -> io::Result<()> {
    if !preferences.valid() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "terminal settings are out of range",
        ));
    }
    let _lock = PrivateFileLock::try_acquire(
        &directory.join("terminal-settings.lock"),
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
    fn terminal_preferences_persist_privately_and_preserve_corrupt_state() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root();
        assert_eq!(load(root).unwrap(), TerminalPreferences::default());
        let chosen = TerminalPreferences {
            font_family: "JetBrains Mono".into(),
            font_size: 15,
            scroll_speed: 2.5,
            option_is_meta: false,
            default_shell: "/bin/bash".into(),
            link_open_target: LinkOpenTarget::External,
            ..TerminalPreferences::default()
        };
        save(root, &chosen).unwrap();
        assert_eq!(load(root).unwrap(), chosen);
        let path = root.join("terminal-settings.json");
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        for invalid in [
            TerminalPreferences {
                font_size: 33,
                ..chosen.clone()
            },
            TerminalPreferences {
                scroll_speed: 0.0,
                ..chosen.clone()
            },
            TerminalPreferences {
                contrast: f32::NAN,
                ..chosen.clone()
            },
        ] {
            assert!(save(root, &invalid).is_err());
        }
        assert_eq!(load(root).unwrap(), chosen);
        // Missing keys keep their defaults.
        fs::write(&path, br#"{"terminalFontSize":12}"#).unwrap();
        assert_eq!(
            load(root).unwrap(),
            TerminalPreferences {
                font_size: 12,
                ..TerminalPreferences::default()
            }
        );
        fs::write(&path, br#"{"linkOpenTarget":"cate"}"#).unwrap();
        assert_eq!(load(root).unwrap().link_open_target, LinkOpenTarget::Cate);
        fs::write(&path, b"{bad").unwrap();
        assert!(load(root).is_err());
        assert_eq!(fs::read(path).unwrap(), b"{bad");
    }
}
