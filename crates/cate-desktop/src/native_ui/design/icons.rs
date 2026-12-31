//! Embedded icons. GPUI Kit draws its default control icons from
//! `icons/<name>.svg`; Cate glyphs are pinned Lucide sources from the same
//! archive. Every file is listed in `assets/manifest.json`.

use gpui_kit::{AssetSource, Result, SharedString};
use std::borrow::Cow;

/// A panel type's glyph, the icon its definition names in the legacy desktop.
pub(in crate::native_ui) fn panel_glyph(kind: cate_model::PanelKind) -> Glyph {
    use cate_model::PanelKind;
    match kind {
        PanelKind::Terminal => Glyph::Terminal,
        PanelKind::Editor => Glyph::Folders,
        PanelKind::Browser => Glyph::Globe,
        PanelKind::Review => Glyph::GitCompare,
        PanelKind::Canvas => Glyph::Grid2x2,
        PanelKind::Surface => Glyph::Plus,
    }
}

/// The interface font: Inter, as the legacy desktop bundles it.
pub(in crate::native_ui) fn fonts() -> Vec<Cow<'static, [u8]>> {
    [
        &include_bytes!("../../../../../assets/fonts/inter/Inter-Regular.ttf")[..],
        include_bytes!("../../../../../assets/fonts/inter/Inter-Medium.ttf"),
        include_bytes!("../../../../../assets/fonts/inter/Inter-SemiBold.ttf"),
        include_bytes!("../../../../../assets/fonts/inter/Inter-Bold.ttf"),
    ]
    .map(Cow::Borrowed)
    .to_vec()
}

