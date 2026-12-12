//! Cate theme tokens. Built-in themes are the pinned legacy theme files under
//! `assets/themes/` (schema 1: `app` chrome colors, the terminal palette and
//! the editor syntax palette).
//! The active theme is one GPUI global; installing it also projects the
//! tokens onto GPUI Kit's theme so stock components follow Cate's palette.

use cate_desktop::AppearancePreferences;
use gpui_kit::{
    App, Global, Hsla, Rgba, Window,
    component::{Theme as KitTheme, ThemeMode},
    px,
};
use serde_json::{Map, Value};
use std::sync::{Mutex, OnceLock};
use syntax::EditorPalette;

mod syntax;

macro_rules! built_in {
    ($($file:literal),* $(,)?) => {
        /// The shipped themes in legacy catalog order (`BUILT_IN_THEMES`).
        const BUILT_IN: &[&str] = &[$(include_str!(concat!("../../../../../assets/themes/", $file, ".json")),)*];
    };
}

built_in!(
    "graphite",
    "dark-neutral",
    "dark-cold",
    "dark-warm",
    "light-subtle",
    "dracula",
    "nord",
    "solarized-dark",
    "tokyo-night",
    "visual-studio-dark",
    "visual-studio-light",
    "one-dark-pro",
    "one-dark-pro-darker",
    "one-dark-pro-flat",
    "one-dark-pro-vivid",
    "one-light",
    "clay-light",
    "clay-dark",
    "intellij-light",
);

/// The theme id that follows the OS appearance.
pub(in crate::native_ui) const SYSTEM: &str = "system";
const DEFAULT_DARK: &str = "graphite";
const DEFAULT_LIGHT: &str = "light-subtle";

/// Every built-in theme, parsed once.
pub(in crate::native_ui) fn catalog() -> &'static [CateTheme] {
    static CATALOG: OnceLock<Vec<CateTheme>> = OnceLock::new();
    CATALOG.get_or_init(|| {
        BUILT_IN
            .iter()
            .map(|source| CateTheme::parse(source).expect("pinned built-in theme parses"))
            .collect()
    })
}

/// A parsed custom theme kept for the process, so views can hold it like a
/// built-in one. Equal themes share one entry; the list only grows by
/// themes the user imported.
fn intern(theme: CateTheme) -> &'static CateTheme {
    static CUSTOM: Mutex<Vec<&'static CateTheme>> = Mutex::new(Vec::new());
    let mut custom = CUSTOM
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(existing) = custom.iter().find(|existing| ***existing == theme) {
        return existing;
    }
    let theme: &'static CateTheme = Box::leak(Box::new(theme));
    custom.push(theme);
    theme
}

/// The custom themes `choice` imported that still parse, in import order.
fn custom(choice: &AppearancePreferences) -> impl Iterator<Item = &'static CateTheme> + '_ {
    choice
        .custom_themes
        .iter()
        .filter_map(|source| CateTheme::parse(&source.to_string()).ok())
        .map(intern)
}

/// Every theme `choice` can pick: the built-ins, then its custom themes.
pub(in crate::native_ui) fn themes(choice: &AppearancePreferences) -> Vec<&'static CateTheme> {
    catalog().iter().chain(custom(choice)).collect()
}

fn by_id(id: &str) -> Option<&'static CateTheme> {
    catalog().iter().find(|theme| theme.id == id)
}

/// A custom theme by id, else a built-in one (legacy `resolveTheme`).
fn find(choice: &AppearancePreferences, id: &str) -> Option<&'static CateTheme> {
    custom(choice)
        .find(|theme| theme.id == id)
        .or_else(|| by_id(id))
}

/// Adds the themes in an imported JSON file (one theme or an array) to
/// `choice` (legacy Appearance `handleImport`). An id another theme uses
/// gets the next free `-2`, `-3` suffix. A single invalid theme fails the
/// import; in a list, invalid entries are skipped and the first error is
/// returned beside the themes that were added.
pub(in crate::native_ui) fn import_custom_themes(
    choice: &mut AppearancePreferences,
    source: &str,
) -> Result<Option<String>, String> {
    let parsed: Value =
        serde_json::from_str(source).map_err(|error| format!("Failed to parse JSON: {error}"))?;
    let list = match parsed {
        Value::Array(list) => list,
        single => vec![single],
    };
    let mut taken: Vec<String> = themes(choice)
        .iter()
        .map(|theme| theme.id.clone())
        .collect();
    taken.push(SYSTEM.into());
    let mut added = Vec::new();
    let mut first_error = None;
    for (index, mut value) in list.iter().cloned().enumerate() {
        let theme = match CateTheme::parse(&value.to_string()) {
            Ok(theme) => theme,
            Err(error) if list.len() == 1 => return Err(error),
            Err(error) => {
                first_error.get_or_insert(format!("Theme {}: {error}", index + 1));
                continue;
            }
        };
        let mut id = theme.id.clone();
        let mut next = 2;
        while taken.contains(&id) {
            id = format!("{}-{next}", theme.id);
            next += 1;
        }
        value["id"] = Value::String(id.clone());
        value.as_object_mut().map(|theme| theme.remove("builtIn"));
        taken.push(id);
        added.push(value);
    }
    if added.is_empty() {
        return Err(first_error.unwrap_or_else(|| "The file has no themes".into()));
    }
    choice.custom_themes.extend(added);
    Ok(first_error)
}

