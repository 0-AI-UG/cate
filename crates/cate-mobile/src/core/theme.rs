//! The phone's theme: Graphite, the default, with every color as `#rrggbbaa`,
//! which the app reads without a CSS parser.

use serde_json::{Map, Value, json};

const GRAPHITE: &str = include_str!("../../../../assets/themes/graphite.json");
/// The app colors a dark theme inherits.
const DARK_BASE: &str = include_str!("../../../../assets/themes/dark-warm.json");
const ANSI: [&str; 16] = [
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
const TERMINAL: [&str; 4] = ["background", "foreground", "cursor", "selectionBackground"];

pub(super) fn active() -> Value {
    // The files are built in, and a test reads every color of them.
    let theme: Value = serde_json::from_str(GRAPHITE).unwrap_or_default();
    let base: Value = serde_json::from_str(DARK_BASE).unwrap_or_default();
    let mut app = base["app"].as_object().cloned().unwrap_or_default();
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
    let ansi: Option<Vec<String>> = ANSI.iter().map(|key| color(key)).collect();
    json!({
        "id": theme["id"],
        "name": theme["name"],
        "appearance": theme["type"],
        "colors": colors,
        "terminal": terminal_colors,
        "ansi": ansi.unwrap_or_default(),
    })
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
        let theme = active();
        let source: Value = serde_json::from_str(GRAPHITE).unwrap();
        for key in source["app"].as_object().unwrap().keys() {
            assert!(theme["colors"][key].is_string(), "{key}");
        }
        assert_eq!(theme["ansi"].as_array().unwrap().len(), 16);
        assert_eq!(theme["terminal"].as_object().unwrap().len(), 4);
    }
}
