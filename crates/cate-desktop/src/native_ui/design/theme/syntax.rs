//! A theme's legacy `editor` section: the Monaco base, Monaco color ids and
//! TextMate token rules, kept as data and projected onto GPUI Kit's
//! highlight theme, which code views and editors read.

use super::{Hsla, Map, Value, parse_color};
use gpui_kit::component::highlighter::{
    HighlightTheme, HighlightThemeStyle, SyntaxColors, ThemeStyle,
};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq)]
pub(in crate::native_ui) struct EditorPalette {
    /// Legacy `base`: `vs-dark` or `vs`, the Monaco defaults the rules inherit.
    pub dark: bool,
    /// Monaco color ids (`editor.background`, `editorCursor.foreground`, ...).
    pub colors: Vec<(String, Hsla)>,
    pub tokens: Vec<TokenRule>,
}

#[derive(Clone, Debug, PartialEq)]
pub(in crate::native_ui) struct TokenRule {
    /// A TextMate or Monarch scope such as `comment` or `entity.name.function`.
    pub scope: String,
    pub foreground: Option<Hsla>,
    pub italic: bool,
    pub bold: bool,
    pub underline: bool,
}

/// A kit highlight-style slot. The kit's serde names differ between its
/// tree-sitter and syntect builds, so projection assigns fields directly.
type Slot<S, T> = fn(&mut S) -> &mut Option<T>;

/// Kit editor colors and the Monaco color id each one reads.
const EDITOR_COLORS: &[(Slot<HighlightThemeStyle, Hsla>, &str)] = &[
    (|s| &mut s.editor_background, "editor.background"),
    (|s| &mut s.editor_foreground, "editor.foreground"),
    (
        |s| &mut s.editor_active_line,
        "editor.lineHighlightBackground",
    ),
    (|s| &mut s.editor_line_number, "editorLineNumber.foreground"),
    (
        |s| &mut s.editor_active_line_number,
        "editorLineNumber.activeForeground",
    ),
    (
        |s| &mut s.editor_gutter_background,
        "editorGutter.background",
    ),
    (|s| &mut s.editor_invisible, "editorWhitespace.foreground"),
];

/// The dark and the light color.
type BaseColors = (u32, u32);

/// What Monaco's `vs-dark` and `vs` give each kit key without a rule of the
/// theme. The others, such as a function's name, have the text's own color.
const MONACO_BASE: &[(BaseColors, &[Slot<SyntaxColors, ThemeStyle>])] = &[
    (
        (0x608b4e, 0x008000),
        &[|s| &mut s.comment, |s| &mut s.comment_doc],
    ),
    (
        (0x569cd6, 0x0000ff),
        &[
            |s| &mut s.keyword,
            |s| &mut s.boolean,
            |s| &mut s.constant,
            |s| &mut s.preproc,
            |s| &mut s.title,
        ],
    ),
    (
        (0xce9178, 0xa31515),
        &[
            |s| &mut s.string,
            |s| &mut s.string_escape,
            |s| &mut s.string_special,
            |s| &mut s.link_uri,
        ],
    ),
    ((0xb46695, 0x800000), &[|s| &mut s.string_regex]),
    ((0xb5cea8, 0x098658), &[|s| &mut s.number]),
    (
        (0x3dc9b0, 0x008080),
        &[
            |s| &mut s.type_,
            |s| &mut s.enum_,
            |s| &mut s.constructor,
            // Cate's JSON keys.
            |s| &mut s.property,
        ],
    ),
    ((0x569cd6, 0x800000), &[|s| &mut s.tag]),
    ((0x9cdcfe, 0xff0000), &[|s| &mut s.attribute]),
    (
        (0xdcdcdc, 0x000000),
        &[|s| &mut s.punctuation, |s| &mut s.operator],
    ),
];