/// Removes custom theme `id`; a choice that used it returns to its default
/// (legacy Appearance `handleDelete`).
pub(in crate::native_ui) fn remove_custom_theme(choice: &mut AppearancePreferences, id: &str) {
    choice.custom_themes.retain(|theme| theme["id"] != id);
    let defaults = AppearancePreferences::default();
    if choice.active == id {
        choice.active = SYSTEM.into();
    }
    if choice.system_dark == id {
        choice.system_dark = defaults.system_dark;
    }
    if choice.system_light == id {
        choice.system_light = defaults.system_light;
    }
}

/// Whether `id` names one of `choice`'s custom themes.
pub(in crate::native_ui) fn is_custom(choice: &AppearancePreferences, id: &str) -> bool {
    choice.custom_themes.iter().any(|theme| theme["id"] == id)
}

/// Exports the original schema JSON, including keys the native palette does
/// not interpret, with the device's built-in marker removed.
pub(in crate::native_ui) fn export_theme(
    choice: &AppearancePreferences,
    id: &str,
) -> Result<(String, Vec<u8>), String> {
    let mut source =
        if let Some(theme) = choice.custom_themes.iter().find(|theme| theme["id"] == id) {
            theme.clone()
        } else {
            let (_, source) = catalog()
                .iter()
                .zip(BUILT_IN)
                .find(|(theme, _)| theme.id == id)
                .ok_or_else(|| "The theme is unavailable.".to_owned())?;
            serde_json::from_str(source).map_err(|error| error.to_string())?
        };
    let object = source
        .as_object_mut()
        .ok_or_else(|| "The theme is unavailable.".to_owned())?;
    object.remove("builtIn");
    let stem: String = id
        .chars()
        .map(|character| match character {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '-' | '_' => character,
            _ => '_',
        })
        .collect();
    let bytes = serde_json::to_vec_pretty(&source).map_err(|error| error.to_string())?;
    Ok((format!("{stem}.cate-theme.json"), bytes))
}

/// Publishes bytes only to a new file under the chosen directory.
pub(in crate::native_ui) fn write_theme_export(
    path: &std::path::Path,
    bytes: &[u8],
) -> std::io::Result<()> {
    let parent = path.parent().filter(|parent| parent.is_absolute());
    let (Some(parent), Some(filename)) = (parent, path.file_name()) else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Choose a file for the exported theme.",
        ));
    };
    let parent = parent.canonicalize()?;
    cate_foundation::ConfinedFileWriter::open(&parent)?.publish_new_file(
        std::path::Path::new(filename),
        bytes,
        false,
    )
}

/// The theme `choice` shows while the OS appearance is `system_dark`.
/// A custom theme precedes a built-in one with its id; unknown ids fall
/// back to Graphite or Light Subtle.
pub(in crate::native_ui) fn resolve(
    choice: &AppearancePreferences,
    system_dark: bool,
) -> &'static CateTheme {
    let (id, fallback) = if choice.active != SYSTEM {
        (choice.active.as_str(), DEFAULT_DARK)
    } else if system_dark {
        (choice.system_dark.as_str(), DEFAULT_DARK)
    } else {
        (choice.system_light.as_str(), DEFAULT_LIGHT)
    };
    find(choice, id)
        .or_else(|| find(choice, fallback))
        .expect("default themes are built in")
}

