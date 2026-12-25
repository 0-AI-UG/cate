//! Cate's native design system: theme tokens, metrics, icons and the shared
//! controls every desktop view should build from.

mod controls;
mod dialog;
mod flyout;
mod hover;
mod icons;
mod keys;
pub(super) mod list_nav;
mod menu;
mod swatches;
mod theme;
mod tip;

pub(super) use controls::{
    Tone, backdrop, button, card, dialog_border, icon, icon_button, inline_notice, logo,
    primary_button, read_text, section_label, setting_row, whole_number,
};
pub(super) use dialog::{dialog, dialog_gave_back, dialog_has_keyboard, modal};
pub(super) use flyout::{Slide, attached, beside, popup_height};
pub(super) use hover::{Does, Due, HoverIntent, HoverPart, Leave, Next};
pub(super) use icons::{Assets, Glyph};
pub(super) use keys::{kbd, keys_of};
pub(super) use list_nav::digit_of;
pub(super) use menu::{
    At, Bar, Menu, MenuButton, MenuRow, Picked, RowIcon, active_row, close_menu, close_menu_called,
    in_field, install_menus, menu_covers, menu_open, menu_shows, select, show_choices, show_flyout,
    show_menu, show_menu_view, top_layer, update_menu,
};
#[cfg(test)]
pub(super) use swatches::palette;
pub(super) use swatches::swatches;
#[cfg(test)]
pub(super) use theme::catalog;
pub(super) use theme::{
    ActiveCateTheme, CateTheme, Palette, SYSTEM, export_theme, follow_system, import_custom_themes,
    install, is_custom, remove_custom_theme, selected, themes, ui_scale, write_theme_export,
};
pub(super) use tip::{Tip, Tipped};
#[allow(unused_imports, reason = "only the sample menus use them so far")]
pub(super) use {
    controls::slider,
    menu::{MenuList, MenuView},
};

use gpui_kit::{Bounds, Pixels, Point, Window};

/// A fixed legacy pixel size that follows the device UI scale. GPUI Kit's
/// root sets each window's rem size to the scaled base text
/// (`metrics::TEXT_MD` times `uiScale`), so `n` legacy pixels are
/// `n / TEXT_MD` rems. Use it for chrome sizes, not canvas world geometry.
pub(super) fn ui_px(pixels: f32) -> gpui_kit::Rems {
    gpui_kit::rems(pixels / metrics::TEXT_MD)
}

/// A place in an element's own points, such as an event's position, in points
/// of the window. The two differ inside the canvas world, which is drawn under
/// one scale; whatever keeps a place for later or for elsewhere keeps this.
pub(super) fn in_window(place: Point<Pixels>, window: &Window) -> Point<Pixels> {
    place * window.element_scale()
}

/// The same for an area, such as where an element is drawn.
pub(super) fn area_in_window(area: Bounds<Pixels>, window: &Window) -> Bounds<Pixels> {
    area.map(|value| value * window.element_scale())
}

/// Layout metrics from the legacy desktop (Tailwind px values).
pub(super) mod metrics {
    /// Corner radius of controls (`rounded-md`).
    pub const RADIUS: f32 = 6.0;
    /// Corner radius of cards and dialogs (`rounded-xl`).
    pub const RADIUS_LG: f32 = 12.0;
    /// Corner radius of modal cards (legacy `CARD_SURFACE`, `rounded-[10px]`).
    pub const RADIUS_DIALOG: f32 = 10.0;
    /// Where every modal card's top sits, as a fraction of the window
    /// height (legacy `DIALOG_TOP`, `pt-[12vh]`).
    pub const DIALOG_TOP: f32 = 0.12;
    /// Secondary text (`text-xs`).
    pub const TEXT_XS: f32 = 12.0;
    /// Body and control text.
    pub const TEXT_MD: f32 = 13.0;
    /// Dialog titles.
    pub const TEXT_TITLE: f32 = 13.5;
    /// Welcome tagline.
    pub const TEXT_LG: f32 = 15.0;
    /// Terminal and code text.
    pub const TEXT_MONO: f32 = 12.0;
    /// Header bars beside the window controls (`.app-header-bar`).
    pub const HEADER_HEIGHT: f32 = 36.0;
    /// Width the macOS window controls take at the top left.
    pub const WINDOW_CONTROLS_INSET: f32 = 76.0;
    /// Navigation rows in the sidebar and settings.
    pub const ROW_HEIGHT: f32 = 28.0;
}