/// Kit syntax keys and the legacy scopes they take, first present wins.
/// Kit keys with no legacy scope here keep the colors of the Monaco base.
const SYNTAX: &[(Slot<SyntaxColors, ThemeStyle>, &[&str])] = &[
    (|s| &mut s.comment, &["comment"]),
    (|s| &mut s.comment_doc, &["comment"]),
    (|s| &mut s.keyword, &["keyword", "storage"]),
    (|s| &mut s.string, &["string"]),
    (|s| &mut s.string_escape, &["string"]),
    (|s| &mut s.string_special, &["string"]),
    (|s| &mut s.string_regex, &["regexp", "string"]),
    (
        |s| &mut s.number,
        &["constant.numeric", "number", "constant"],
    ),
    (|s| &mut s.boolean, &["constant.language", "constant"]),
    (|s| &mut s.constant, &["constant", "constant.language"]),
    (|s| &mut s.variable, &["variable"]),
    (|s| &mut s.variable_special, &["variable"]),
    (|s| &mut s.property, &["variable"]),
    (
        |s| &mut s.function,
        &["entity.name.function", "support.function"],
    ),
    (
        |s| &mut s.constructor,
        &["entity.name.class", "entity.name.type", "type"],
    ),
    (
        |s| &mut s.type_,
        &["entity.name.type", "type", "entity.name.class"],
    ),
    (
        |s| &mut s.enum_,
        &["entity.name.type", "type", "entity.name.class"],
    ),
    (|s| &mut s.tag, &["entity.name.tag", "tag"]),
    (|s| &mut s.attribute, &["entity.other.attribute-name"]),
    (|s| &mut s.operator, &["operator", "keyword.operator"]),
    (|s| &mut s.punctuation, &["punctuation", "delimiter"]),
    (|s| &mut s.title, &["markup.heading"]),
    (|s| &mut s.emphasis, &["markup.italic"]),
    (|s| &mut s.emphasis_strong, &["markup.bold"]),
];

impl EditorPalette {
    /// Parses the legacy `editor` object: `base` and a `tokens` array are
    /// required, `colors` values are `#` hex, token colors are bare hex.
    pub(super) fn parse(editor: &Map<String, Value>) -> Result<Self, String> {
        let dark = match editor.get("base").and_then(Value::as_str) {
            Some("vs-dark") => true,
            Some("vs") => false,
            _ => return Err("theme editor.base must be vs or vs-dark".into()),
        };
        let colors = match editor.get("colors") {
            None => Vec::new(),
            Some(Value::Object(colors)) => colors
                .iter()
                .map(|(key, value)| {
                    value
                        .as_str()
                        .filter(|value| value.starts_with('#'))
                        .and_then(parse_color)
                        .filter(|_| is_scope(key, |byte| byte == b'.'))
                        .map(|color| (key.clone(), color))
                        .ok_or_else(|| format!("theme editor color {key} is invalid"))
                })
                .collect::<Result<_, _>>()?,
            Some(_) => return Err("theme editor.colors must be an object".into()),
        };
        let tokens = editor
            .get("tokens")
            .and_then(Value::as_array)
            .filter(|tokens| tokens.len() <= 200)
            .ok_or("theme editor.tokens must be an array")?
            .iter()
            .map(TokenRule::parse)
            .collect::<Result<_, _>>()?;
        Ok(Self {
            dark,
            colors,
            tokens,
        })
    }

    /// The Monaco color `id`, if the theme sets it.
    pub fn color(&self, id: &str) -> Option<Hsla> {
        self.colors
            .iter()
            .find_map(|(key, color)| (key == id).then_some(*color))
    }

    fn token(&self, scope: &str) -> Option<&TokenRule> {
        // Monaco lets a later rule for the same scope win.
        self.tokens.iter().rev().find(|rule| rule.scope == scope)
    }

    /// The kit highlight theme: the base's defaults with this palette's
    /// editor colors and mapped token rules laid over them.
    pub(super) fn highlight_theme(&self, name: &str) -> Arc<HighlightTheme> {
        let base = if self.dark {
            HighlightTheme::default_dark()
        } else {
            HighlightTheme::default_light()
        };
        let mut theme = (*base).clone();
        theme.name = name.into();
        for (slot, id) in EDITOR_COLORS {
            if let Some(color) = self.color(id) {
                *slot(&mut theme.style) = Some(color);
            }
        }
        theme.style.syntax = self.monaco_base();
        for (slot, scopes) in SYNTAX {
            if let Some(rule) = scopes.iter().find_map(|scope| self.token(scope)) {
                *slot(&mut theme.style.syntax) = Some(rule.kit_style());
            }
        }
        Arc::new(theme)
    }
}