/// Chrome colors, one per legacy `app` key that native views use.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::native_ui) struct Palette {
    pub surface: [Hsla; 7],
    pub titlebar: Hsla,
    pub canvas: Hsla,
    pub canvas_alt: Hsla,
    pub scrim: Hsla,
    pub grid_dot: Hsla,
    pub grid_line: Hsla,
    pub border_subtle: Hsla,
    pub border_strong: Hsla,
    pub border_focus: Hsla,
    pub text_primary: Hsla,
    pub text_secondary: Hsla,
    pub text_muted: Hsla,
    pub text_inverse: Hsla,
    pub accent: Hsla,
    pub activity_green: Hsla,
    pub activity_orange: Hsla,
    pub shadow: Hsla,
    pub shadow_focused: Hsla,
    /// A Canvas node's background (legacy `--node-bg-active`).
    pub node_active: Hsla,
    /// The overlay over an inactive Canvas node's content.
    pub node_dim: Hsla,
    pub agent: Hsla,
    pub agent_light: Hsla,
    pub scrollbar_thumb: Hsla,
    pub scrollbar_thumb_hover: Hsla,
    pub hover: Hsla,
    pub hover_strong: Hsla,
    pub git_added: Hsla,
    pub git_modified: Hsla,
    pub git_deleted: Hsla,
    pub git_untracked: Hsla,
    pub git_renamed: Hsla,
    pub panel_terminal: Hsla,
    pub panel_browser: Hsla,
    pub panel_editor: Hsla,
    pub panel_canvas: Hsla,
}

/// The terminal palette: background, foreground, cursor, selection and ANSI 0-15.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::native_ui) struct TerminalPalette {
    pub background: Hsla,
    pub foreground: Hsla,
    pub cursor: Hsla,
    pub selection: Hsla,
    pub ansi: [Hsla; 16],
}

#[derive(Clone, Debug, PartialEq)]
pub(in crate::native_ui) struct CateTheme {
    pub id: String,
    pub name: String,
    pub dark: bool,
    pub app: Palette,
    pub terminal: TerminalPalette,
    pub editor: EditorPalette,
}

impl Global for CateTheme {}

/// The active Cate theme. Views read colors from here or through GPUI Kit's
/// theme, which mirrors it.
pub(in crate::native_ui) trait ActiveCateTheme {
    fn cate(&self) -> &CateTheme;
}

impl ActiveCateTheme for App {
    fn cate(&self) -> &CateTheme {
        self.global::<CateTheme>()
    }
}

/// The user's theme choice.
struct Selected(AppearancePreferences);

impl Global for Selected {}

const ANSI_KEYS: [&str; 16] = [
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

impl CateTheme {
    /// A worktree's color: a terminal palette key (`green`, `brightCyan`)
    /// in this theme, else a literal color (legacy `worktreeColor`).
    pub fn worktree_color(&self, key: &str) -> Option<Hsla> {
        match ANSI_KEYS.iter().position(|ansi| *ansi == key) {
            Some(index) => Some(self.terminal.ansi[index]),
            None => key.starts_with('#').then(|| parse_color(key)).flatten(),
        }
    }

    /// Parses one theme file. Its `app` colors are partial overrides merged
    /// over the complete base palette of its type (Dark Warm or Light
    /// Subtle, legacy `mergeThemeApp`); unknown keys and malformed app colors
    /// are dropped. The terminal palette is required in full. Colors are hex,
    /// `rgb()`/`rgba()` or bare RGB channels, as in the legacy schema.
    pub(in crate::native_ui) fn parse(source: &str) -> Result<Self, String> {
        let value: Value =
            serde_json::from_str(source).map_err(|error| format!("theme JSON: {error}"))?;
        let root = value.as_object().ok_or("theme must be a JSON object")?;
        if root.get("version").and_then(Value::as_u64) != Some(1) {
            return Err("theme schema version must be 1".into());
        }
        let text = |key: &str| {
            root.get(key)
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty() && value.len() <= 64)
                .ok_or_else(|| format!("theme {key} must be a short string"))
        };
        let dark = match text("type")? {
            "dark" => true,
            "light" => false,
            _ => return Err("theme type must be dark or light".into()),
        };
        let mut app = base_app(dark).clone();
        for (key, color) in root
            .get("app")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            if app.contains_key(key) && color.as_str().and_then(parse_color).is_some() {
                app.insert(key.clone(), color.clone());
            }
        }
        let app = &app;
        let terminal = root
            .get("terminal")
            .and_then(Value::as_object)
            .ok_or("theme is missing a terminal palette")?;
        let editor = root
            .get("editor")
            .and_then(Value::as_object)
            .ok_or("theme is missing an editor palette")?;
        let a = |key: &str| color_at(app, "app", key);
        let t = |key: &str| color_at(terminal, "terminal", key);
        let mut ansi = [Hsla::default(); 16];
        for (slot, key) in ansi.iter_mut().zip(ANSI_KEYS) {
            *slot = t(key)?;
        }
        let foreground = t("foreground")?;
        Ok(Self {
            id: text("id")?.to_owned(),
            name: text("name")?.to_owned(),
            dark,
            app: Palette {
                surface: [
                    a("surface-0")?,
                    a("surface-1")?,
                    a("surface-2")?,
                    a("surface-3")?,
                    a("surface-4")?,
                    a("surface-5")?,
                    a("surface-6")?,
                ],
                titlebar: a("titlebar-bg")?,
                canvas: a("canvas-bg")?,
                canvas_alt: a("canvas-bg-alt")?,
                scrim: a("canvas-backdrop-scrim")?,
                grid_dot: a("grid-dot")?,
                grid_line: a("grid-line")?,
                border_subtle: a("border-subtle")?,
                border_strong: a("border-strong")?,
                border_focus: a("border-focus")?,
                text_primary: a("text-primary")?,
                text_secondary: a("text-secondary")?,
                text_muted: a("text-muted")?,
                text_inverse: a("text-inverse")?,
                accent: a("focus-blue")?,
                activity_green: a("activity-green")?,
                activity_orange: a("activity-orange")?,
                shadow: a("shadow-node")?,
                shadow_focused: a("shadow-node-focused")?,
                node_active: a("node-bg-active")?,
                node_dim: a("node-dim-overlay")?,
                agent: a("agent-rgb")?,
                agent_light: a("agent-light-rgb")?,
                scrollbar_thumb: a("scrollbar-thumb")?,
                scrollbar_thumb_hover: a("scrollbar-thumb-hover")?,
                hover: a("surface-hover")?,
                hover_strong: a("surface-hover-strong")?,
                git_added: a("git-added")?,
                git_modified: a("git-modified")?,
                git_deleted: a("git-deleted")?,
                git_untracked: a("git-untracked")?,
                git_renamed: a("git-renamed")?,
                panel_terminal: a("panel-terminal")?,
                panel_browser: a("panel-browser")?,
                panel_editor: a("panel-editor")?,
                panel_canvas: a("panel-canvas")?,
            },
            terminal: TerminalPalette {
                background: t("background")?,
                foreground,
                cursor: optional_color(terminal, "cursor")?.unwrap_or(foreground),
                selection: optional_color(terminal, "selectionBackground")?
                    .unwrap_or_else(|| foreground.opacity(0.3)),
                ansi,
            },
            editor: EditorPalette::parse(editor)?,
        })
    }
}

