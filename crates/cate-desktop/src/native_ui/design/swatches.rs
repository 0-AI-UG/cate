//! The colors of the worktree palette to pick from (Electron
//! `ColorSwatches`), in a menu row, a list row or a bar.

use super::{ActiveCateTheme, ui_px};
use cate_model::WORKTREE_COLORS;
use gpui_kit::{App, Div, Hsla, MouseButton, Role, Stateful, Window, div, prelude::*};
use std::rc::Rc;

/// The palette keys whose colors differ in the theme, in palette order
/// (legacy `worktreePalette`).
pub(in crate::native_ui) fn palette(
    resolve: impl Fn(&str) -> Option<Hsla>,
) -> Vec<(&'static str, Hsla)> {
    let mut seen: Vec<Hsla> = Vec::new();
    WORKTREE_COLORS
        .into_iter()
        .filter_map(|key| {
            let color = resolve(key)?;
            if seen.contains(&color) {
                return None;
            }
            seen.push(color);
            Some((key, color))
        })
        .collect()
}

/// One dot for each color, named by its key, with `current` outlined.
/// `default` is the color of a first dot that picks none.
pub(in crate::native_ui) fn swatches(
    id: &str,
    current: Option<&str>,
    default: Option<Hsla>,
    pick: impl Fn(Option<&'static str>, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Vec<Stateful<Div>> {
    let (ring, text) = (cx.cate().app.border_focus, cx.cate().app.text_primary);
    let pick = Rc::new(pick);
    let none = default.map(|color| (None, color));
    let colors = palette(|key| cx.cate().worktree_color(key));
    let colors = colors.into_iter().map(|(key, color)| (Some(key), color));
    none.into_iter()
        .chain(colors)
        .map(|(key, color)| {
            let pick = Rc::clone(&pick);
            div()
                .id(format!("{id}-{}", key.unwrap_or("default")))
                .role(Role::Button)
                .aria_label(key.unwrap_or("Default"))
                .aria_selected(key == current)
                // In the Tab order; Return and Space press it.
                .tab_index(0)
                .focus_visible(move |style| style.border_1().border_color(ring))
                .size(ui_px(14.0))
                .flex_none()
                .rounded_full()
                .cursor_pointer()
                .bg(color)
                .when(key == current, |dot| dot.border_2().border_color(text))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    pick(key, window, cx);
                })
        })
        .collect()
}