impl EditorPalette {
    fn monaco_base(&self) -> SyntaxColors {
        let rule = TokenRule {
            scope: String::new(),
            foreground: None,
            italic: false,
            bold: false,
            underline: false,
        };
        let mut syntax = SyntaxColors::default();
        for ((dark, light), slots) in MONACO_BASE {
            let color = gpui_kit::rgb(if self.dark { *dark } else { *light });
            for slot in *slots {
                *slot(&mut syntax) = Some(
                    TokenRule {
                        foreground: Some(color.into()),
                        ..rule.clone()
                    }
                    .kit_style(),
                );
            }
        }
        syntax.emphasis = Some(
            TokenRule {
                italic: true,
                ..rule.clone()
            }
            .kit_style(),
        );
        syntax.emphasis_strong = Some(TokenRule { bold: true, ..rule }.kit_style());
        syntax
    }
}

impl TokenRule {
    fn parse(value: &Value) -> Result<Self, String> {
        let rule = value
            .as_object()
            .ok_or("theme editor token must be an object")?;
        let scope = rule
            .get("token")
            .and_then(Value::as_str)
            .filter(|scope| scope.len() <= 80 && is_scope(scope, |byte| b".-, ".contains(&byte)))
            .ok_or("theme editor token scope is invalid")?;
        let invalid = || format!("theme editor token {scope} is invalid");
        let foreground = match rule.get("foreground") {
            None => None,
            Some(value) => Some(
                value
                    .as_str()
                    .filter(|hex| matches!(hex.len(), 6 | 8))
                    .and_then(|hex| parse_color(&format!("#{hex}")))
                    .ok_or_else(invalid)?,
            ),
        };
        let mut parsed = Self {
            scope: scope.to_owned(),
            foreground,
            italic: false,
            bold: false,
            underline: false,
        };
        if let Some(font_style) = rule.get("fontStyle") {
            for word in font_style.as_str().ok_or_else(invalid)?.split_whitespace() {
                match word {
                    "italic" => parsed.italic = true,
                    "bold" => parsed.bold = true,
                    "underline" => parsed.underline = true,
                    _ => return Err(invalid()),
                }
            }
        }
        Ok(parsed)
    }

    /// The kit style. `ThemeStyle` is non-exhaustive, so it is built from its
    /// serialized form, whose field names match in every kit build.
    fn kit_style(&self) -> ThemeStyle {
        let font_style = if self.italic {
            Some("italic")
        } else if self.underline {
            Some("underline")
        } else {
            None
        };
        serde_json::from_value(serde_json::json!({
            "color": self.foreground,
            "font_style": font_style,
            "font_weight": self.bold.then_some(700),
        }))
        .expect("kit theme style deserializes")
    }
}

fn is_scope(value: &str, extra: impl Fn(u8) -> bool) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || extra(byte))
}

#[cfg(test)]
mod tests {
    use super::super::{BUILT_IN, CateTheme, KitTheme, by_id, catalog, project};
    use super::*;
    use gpui_kit::{FontStyle, FontWeight, HighlightStyle};

    fn rgba(color: Hsla) -> [u8; 4] {
        let rgba = color.to_rgb();
        [rgba.r, rgba.g, rgba.b, rgba.a].map(|value| (value * 255.0).round() as u8)
    }

    fn hex(value: &str) -> [u8; 4] {
        rgba(parse_color(value).unwrap())
    }

    fn style(kit: &KitTheme, key: &str) -> HighlightStyle {
        kit.highlight_theme.style.syntax.style(key).unwrap()
    }

    #[test]
    fn every_built_in_theme_carries_its_legacy_editor_section() {
        for (source, theme) in BUILT_IN.iter().zip(catalog()) {
            let value: Value = serde_json::from_str(source).unwrap();
            let editor = &value["editor"];
            assert_eq!(
                theme.editor.dark,
                editor["base"] == "vs-dark",
                "{}",
                theme.id
            );
            assert_eq!(
                theme.editor.colors.len(),
                editor["colors"].as_object().unwrap().len(),
                "{}",
                theme.id
            );
            assert_eq!(
                theme.editor.tokens.len(),
                editor["tokens"].as_array().unwrap().len(),
                "{}",
                theme.id
            );
            assert!(
                theme.editor.color("editor.background").is_some(),
                "{}",
                theme.id
            );
        }
        let nord = &by_id("nord").unwrap().editor;
        let comment = nord.token("comment").unwrap();
        assert_eq!(rgba(comment.foreground.unwrap()), hex("#616e88"));
        assert!(comment.italic && !comment.bold);
        assert!(nord.token("markup.heading").unwrap().bold);
    }