/// The complete app colors a theme of this type inherits (legacy
/// `BASE_DARK`/`BASE_LIGHT`, which equal Dark Warm and Light Subtle).
fn base_app(dark: bool) -> &'static Map<String, Value> {
    static BASES: OnceLock<[Map<String, Value>; 2]> = OnceLock::new();
    let bases = BASES.get_or_init(|| {
        let app = |id: &str| {
            BUILT_IN
                .iter()
                .map(|source| serde_json::from_str::<Value>(source).expect("pinned theme JSON"))
                .find(|theme| theme["id"] == id)
                .and_then(|theme| theme["app"].as_object().cloned())
                .expect("base theme is built in")
        };
        [app("dark-warm"), app("light-subtle")]
    });
    &bases[usize::from(!dark)]
}

fn color_at(map: &Map<String, Value>, group: &str, key: &str) -> Result<Hsla, String> {
    optional_color(map, key)?.ok_or_else(|| format!("theme {group}.{key} is missing"))
}

fn optional_color(map: &Map<String, Value>, key: &str) -> Result<Option<Hsla>, String> {
    map.get(key)
        .map(|value| {
            value
                .as_str()
                .and_then(parse_color)
                .ok_or_else(|| format!("theme color {key} is invalid"))
        })
        .transpose()
}

/// Parses `#rgb`, `#rrggbb`, `#rrggbbaa`, `rgb(r, g, b)`, `rgba(r, g, b, a)`
/// and bare `r g b` channels.
pub(in crate::native_ui) fn parse_color(value: &str) -> Option<Hsla> {
    let value = value.trim();
    if value.len() > 64 {
        return None;
    }
    let rgba = if let Some(hex) = value.strip_prefix('#') {
        parse_hex(hex)?
    } else if let Some(body) = value
        .strip_prefix("rgba(")
        .or_else(|| value.strip_prefix("rgb("))
    {
        let parts: Vec<&str> = body.strip_suffix(')')?.split(',').map(str::trim).collect();
        let channel = |part: &str| {
            part.parse::<f32>()
                .ok()
                .filter(|v| (0.0..=255.0).contains(v))
        };
        let alpha = match parts.len() {
            3 => 1.0,
            4 => parts[3]
                .parse::<f32>()
                .ok()
                .filter(|v| (0.0..=1.0).contains(v))?,
            _ => return None,
        };
        Rgba {
            r: channel(parts[0])? / 255.0,
            g: channel(parts[1])? / 255.0,
            b: channel(parts[2])? / 255.0,
            a: alpha,
        }
    } else {
        let parts: Vec<u8> = value
            .split_whitespace()
            .map(str::parse)
            .collect::<Result<_, _>>()
            .ok()?;
        let [r, g, b] = parts[..] else {
            return None;
        };
        Rgba {
            r: f32::from(r) / 255.0,
            g: f32::from(g) / 255.0,
            b: f32::from(b) / 255.0,
            a: 1.0,
        }
    };
    Some(rgba.into())
}

