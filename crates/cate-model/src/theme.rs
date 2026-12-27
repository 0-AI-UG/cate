//! The shipped themes and which one a device's choice shows. A shell turns the
//! colors into what it draws with.

use serde_json::{Map, Value};
use std::sync::OnceLock;

/// The shipped theme files under `assets/themes/`, in legacy catalog order
/// (`BUILT_IN_THEMES`).
pub const BUILT_IN: &[&str] = &[
    include_str!("../../../assets/themes/graphite.json"),
    include_str!("../../../assets/themes/dark-neutral.json"),
    include_str!("../../../assets/themes/dark-cold.json"),
    include_str!("../../../assets/themes/dark-warm.json"),
    include_str!("../../../assets/themes/light-subtle.json"),
    include_str!("../../../assets/themes/dracula.json"),
    include_str!("../../../assets/themes/nord.json"),
    include_str!("../../../assets/themes/solarized-dark.json"),
    include_str!("../../../assets/themes/tokyo-night.json"),
    include_str!("../../../assets/themes/visual-studio-dark.json"),
    include_str!("../../../assets/themes/visual-studio-light.json"),
    include_str!("../../../assets/themes/one-dark-pro.json"),
    include_str!("../../../assets/themes/one-dark-pro-darker.json"),
    include_str!("../../../assets/themes/one-dark-pro-flat.json"),
    include_str!("../../../assets/themes/one-dark-pro-vivid.json"),
    include_str!("../../../assets/themes/one-light.json"),
    include_str!("../../../assets/themes/clay-light.json"),
    include_str!("../../../assets/themes/clay-dark.json"),
    include_str!("../../../assets/themes/intellij-light.json"),
];

/// The theme id that follows the OS appearance.
pub const SYSTEM: &str = "system";
pub const DEFAULT_DARK: &str = "graphite";
pub const DEFAULT_LIGHT: &str = "light-subtle";

/// The keys of a theme's ANSI colors, 0 to 15.
pub const ANSI_KEYS: [&str; 16] = [
    "black",
    "red",
    "green",
    "yellow",
    "blue",
    "magenta",
    "cyan",
    "white",
    "brightBlack",
    "brightRed",
    "brightGreen",
    "brightYellow",
    "brightBlue",
    "brightMagenta",
    "brightCyan",
    "brightWhite",
];

/// The theme a choice shows while the OS appearance is `os_dark`: `find` gives
/// the one with an id. An id it does not know falls back to Graphite or Light
/// Subtle (legacy `resolveTheme`).
pub fn resolve<T>(
    active: &str,
    system_dark: &str,
    system_light: &str,
    os_dark: bool,
    find: impl Fn(&str) -> Option<T>,
) -> Option<T> {
    let (id, fallback) = if active != SYSTEM {
        (active, DEFAULT_DARK)
    } else if os_dark {
        (system_dark, DEFAULT_DARK)
    } else {
        (system_light, DEFAULT_LIGHT)
    };
    find(id).or_else(|| find(fallback))
}

/// The complete app colors a theme of this type inherits (legacy
/// `BASE_DARK`/`BASE_LIGHT`, which equal Dark Warm and Light Subtle).
pub fn base_app(dark: bool) -> &'static Map<String, Value> {
    static BASES: OnceLock<[Map<String, Value>; 2]> = OnceLock::new();
    let bases = BASES.get_or_init(|| {
        let app = |id: &str| {
            BUILT_IN
                .iter()
                .filter_map(|source| serde_json::from_str::<Value>(source).ok())
                .find(|theme| theme["id"] == id)
                .and_then(|theme| theme["app"].as_object().cloned())
                .unwrap_or_default()
        };
        [app("dark-warm"), app(DEFAULT_LIGHT)]
    });
    &bases[usize::from(!dark)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_choice_follows_the_os_only_when_it_says_system_and_unknown_ids_fall_back() {
        let shown = |active, os_dark| {
            resolve(active, "graphite", "one-light", os_dark, |id| {
                ["graphite", "one-light", "light-subtle"]
                    .into_iter()
                    .find(|known| *known == id)
            })
        };
        assert_eq!(shown("system", true), Some("graphite"));
        assert_eq!(shown("system", false), Some("one-light"));
        assert_eq!(shown("one-light", true), Some("one-light"));
        assert_eq!(shown("gone", false), Some("graphite"));
        assert!(!base_app(true).is_empty() && !base_app(false).is_empty());
    }
}