/// GPUI Kit's default control icons (its pinned default list, except the
/// GitHub glyph whose terms are still under review).
const DEFAULTS: &[(&str, &[u8])] = &[
    (
        "icons/a-large-small.svg",
        include_bytes!("../../../../../assets/icons/lucide/a-large-small.svg"),
    ),
    (
        "icons/arrow-down.svg",
        include_bytes!("../../../../../assets/icons/lucide/arrow-down.svg"),
    ),
    (
        "icons/arrow-left.svg",
        include_bytes!("../../../../../assets/icons/lucide/arrow-left.svg"),
    ),
    (
        "icons/arrow-right.svg",
        include_bytes!("../../../../../assets/icons/lucide/arrow-right.svg"),
    ),
    (
        "icons/arrow-up.svg",
        include_bytes!("../../../../../assets/icons/lucide/arrow-up.svg"),
    ),
    (
        "icons/asterisk.svg",
        include_bytes!("../../../../../assets/icons/lucide/asterisk.svg"),
    ),
    (
        "icons/ban.svg",
        include_bytes!("../../../../../assets/icons/lucide/ban.svg"),
    ),
    (
        "icons/battery-charging.svg",
        include_bytes!("../../../../../assets/icons/lucide/battery-charging.svg"),
    ),
    (
        "icons/battery-full.svg",
        include_bytes!("../../../../../assets/icons/lucide/battery-full.svg"),
    ),
    (
        "icons/battery-low.svg",
        include_bytes!("../../../../../assets/icons/lucide/battery-low.svg"),
    ),
    (
        "icons/battery-medium.svg",
        include_bytes!("../../../../../assets/icons/lucide/battery-medium.svg"),
    ),
    (
        "icons/battery-warning.svg",
        include_bytes!("../../../../../assets/icons/lucide/battery-warning.svg"),
    ),
    (
        "icons/battery.svg",
        include_bytes!("../../../../../assets/icons/lucide/battery.svg"),
    ),
    (
        "icons/bell.svg",
        include_bytes!("../../../../../assets/icons/lucide/bell.svg"),
    ),
    (
        "icons/book-open.svg",
        include_bytes!("../../../../../assets/icons/lucide/book-open.svg"),
    ),
    (
        "icons/bot.svg",
        include_bytes!("../../../../../assets/icons/lucide/bot.svg"),
    ),
    (
        "icons/building-2.svg",
        include_bytes!("../../../../../assets/icons/lucide/building-2.svg"),
    ),
    (
        "icons/calendar.svg",
        include_bytes!("../../../../../assets/icons/lucide/calendar.svg"),
    ),
    (
        "icons/case-sensitive.svg",
        include_bytes!("../../../../../assets/icons/lucide/case-sensitive.svg"),
    ),
    (
        "icons/chart-pie.svg",
        include_bytes!("../../../../../assets/icons/lucide/chart-pie.svg"),
    ),
    (
        "icons/check.svg",
        include_bytes!("../../../../../assets/icons/lucide/check.svg"),
    ),
    (
        "icons/chevron-down.svg",
        include_bytes!("../../../../../assets/icons/lucide/chevron-down.svg"),
    ),
    (
        "icons/chevron-left.svg",
        include_bytes!("../../../../../assets/icons/lucide/chevron-left.svg"),
    ),
    (
        "icons/chevron-right.svg",
        include_bytes!("../../../../../assets/icons/lucide/chevron-right.svg"),
    ),
    (
        "icons/chevron-up.svg",
        include_bytes!("../../../../../assets/icons/lucide/chevron-up.svg"),
    ),
    (
        "icons/chevrons-up-down.svg",
        include_bytes!("../../../../../assets/icons/lucide/chevrons-up-down.svg"),
    ),
    (
        "icons/circle-alert.svg",
        include_bytes!("../../../../../assets/icons/lucide/circle-alert.svg"),
    ),
    (
        "icons/circle-check.svg",
        include_bytes!("../../../../../assets/icons/lucide/circle-check.svg"),
    ),
    (
        "icons/circle-user.svg",
        include_bytes!("../../../../../assets/icons/lucide/circle-user.svg"),
    ),
    (
        "icons/circle-x.svg",
        include_bytes!("../../../../../assets/icons/lucide/circle-x.svg"),
    ),
    (
        "icons/close.svg",
        include_bytes!("../../../../../assets/icons/gpui-kit/close.svg"),
    ),
    (
        "icons/copy.svg",
        include_bytes!("../../../../../assets/icons/lucide/copy.svg"),
    ),
    (
        "icons/cpu.svg",
        include_bytes!("../../../../../assets/icons/lucide/cpu.svg"),
    ),
    (
        "icons/dash.svg",
        include_bytes!("../../../../../assets/icons/gpui-kit/dash.svg"),
    ),
    (
        "icons/delete.svg",
        include_bytes!("../../../../../assets/icons/lucide/delete.svg"),
    ),
    (
        "icons/ellipsis-vertical.svg",
        include_bytes!("../../../../../assets/icons/lucide/ellipsis-vertical.svg"),
    ),
    (
        "icons/ellipsis.svg",
        include_bytes!("../../../../../assets/icons/lucide/ellipsis.svg"),
    ),
    (
        "icons/external-link.svg",
        include_bytes!("../../../../../assets/icons/lucide/external-link.svg"),
    ),
    (
        "icons/eye-off.svg",
        include_bytes!("../../../../../assets/icons/lucide/eye-off.svg"),
    ),
    (
        "icons/eye.svg",
        include_bytes!("../../../../../assets/icons/lucide/eye.svg"),
    ),
    (
        "icons/file-text.svg",
        include_bytes!("../../../../../assets/icons/lucide/file-text.svg"),
    ),
    (
        "icons/file.svg",
        include_bytes!("../../../../../assets/icons/lucide/file.svg"),
    ),
    (
        "icons/folder-closed.svg",
        include_bytes!("../../../../../assets/icons/lucide/folder-closed.svg"),
    ),
    (
        "icons/folder-open.svg",
        include_bytes!("../../../../../assets/icons/lucide/folder-open.svg"),
    ),
    (
        "icons/folder.svg",
        include_bytes!("../../../../../assets/icons/lucide/folder.svg"),
    ),
    (
        "icons/frame.svg",
        include_bytes!("../../../../../assets/icons/lucide/frame.svg"),
    ),
    (
        "icons/gallery-vertical-end.svg",
        include_bytes!("../../../../../assets/icons/lucide/gallery-vertical-end.svg"),
    ),
    (
        "icons/globe.svg",
        include_bytes!("../../../../../assets/icons/lucide/globe.svg"),
    ),
    (
        "icons/hard-drive.svg",
        include_bytes!("../../../../../assets/icons/lucide/hard-drive.svg"),
    ),
    (
        "icons/heart-off.svg",
        include_bytes!("../../../../../assets/icons/lucide/heart-off.svg"),
    ),
    (
        "icons/heart.svg",
        include_bytes!("../../../../../assets/icons/lucide/heart.svg"),
    ),
    (
        "icons/inbox.svg",
        include_bytes!("../../../../../assets/icons/lucide/inbox.svg"),
    ),
    (
        "icons/info.svg",
        include_bytes!("../../../../../assets/icons/lucide/info.svg"),
    ),
    (
        "icons/inspector.svg",
        include_bytes!("../../../../../assets/icons/gpui-kit/inspector.svg"),
    ),
    (
        "icons/layout-dashboard.svg",
        include_bytes!("../../../../../assets/icons/lucide/layout-dashboard.svg"),
    ),
    (
        "icons/loader-circle.svg",
        include_bytes!("../../../../../assets/icons/lucide/loader-circle.svg"),
    ),
    (
        "icons/loader.svg",
        include_bytes!("../../../../../assets/icons/lucide/loader.svg"),
    ),
    (
        "icons/map.svg",
        include_bytes!("../../../../../assets/icons/lucide/map.svg"),
    ),
    (
        "icons/maximize.svg",
        include_bytes!("../../../../../assets/icons/lucide/maximize.svg"),
    ),
    (
        "icons/memory-stick.svg",
        include_bytes!("../../../../../assets/icons/lucide/memory-stick.svg"),
    ),
    (
        "icons/menu.svg",
        include_bytes!("../../../../../assets/icons/lucide/menu.svg"),
    ),
    (
        "icons/mic.svg",
        include_bytes!("../../../../../assets/icons/lucide/mic.svg"),
    ),
    (
        "icons/minimize.svg",
        include_bytes!("../../../../../assets/icons/lucide/minimize.svg"),
    ),
    (
        "icons/minus.svg",
        include_bytes!("../../../../../assets/icons/lucide/minus.svg"),
    ),
    (
        "icons/moon.svg",
        include_bytes!("../../../../../assets/icons/lucide/moon.svg"),
    ),
    (
        "icons/hand.svg",
        include_bytes!("../../../../../assets/icons/lucide/hand.svg"),
    ),
    (
        "icons/mouse-pointer-2.svg",
        include_bytes!("../../../../../assets/icons/lucide/mouse-pointer-2.svg"),
    ),
    (
        "icons/network.svg",
        include_bytes!("../../../../../assets/icons/lucide/network.svg"),
    ),
    (
        "icons/palette.svg",
        include_bytes!("../../../../../assets/icons/lucide/palette.svg"),
    ),
    (
        "icons/panel-bottom-open.svg",
        include_bytes!("../../../../../assets/icons/lucide/panel-bottom-open.svg"),
    ),
    (
        "icons/panel-bottom.svg",
        include_bytes!("../../../../../assets/icons/lucide/panel-bottom.svg"),
    ),
    (
        "icons/panel-left-close.svg",
        include_bytes!("../../../../../assets/icons/lucide/panel-left-close.svg"),
    ),
    (
        "icons/panel-left-open.svg",
        include_bytes!("../../../../../assets/icons/lucide/panel-left-open.svg"),
    ),
    (
        "icons/panel-left.svg",
        include_bytes!("../../../../../assets/icons/lucide/panel-left.svg"),
    ),
    (
        "icons/panel-right-close.svg",
        include_bytes!("../../../../../assets/icons/lucide/panel-right-close.svg"),
    ),
    (
        "icons/panel-right-open.svg",
        include_bytes!("../../../../../assets/icons/lucide/panel-right-open.svg"),
    ),
    (
        "icons/panel-right.svg",
        include_bytes!("../../../../../assets/icons/lucide/panel-right.svg"),
    ),
    (
        "icons/pause.svg",
        include_bytes!("../../../../../assets/icons/lucide/pause.svg"),
    ),
    (
        "icons/play.svg",
        include_bytes!("../../../../../assets/icons/lucide/play.svg"),
    ),
    (
        "icons/plus.svg",
        include_bytes!("../../../../../assets/icons/lucide/plus.svg"),
    ),
    (
        "icons/redo-2.svg",
        include_bytes!("../../../../../assets/icons/lucide/redo-2.svg"),
    ),
    (
        "icons/redo.svg",
        include_bytes!("../../../../../assets/icons/lucide/redo.svg"),
    ),
    (
        "icons/refresh-cw.svg",
        include_bytes!("../../../../../assets/icons/lucide/refresh-cw.svg"),
    ),
    (
        "icons/replace.svg",
        include_bytes!("../../../../../assets/icons/lucide/replace.svg"),
    ),
    (
        "icons/resize-corner.svg",
        include_bytes!("../../../../../assets/icons/gpui-kit/resize-corner.svg"),
    ),
    (
        "icons/rotate-cw.svg",
        include_bytes!("../../../../../assets/icons/lucide/rotate-cw.svg"),
    ),
    (
        "icons/search.svg",
        include_bytes!("../../../../../assets/icons/lucide/search.svg"),
    ),
    (
        "icons/settings-2.svg",
        include_bytes!("../../../../../assets/icons/lucide/settings-2.svg"),
    ),
    (
        "icons/settings.svg",
        include_bytes!("../../../../../assets/icons/lucide/settings.svg"),
    ),
    (
        "icons/sort-ascending.svg",
        include_bytes!("../../../../../assets/icons/gpui-kit/sort-ascending.svg"),
    ),
    (
        "icons/sort-descending.svg",
        include_bytes!("../../../../../assets/icons/gpui-kit/sort-descending.svg"),
    ),
    (
        "icons/square-terminal.svg",
        include_bytes!("../../../../../assets/icons/lucide/square-terminal.svg"),
    ),
    (
        "icons/square.svg",
        include_bytes!("../../../../../assets/icons/lucide/square.svg"),
    ),
    (
        "icons/star-fill.svg",
        include_bytes!("../../../../../assets/icons/gpui-kit/star-fill.svg"),
    ),
    (
        "icons/star-off.svg",
        include_bytes!("../../../../../assets/icons/lucide/star-off.svg"),
    ),
    (
        "icons/star.svg",
        include_bytes!("../../../../../assets/icons/lucide/star.svg"),
    ),
    (
        "icons/sun.svg",
        include_bytes!("../../../../../assets/icons/lucide/sun.svg"),
    ),
    (
        "icons/thumbs-down.svg",
        include_bytes!("../../../../../assets/icons/lucide/thumbs-down.svg"),
    ),
    (
        "icons/thumbs-up.svg",
        include_bytes!("../../../../../assets/icons/lucide/thumbs-up.svg"),
    ),
    (
        "icons/triangle-alert.svg",
        include_bytes!("../../../../../assets/icons/lucide/triangle-alert.svg"),
    ),
    (
        "icons/undo-2.svg",
        include_bytes!("../../../../../assets/icons/lucide/undo-2.svg"),
    ),
    (
        "icons/undo.svg",
        include_bytes!("../../../../../assets/icons/lucide/undo.svg"),
    ),
    (
        "icons/user.svg",
        include_bytes!("../../../../../assets/icons/lucide/user.svg"),
    ),
    (
        "icons/window-close.svg",
        include_bytes!("../../../../../assets/icons/gpui-kit/window-close.svg"),
    ),
    (
        "icons/window-maximize.svg",
        include_bytes!("../../../../../assets/icons/gpui-kit/window-maximize.svg"),
    ),
    (
        "icons/window-minimize.svg",
        include_bytes!("../../../../../assets/icons/gpui-kit/window-minimize.svg"),
    ),
    (
        "icons/window-restore.svg",
        include_bytes!("../../../../../assets/icons/gpui-kit/window-restore.svg"),
    ),
];