fn parse_hex(hex: &str) -> Option<Rgba> {
    if !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let digit = |index: usize, width: usize| {
        let part = &hex[index * width..index * width + width];
        let value = u8::from_str_radix(part, 16).ok()?;
        Some(if width == 1 { value * 17 } else { value })
    };
    let (width, count) = match hex.len() {
        3 => (1, 3),
        6 => (2, 3),
        8 => (2, 4),
        _ => return None,
    };
    let channel = |index| digit(index, width).map(|value| f32::from(value) / 255.0);
    Some(Rgba {
        r: channel(0)?,
        g: channel(1)?,
        b: channel(2)?,
        a: if count == 4 { channel(3)? } else { 1.0 },
    })
}

/// Installs the theme `choice` resolves to (asking the window or the
/// application for the OS appearance) and mirrors it into GPUI Kit's theme.
pub(in crate::native_ui) fn install(
    choice: AppearancePreferences,
    window: Option<&Window>,
    cx: &mut App,
) {
    let system_dark = ThemeMode::from(
        window
            .map(Window::appearance)
            .unwrap_or_else(|| cx.window_appearance()),
    )
    .is_dark();
    let theme = resolve(&choice, system_dark);
    let scale = choice.ui_scale;
    cx.set_global(Selected(choice));
    if cx
        .try_global::<CateTheme>()
        .is_some_and(|active| active.id == theme.id)
    {
        KitTheme::update(cx, |kit| scale_text(kit, scale));
        cx.refresh_windows();
        return;
    }
    let mode = if theme.dark {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    };
    if KitTheme::global(cx).mode != mode {
        KitTheme::change(mode, None, cx);
    }
    KitTheme::update(cx, |kit| {
        project(theme, kit);
        scale_text(kit, scale);
    });
    cx.set_global(theme.clone());
    cx.refresh_windows();
}

/// The theme choice in effect.
pub(in crate::native_ui) fn selected(cx: &App) -> AppearancePreferences {
    cx.try_global::<Selected>()
        .map(|selected| selected.0.clone())
        .unwrap_or_default()
}

/// Follows a system appearance change while the choice follows the system.
pub(in crate::native_ui) fn follow_system(window: &Window, cx: &mut App) {
    let choice = selected(cx);
    if choice.active == SYSTEM {
        install(choice, Some(window), cx);
    }
}

/// The device UI scale in effect, for sizes drawn in pixels outside rem
/// layout, such as terminal cells.
pub(in crate::native_ui) fn ui_scale(cx: &App) -> f32 {
    scale_of(KitTheme::global(cx))
}

fn scale_of(kit: &KitTheme) -> f32 {
    kit.font_size.as_f32() / super::metrics::TEXT_MD
}

/// The device UI scale: GPUI Kit's root sets each window's rem size from the
/// base font size, so rem-based layout and text zoom together.
fn scale_text(kit: &mut KitTheme, scale: f64) {
    let scale = if (0.8..=1.5).contains(&scale) {
        scale as f32
    } else {
        1.0
    };
    kit.font_size = px(super::metrics::TEXT_MD * scale);
    kit.mono_font_size = px(super::metrics::TEXT_MONO * scale);
}

