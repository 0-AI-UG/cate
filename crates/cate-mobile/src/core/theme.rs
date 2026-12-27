//! The phone's theme, resolved as every client resolves it, with every color
//! as `#rrggbbaa`, which the app reads without a CSS parser.

use cate_model::theme::{ANSI_KEYS, BUILT_IN, DEFAULT_DARK, DEFAULT_LIGHT, base_app, resolve};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

const TERMINAL: [&str; 4] = ["background", "foreground", "cursor", "selectionBackground"];

/// The theme the choice shows while the app's appearance is `dark`.
pub(super) fn active(choice: &Choice, dark: bool) -> Value {
    let found = |id: &str| {
        BUILT_IN
            .iter()
            .filter_map(|source| serde_json::from_str::<Value>(source).ok())
            .find(|theme| theme["id"] == id)
    };
    // The files are built in, and a test reads every color of them.
    let theme = resolve(
        &choice.active_theme_id,
        &choice.system_dark_theme_id,
        &choice.system_light_theme_id,
        dark,
        found,
    )
    .unwrap_or_default();
    let mut app = base_app(theme["type"] != "light").clone();
    app.extend(theme["app"].as_object().cloned().unwrap_or_default());
    let terminal = theme["terminal"].as_object().cloned().unwrap_or_default();
    let color = |key: &str| terminal.get(key).and_then(Value::as_str).and_then(hex);
    let colors: Map<String, Value> = app
        .iter()
        .filter_map(|(key, value)| Some((key.clone(), hex(value.as_str()?)?.into())))
        .collect();
    let terminal_colors: Map<String, Value> = TERMINAL
        .iter()
        .filter_map(|key| Some(((*key).to_owned(), color(key)?.into())))
        .collect();
    let ansi: Option<Vec<String>> = ANSI_KEYS.iter().map(|key| color(key)).collect();
    json!({
        "id": theme["id"],
        "name": theme["name"],
        "appearance": theme["type"],
        "colors": colors,
        "terminal": terminal_colors,
        "ansi": ansi.unwrap_or_default(),
    })
}

/// This phone's theme settings (`activeThemeId` and the two it follows the
/// system with).
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct Choice {
    active_theme_id: String,
    system_dark_theme_id: String,
    system_light_theme_id: String,
}

impl Default for Choice {
    fn default() -> Self {
        Self {
            active_theme_id: DEFAULT_DARK.into(),
            system_dark_theme_id: DEFAULT_DARK.into(),
            system_light_theme_id: DEFAULT_LIGHT.into(),
        }
    }
}

/// A worktree color's key in the app's theme: an ANSI color's name, or a
/// `#` color of its own.
pub(super) fn color(theme: &Value, key: &str) -> Option<String> {
    match ANSI_KEYS.iter().position(|ansi| *ansi == key) {
        Some(index) => theme["ansi"][index].as_str().map(str::to_owned),
        None => hex(key).filter(|_| key.starts_with('#')),
    }
}

/// A theme color (`#rgb`, `#rgba`, `#rrggbb`, `#rrggbbaa`, `rgb()`, `rgba()`
/// or an `r g b` triple) as `#rrggbbaa`; `None` for anything else.
fn hex(value: &str) -> Option<String> {
    let text = value.trim().to_ascii_lowercase();
    if let Some(digits) = text.strip_prefix('#') {
        if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        return match digits.len() {
            3 | 4 => {
                let doubled: String = digits.chars().flat_map(|c| [c, c]).collect();
                Some(format!(
                    "#{doubled}{}",
                    if digits.len() == 3 { "ff" } else { "" }
                ))
            }
            6 => Some(format!("#{digits}ff")),
            8 => Some(format!("#{digits}")),
            _ => None,
        };
    }
    let inner = text
        .strip_prefix("rgba(")
        .or_else(|| text.strip_prefix("rgb("))
        .and_then(|rest| rest.strip_suffix(')'))
        .unwrap_or(&text);
    let parts: Vec<f64> = inner
        .split([' ', ',', '/'])
        .filter(|part| !part.is_empty())
        .map(|part| match part.strip_suffix('%') {
            Some(percent) => percent.parse::<f64>().map(|n| n / 100.0),
            None => part.parse(),
        })
        .collect::<Result<_, _>>()
        .ok()?;
    let (r, g, b, a) = match parts[..] {
        [r, g, b] => (r, g, b, 1.0),
        [r, g, b, a] => (r, g, b, a),
        _ => return None,
    };
    let byte = |n: f64| n.round().clamp(0.0, 255.0) as u8;
    Some(format!(
        "#{:02x}{:02x}{:02x}{:02x}",
        byte(r),
        byte(g),
        byte(b),
        byte(a * 255.0)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_reach_the_app_as_hex_in_every_form_a_theme_writes() {
        for (written, read) in [
            ("#abc", Some("#aabbccff")),
            ("rgb(0 0 0 / 50%)", Some("#00000080")),
            ("#B0B8C440", Some("#b0b8c440")),
            ("red", None),
            ("#ABCD", Some("#aabbccdd")),
            ("#101010", Some("#101010ff")),
            ("#10101080", Some("#10101080")),
            ("rgba(0, 0, 0, 0.35)", Some("#00000059")),
            ("rgb(255, 255, 255)", Some("#ffffffff")),
            ("176 184 196", Some("#b0b8c4ff")),
            ("transparent", None),
            ("#12", None),
        ] {
            assert_eq!(hex(written).as_deref(), read, "{written}");
        }
    }

    #[test]
    fn the_default_theme_carries_every_color_graphite_names() {
        let theme = active(&Choice::default(), false);
        let source = BUILT_IN
            .iter()
            .map(|source| serde_json::from_str::<Value>(source).unwrap())
            .find(|theme| theme["id"] == DEFAULT_DARK)
            .unwrap();
        for key in source["app"].as_object().unwrap().keys() {
            assert!(theme["colors"][key].is_string(), "{key}");
        }
        assert_eq!(theme["colors"]["canvas-bg"], "#121212ff");
        assert_eq!(theme["colors"]["grid-dot"], "#ffffff12");
        assert_eq!(theme["terminal"]["background"], "#141414ff");
        assert_eq!(theme["ansi"][4], "#7f9cf0ff");
        assert_eq!(theme["ansi"].as_array().unwrap().len(), 16);
        assert_eq!(theme["terminal"].as_object().unwrap().len(), 4);
    }

    #[test]
    fn it_follows_the_appearance_of_the_app_while_the_setting_follows_the_system() {
        let mut choice = Choice {
            active_theme_id: "system".into(),
            system_light_theme_id: "one-light".into(),
            ..Choice::default()
        };
        assert_eq!(active(&choice, true)["id"], "graphite");
        assert_eq!(active(&choice, false)["id"], "one-light");
        assert_eq!(active(&choice, false)["appearance"], "light");
        choice.active_theme_id = "graphite".into();
        assert_eq!(active(&choice, false)["id"], "graphite");
    }
}
