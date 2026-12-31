//! Legacy `SearchField`: the one search and filter frame.

use super::{ActiveCateTheme, HAIRLINE, ui_px};
use gpui_kit::{App, Div, div, prelude::*};

/// The frame around a borderless input, its glyph and what trails it.
pub(in crate::native_ui) fn search_field(focused: bool, cx: &App) -> Div {
    let theme = &cx.cate().app;
    let strong = theme.border_strong;
    div()
        .h(ui_px(32.0))
        .w_full()
        .min_w_0()
        .flex()
        .items_center()
        .gap(ui_px(8.0))
        .px(ui_px(10.0))
        .rounded(ui_px(6.0))
        .border(HAIRLINE)
        .border_color(if focused { strong } else { theme.border_subtle })
        .hover(move |field| field.border_color(strong))
        .bg(theme.surface[2])
        .text_size(ui_px(13.0))
}