fn project(theme: &CateTheme, kit: &mut KitTheme) {
    let p = &theme.app;
    let [s0, s1, s2, s3, s4, _, s6] = p.surface;
    let transparent = gpui_kit::transparent_black();
    let c = &mut kit.colors;
    c.background = s0;
    c.foreground = p.text_primary;
    c.border = p.border_subtle;
    c.input = p.border_strong;
    c.ring = p.border_focus;
    c.caret = p.text_primary;
    c.selection = p.accent.opacity(0.3);
    c.muted = s2;
    c.muted_foreground = p.text_muted;
    c.accent = s3;
    c.accent_foreground = p.text_primary;
    c.primary = p.accent;
    c.primary_hover = p.accent.opacity(0.9);
    c.primary_active = p.accent.opacity(0.8);
    c.primary_foreground = p.text_inverse;
    c.secondary = s2;
    c.secondary_hover = s3;
    c.secondary_active = s4;
    c.secondary_foreground = p.text_primary;
    c.danger = p.git_deleted;
    c.danger_hover = p.git_deleted.opacity(0.9);
    c.danger_active = p.git_deleted.opacity(0.8);
    c.danger_foreground = p.text_inverse;
    c.success = p.activity_green;
    c.success_hover = p.activity_green.opacity(0.9);
    c.success_active = p.activity_green.opacity(0.8);
    c.warning = p.activity_orange;
    c.warning_hover = p.activity_orange.opacity(0.9);
    c.warning_active = p.activity_orange.opacity(0.8);
    c.info = p.accent;
    c.link = p.accent;
    c.link_hover = p.text_primary;
    c.link_active = p.text_primary;
    c.list = transparent;
    c.list_even = transparent;
    c.list_hover = p.hover;
    c.list_active = p.hover_strong;
    c.list_active_border = transparent;
    c.list_head = s1;
    c.popover = s2;
    c.popover_foreground = p.text_primary;
    c.sidebar = s1;
    c.sidebar_foreground = p.text_secondary;
    c.sidebar_border = p.border_subtle;
    c.sidebar_accent = p.hover_strong;
    c.sidebar_accent_foreground = p.text_primary;
    c.sidebar_primary = p.accent;
    c.sidebar_primary_foreground = p.text_inverse;
    c.title_bar = p.titlebar;
    c.title_bar_border = p.border_subtle;
    c.status_bar = s1;
    c.status_bar_border = p.border_subtle;
    c.tab_bar = s1;
    c.tab_bar_segmented = s2;
    c.tab = transparent;
    c.tab_active = s3;
    c.tab_foreground = p.text_muted;
    c.tab_active_foreground = p.text_primary;
    c.table = transparent;
    c.table_even = transparent;
    c.table_head = s1;
    c.table_head_foreground = p.text_secondary;
    c.table_hover = p.hover;
    c.table_active = p.hover_strong;
    c.table_row_border = p.border_subtle;
    c.scrollbar = transparent;
    c.scrollbar_thumb = p.scrollbar_thumb;
    c.scrollbar_thumb_hover = p.scrollbar_thumb_hover;
    c.switch = s6;
    c.overlay = p.scrim;
    c.window_border = p.border_subtle;
    c.drag_border = p.border_focus;
    c.drop_target = p.accent.opacity(0.15);
    c.skeleton = s3;
    c.progress_bar = p.accent;
    c.slider_bar = p.accent;
    c.red = p.git_deleted;
    c.green = p.git_added;
    c.yellow = p.git_modified;
    c.blue = p.git_untracked;
    c.magenta = p.git_renamed;
    kit.radius = px(super::metrics::RADIUS);
    kit.radius_lg = px(super::metrics::RADIUS_LG);
    kit.font_size = px(super::metrics::TEXT_MD);
    kit.mono_font_size = px(super::metrics::TEXT_MONO);
    kit.shadow = false;
    kit.highlight_theme = theme.editor.highlight_theme(&theme.name);
}

#[cfg(test)]
mod legacy_contract;

#[cfg(test)]
mod legacy_desktop_main;

#[cfg(test)]
#[path = "theme/editor_legacy.rs"]
mod editor_legacy;

#[cfg(test)]
mod tests {
    use super::*;

    fn rgba(color: Hsla) -> [u8; 4] {
        let rgba = color.to_rgb();
        [rgba.r, rgba.g, rgba.b, rgba.a].map(|value| (value * 255.0).round() as u8)
    }

    fn custom_source(id: &str, surface: &str) -> Value {
        let mut source: Value = serde_json::from_str(BUILT_IN[0]).unwrap();
        source["id"] = Value::String(id.into());
        source["name"] = Value::String(format!("Custom {id}"));
        source["app"]["surface-0"] = Value::String(surface.into());
        source
    }

    #[test]
    fn an_imported_custom_theme_is_listed_selected_and_removed() {
        let mut choice = AppearancePreferences::default();
        let file = custom_source("fixture-custom", "#010203").to_string();
        assert_eq!(import_custom_themes(&mut choice, &file), Ok(None));
        assert!(is_custom(&choice, "fixture-custom"));
        assert_eq!(themes(&choice).len(), catalog().len() + 1);

        choice.active = "fixture-custom".into();
        let selected = resolve(&choice, false);
        assert_eq!(selected.id, "fixture-custom");
        assert_eq!(Some(selected.app.surface[0]), parse_color("#010203"));
        choice.active = SYSTEM.into();
        choice.system_light = "fixture-custom".into();
        assert_eq!(resolve(&choice, false).id, "fixture-custom");

        remove_custom_theme(&mut choice, "fixture-custom");
        assert!(choice.custom_themes.is_empty());
        assert_eq!(choice.system_light, "light-subtle");
        assert_eq!(resolve(&choice, false).id, "light-subtle");
    }

    #[test]
    fn exports_the_builtin_source_without_its_device_marker() {
        let (filename, bytes) =
            export_theme(&AppearancePreferences::default(), "graphite").unwrap();
        assert_eq!(filename, "graphite.cate-theme.json");
        let source: Value = serde_json::from_slice(&bytes).unwrap();
        let mut original: Value = serde_json::from_str(BUILT_IN[0]).unwrap();
        original.as_object_mut().unwrap().remove("builtIn");
        assert_eq!(source, original);
    }