    #[test]
    fn themes_without_a_valid_editor_section_are_rejected() {
        let graphite = || serde_json::from_str::<Value>(BUILT_IN[0]).unwrap();
        let mut value = graphite();
        value.as_object_mut().unwrap().remove("editor");
        assert_eq!(
            CateTheme::parse(&value.to_string()).unwrap_err(),
            "theme is missing an editor palette"
        );
        let mut value = graphite();
        value["editor"]["base"] = "hc-black".into();
        assert!(CateTheme::parse(&value.to_string()).is_err());
        let mut value = graphite();
        value["editor"]["colors"]["editor.background"] = "rgb(1, 2, 3)".into();
        assert!(CateTheme::parse(&value.to_string()).is_err());
        let mut value = graphite();
        value["editor"]["tokens"][0]["foreground"] = "#6a6f7a".into();
        assert!(CateTheme::parse(&value.to_string()).is_err());
        let mut value = graphite();
        value["editor"]["tokens"][0]["fontStyle"] = "oblique".into();
        assert!(CateTheme::parse(&value.to_string()).is_err());
        let mut value = graphite();
        value["editor"].as_object_mut().unwrap().remove("tokens");
        assert!(CateTheme::parse(&value.to_string()).is_err());
    }

    #[test]
    fn projection_sets_the_kit_highlight_theme_from_the_active_theme() {
        let mut kit = KitTheme::default();
        project(by_id("nord").unwrap(), &mut kit);
        let nord = kit.highlight_theme.clone();
        let comment = style(&kit, "comment");
        assert_eq!(rgba(comment.color.unwrap()), hex("#616e88"));
        assert_eq!(comment.font_style, Some(FontStyle::Italic));
        assert_eq!(rgba(style(&kit, "keyword").color.unwrap()), hex("#81a1c1"));
        assert_eq!(
            rgba(style(&kit, "string.regex").color.unwrap()),
            hex("#ebcb8b")
        );
        let heading = style(&kit, "title");
        assert_eq!(rgba(heading.color.unwrap()), hex("#88c0d0"));
        assert_eq!(heading.font_weight, Some(FontWeight::BOLD));
        let editor = &kit.highlight_theme.style;
        assert_eq!(rgba(editor.editor_background.unwrap()), hex("#2e3440"));
        assert_eq!(rgba(editor.editor_line_number.unwrap()), hex("#4c566a"));
        assert_eq!(rgba(editor.editor_active_line.unwrap()), hex("#3b4252"));
        assert_eq!(kit.highlight_theme.name, "Nord");

        project(by_id("one-light").unwrap(), &mut kit);
        assert!(!kit.highlight_theme.appearance.is_dark());
        assert_eq!(rgba(style(&kit, "keyword").color.unwrap()), hex("#a626a4"));
        assert_eq!(
            rgba(kit.highlight_theme.style.editor_background.unwrap()),
            hex("#fafafa")
        );

        project(by_id("nord").unwrap(), &mut kit);
        assert_eq!(kit.highlight_theme, nord);
    }

    #[test]
    fn themes_without_token_rules_have_the_colors_of_the_monaco_base() {
        let mut kit = KitTheme::default();
        project(by_id("light-subtle").unwrap(), &mut kit);
        assert_eq!(rgba(style(&kit, "keyword").color.unwrap()), hex("#0000ff"));
        project(by_id("dark-neutral").unwrap(), &mut kit);
        assert_eq!(rgba(style(&kit, "keyword").color.unwrap()), hex("#569cd6"));
        assert_eq!(rgba(style(&kit, "comment").color.unwrap()), hex("#608b4e"));
        assert_eq!(kit.highlight_theme.style.syntax.style("function"), None);
        assert_eq!(
            rgba(kit.highlight_theme.style.editor_background.unwrap()),
            hex("#1c1c1c")
        );
    }
}