macro_rules! glyphs {
    ($($variant:ident => $file:literal,)*) => {
        /// Icons Cate's own chrome draws.
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub(in crate::native_ui) enum Glyph {
            $($variant,)*
        }

        impl Glyph {
            pub(in crate::native_ui) const ALL: &[Self] = &[$(Self::$variant,)*];

            pub(in crate::native_ui) fn path(self) -> &'static str {
                match self {
                    $(Self::$variant => concat!("cate/", $file, ".svg"),)*
                }
            }

            fn bytes(self) -> &'static [u8] {
                match self {
                    $(Self::$variant => include_bytes!(concat!("../../../../../assets/icons/lucide/", $file, ".svg")),)*
                }
            }
        }
    };
}

glyphs! {
    FilePlus => "file-plus",
    FolderPlus => "folder-plus",
    FileCode => "file-code",
    Code => "code",
    Braces => "braces",
    Paintbrush => "paintbrush",
    Image => "image",
    File => "file",
    Archive => "archive",
    ArrowDown => "arrow-down",
    ArrowLeft => "arrow-left",
    ArrowRight => "arrow-right",
    ArrowUp => "arrow-up",
    ArrowUpDown => "arrow-up-down",
    ArrowUpRight => "arrow-up-right",
    FolderGit2 => "folder-git-2",
    Maximize2 => "maximize-2",
    Minimize2 => "minimize-2",
    ArrowUpFromLine => "arrow-up-from-line",
    Bell => "bell",
    Bot => "bot",
    ChartNoAxes => "chart-no-axes-combined",
    Check => "check",
    ChevronDown => "chevron-down",
    ChevronLeft => "chevron-left",
    ChevronRight => "chevron-right",
    ChevronUp => "chevron-up",
    ChevronsDownUp => "chevrons-down-up",
    ChevronsUpDown => "chevrons-up-down",
    CircleAlert => "circle-alert",
    CircleCheck => "circle-check",
    CircleHelp => "circle-question-mark",
    CircleX => "circle-x",
    Clock3 => "clock-3",
    Close => "x",
    Coffee => "coffee",
    Columns2 => "columns-2",
    Copy => "copy",
    Command => "command",
    Ellipsis => "ellipsis",
    ExternalLink => "external-link",
    FileSearch => "file-search",
    FileText => "file-text",
    Files => "files",
    Folder => "folder",
    Folders => "folders",
    FolderOpen => "folder-open",
    GitBranch => "git-branch",
    GitCompare => "git-compare-arrows",
    GitFork => "git-fork",
    GitPullRequest => "git-pull-request",
    Globe => "globe",
    Grid2x2 => "grid-2x2",
    GripVertical => "grip-vertical",
    History => "rotate-ccw-clock",
    House => "house",
    Inbox => "inbox",
    Crosshair => "crosshair",
    Info => "info",
    Keyboard => "keyboard",
    Laptop => "laptop",
    Smartphone => "smartphone",
    LayoutDashboard => "layout-dashboard",
    Library => "library",
    ListFilter => "list-filter",
    Lock => "lock",
    LockOpen => "lock-open",
    Minus => "minus",
    Palette => "palette",
    PanelLeft => "panel-left",
    PanelLeftClose => "panel-left-close",
    PanelLeftOpen => "panel-left-open",
    Plus => "plus",
    Power => "power",
    Puzzle => "puzzle",
    RefreshCw => "refresh-cw",
    RotateCw => "rotate-cw",
    Search => "search",
    Server => "server",
    Settings => "settings",
    Settings2 => "settings-2",
    Download => "download",
    ShareOut => "share",
    SlidersHorizontal => "sliders-horizontal",
    Sparkles => "sparkles",
    Split => "split",
    Square => "square",
    SquareArrowOut => "square-arrow-out-up-right",
    SquareDashed => "square-dashed",
    StickyNote => "sticky-note",
    Terminal => "terminal",
    Trash2 => "trash",
    TriangleAlert => "triangle-alert",
    Undo2 => "undo-2",
    User => "user",
    Users => "users",
    Waypoints => "waypoints",
    Wifi => "wifi",
    Wrench => "wrench",
}