    #[test]
    fn a_custom_theme_round_trips_its_source_and_cannot_suggest_a_path() {
        let mut source = custom_source("fixture/custom", "#010203");
        source["author"] = Value::String("Fixture Author".into());
        source["app"]["future-token"] = Value::String("#040506".into());
        let mut choice = AppearancePreferences::default();
        import_custom_themes(&mut choice, &source.to_string()).unwrap();
        let expected = choice.custom_themes.clone();
        choice.custom_themes[0]["builtIn"] = Value::Bool(true);

        let (filename, bytes) = export_theme(&choice, "fixture/custom").unwrap();
        assert_eq!(filename, "fixture_custom.cate-theme.json");
        let mut reimported = AppearancePreferences::default();
        import_custom_themes(&mut reimported, str::from_utf8(&bytes).unwrap()).unwrap();
        assert_eq!(reimported.custom_themes, expected);
    }

    #[test]
    fn a_theme_export_preserves_a_file_already_at_the_destination() {
        let run = cate_test_support::TestRun::new().unwrap();
        let (filename, bytes) =
            export_theme(&AppearancePreferences::default(), "graphite").unwrap();
        let path = run.root().join(filename);
        write_theme_export(&path, &bytes).unwrap();
        assert!(write_theme_export(&path, b"new contents").is_err());
        assert_eq!(std::fs::read(path).unwrap(), bytes);
    }

    #[test]
    fn importing_renames_taken_ids_and_reports_invalid_entries() {
        let mut choice = AppearancePreferences::default();
        let list = Value::Array(vec![
            custom_source("graphite", "#010203"),
            json_invalid(),
            custom_source("graphite", "#040506"),
        ]);
        let warning = import_custom_themes(&mut choice, &list.to_string()).unwrap();
        assert!(warning.unwrap().starts_with("Theme 2: "));
        let ids: Vec<_> = choice
            .custom_themes
            .iter()
            .map(|theme| theme["id"].clone())
            .collect();
        assert_eq!(ids, ["graphite-2", "graphite-3"]);
        choice.active = "graphite-3".into();
        assert_eq!(
            Some(resolve(&choice, true).app.surface[0]),
            parse_color("#040506")
        );

        let before = choice.clone();
        assert!(import_custom_themes(&mut choice, &json_invalid().to_string()).is_err());
        assert!(import_custom_themes(&mut choice, "{not json").is_err());
        assert_eq!(choice, before);
    }

    fn json_invalid() -> Value {
        let mut source = custom_source("broken", "#000000");
        source["type"] = Value::String("sepia".into());
        source
    }

    #[test]
    fn colors_parse_in_every_legacy_form() {
        assert_eq!(rgba(parse_color("#141414").unwrap()), [20, 20, 20, 255]);
        assert_eq!(rgba(parse_color("#fff").unwrap()), [255, 255, 255, 255]);
        assert_eq!(rgba(parse_color("#00000080").unwrap()), [0, 0, 0, 128]);
        assert_eq!(
            rgba(parse_color("rgba(255, 255, 255, 0.5)").unwrap()),
            [255, 255, 255, 128]
        );
        assert_eq!(rgba(parse_color("rgb(1, 2, 3)").unwrap()), [1, 2, 3, 255]);
        assert_eq!(
            rgba(parse_color("176 184 196").unwrap()),
            [176, 184, 196, 255]
        );
        for invalid in [
            "",
            "#12",
            "#gggggg",
            "red",
            "rgba(1, 2)",
            "rgba(1,2,3,2)",
            "1 2 300",
        ] {
            assert!(parse_color(invalid).is_none(), "{invalid}");
        }
    }

    #[test]
    fn worktree_colors_are_palette_keys_or_literal_colors() {
        let graphite = by_id("graphite").unwrap();
        assert_eq!(
            graphite.worktree_color("blue"),
            Some(graphite.terminal.ansi[4])
        );
        assert_eq!(
            graphite.worktree_color("brightCyan"),
            Some(graphite.terminal.ansi[14])
        );
        assert_eq!(
            rgba(graphite.worktree_color("#102030").unwrap()),
            [0x10, 0x20, 0x30, 255]
        );
        assert_eq!(graphite.worktree_color("teal"), None);
        assert_eq!(graphite.worktree_color(""), None);
    }

    #[test]
    fn built_in_themes_match_the_pinned_legacy_palettes() {
        let graphite = by_id("graphite").unwrap();
        assert_eq!((graphite.id.as_str(), graphite.dark), ("graphite", true));
        assert_eq!(rgba(graphite.app.surface[0]), [0x14, 0x14, 0x14, 255]);
        assert_eq!(rgba(graphite.app.canvas), [0x12, 0x12, 0x12, 255]);
        assert_eq!(rgba(graphite.app.text_primary), [0xec, 0xec, 0xec, 255]);
        assert_eq!(rgba(graphite.app.accent), [0xb0, 0xb8, 0xc4, 255]);
        assert_eq!(rgba(graphite.terminal.ansi[4]), [0x7f, 0x9c, 0xf0, 255]);
        let light = by_id("light-subtle").unwrap();
        assert_eq!((light.id.as_str(), light.dark), ("light-subtle", false));
        assert_eq!(rgba(light.app.surface[0]), [0xb1, 0xa6, 0x96, 255]);
        assert_eq!(rgba(light.app.text_primary), [0x1a, 0x16, 0x12, 255]);
    }

    #[test]
    fn the_catalog_holds_every_legacy_theme_and_resolves_choices() {
        let ids: Vec<_> = catalog().iter().map(|theme| theme.id.as_str()).collect();
        assert_eq!(ids.len(), 19);
        assert_eq!(
            ids[..5],
            [
                "graphite",
                "dark-neutral",
                "dark-cold",
                "dark-warm",
                "light-subtle"
            ]
        );
        assert_eq!(ids.last(), Some(&"intellij-light"));
        assert!(by_id("nord").unwrap().dark && !by_id("one-light").unwrap().dark);
        let mut choice = AppearancePreferences::default();
        assert_eq!(resolve(&choice, false).id, "graphite");
        choice.active = SYSTEM.into();
        assert_eq!(resolve(&choice, true).id, "graphite");
        assert_eq!(resolve(&choice, false).id, "light-subtle");
        choice.system_light = "one-light".into();
        assert_eq!(resolve(&choice, false).id, "one-light");
        choice.active = "dracula".into();
        assert_eq!(resolve(&choice, false).id, "dracula");
        choice.active = "removed-theme".into();
        assert_eq!(resolve(&choice, false).id, "graphite");
        choice.active = SYSTEM.into();
        choice.system_light = "removed-theme".into();
        assert_eq!(resolve(&choice, false).id, "light-subtle");
    }

    #[test]
    fn incomplete_or_foreign_themes_are_rejected() {
        let mut value: Value = serde_json::from_str(BUILT_IN[0]).unwrap();
        value["terminal"]["red"] = "url(javascript:1)".into();
        assert_eq!(
            CateTheme::parse(&value.to_string()).unwrap_err(),
            "theme color red is invalid"
        );
        let mut value: Value = serde_json::from_str(BUILT_IN[0]).unwrap();
        value["version"] = 2.into();
        assert!(CateTheme::parse(&value.to_string()).is_err());
        value["version"] = 1.into();
        value["type"] = "dim".into();
        assert!(CateTheme::parse(&value.to_string()).is_err());
    }
}

#[cfg(test)]
mod ui_scale_tests {
    use super::*;

    #[test]
    fn the_device_ui_scale_sizes_the_base_and_mono_text_within_its_range() {
        let mut kit = KitTheme::default();
        scale_text(&mut kit, 1.5);
        assert_eq!(kit.font_size, px(super::super::metrics::TEXT_MD * 1.5));
        assert_eq!(
            kit.mono_font_size,
            px(super::super::metrics::TEXT_MONO * 1.5)
        );
        scale_text(&mut kit, 3.0);
        assert_eq!(kit.font_size, px(super::super::metrics::TEXT_MD));
    }

    #[test]
    fn fixed_chrome_sizes_follow_the_device_ui_scale_through_the_rem_size() {
        let mut kit = KitTheme::default();
        scale_text(&mut kit, 1.25);
        // GPUI Kit's root uses the base text size as the window rem size.
        let scaled = super::super::ui_px(28.0).to_pixels(kit.font_size);
        assert!((f32::from(scaled) - 35.0).abs() < 1e-4);
        scale_text(&mut kit, 1.0);
        let plain = super::super::ui_px(28.0).to_pixels(kit.font_size);
        assert!((f32::from(plain) - 28.0).abs() < 1e-4);
    }

    #[test]
    fn terminal_cells_follow_the_device_ui_scale() {
        use crate::native_ui::terminal_settings::{font_size, row_height};
        let preferences = cate_desktop::TerminalPreferences::default();
        let mut kit = KitTheme::default();
        scale_text(&mut kit, 1.0);
        let plain = font_size(&preferences) * scale_of(&kit);
        scale_text(&mut kit, 1.25);
        let scaled = font_size(&preferences) * scale_of(&kit);
        assert!((scaled - plain * 1.25).abs() < 1e-4);
        assert!(row_height(scaled) > row_height(plain));
    }
}