/// The Cate wordmark (`assets/brand/cate-logo.svg`).
pub(in crate::native_ui) const LOGO: &str = "cate/logo.svg";
const LOGO_BYTES: &[u8] = include_bytes!("../../../../../assets/brand/cate-logo.svg");

/// The application's asset source: GPUI Kit defaults and Cate glyphs.
pub(in crate::native_ui) struct Assets;

fn lookup(path: &str) -> Option<&'static [u8]> {
    if path == LOGO {
        return Some(LOGO_BYTES);
    }
    DEFAULTS
        .iter()
        .find(|(name, _)| *name == path)
        .map(|(_, bytes)| *bytes)
        .or_else(|| {
            Glyph::ALL
                .iter()
                .find(|glyph| glyph.path() == path)
                .map(|glyph| glyph.bytes())
        })
}

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(lookup(path).map(Cow::Borrowed))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let defaults = DEFAULTS.iter().map(|(name, _)| *name);
        let glyphs = Glyph::ALL.iter().map(|glyph| glyph.path());
        Ok(defaults
            .chain(glyphs)
            .chain([LOGO])
            .filter(|name| name.starts_with(path))
            .map(SharedString::from)
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::Path};

    #[test]
    fn every_icon_resolves_to_an_svg() {
        let assets = Assets;
        let listed = assets.list("").unwrap();
        assert_eq!(listed.len(), DEFAULTS.len() + Glyph::ALL.len() + 1);
        for path in &listed {
            let bytes = assets.load(path).unwrap().expect("listed asset loads");
            let head = &bytes[..bytes.len().min(64)];
            assert!(head.windows(4).any(|window| window == b"<svg"), "{path}");
        }
        assert!(assets.load("icons/check.svg").unwrap().is_some());
        assert!(assets.load("icons/github.svg").unwrap().is_none());
        assert_eq!(assets.list("cate/").unwrap().len(), Glyph::ALL.len() + 1);
    }

    /// GPUI draws nothing for a path without an asset, so the button of a
    /// misspelled or unlisted one looks empty.
    #[test]
    fn every_icon_path_named_in_the_source_is_embedded() {
        let mut folders = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("src/native_ui")];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                } else if path
                    != Path::new(env!("CARGO_MANIFEST_DIR")).join("src/native_ui/design/icons.rs")
                {
                    let source = fs::read_to_string(&path).unwrap_or_default();
                    for literal in source
                        .split('"')
                        .filter(|text| text.starts_with("icons/") && text.ends_with(".svg"))
                    {
                        assert!(lookup(literal).is_some(), "{literal} in {}", path.display());
                    }
                }
            }
        }
    }
}
