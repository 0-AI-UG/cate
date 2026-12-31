use gpui_kit::{Div, Hsla, div, linear_color_stop, linear_gradient, prelude::*, relative};

/// The share of the line's length over which each end fades out.
const FADE: f32 = 0.25;
/// How much of the accent the line keeps.
const STRENGTH: f32 = 0.45;

/// The line that lights up a resize edge: thin, faint, and fading out at both
/// ends. The caller places it and gives it its length.
pub(in crate::native_ui) fn resize_line(vertical: bool, accent: Hsla) -> Div {
    let color = accent.opacity(STRENGTH);
    let clear = accent.opacity(0.0);
    // 180 degrees runs down, 90 to the right.
    let angle = if vertical { 180.0 } else { 90.0 };
    let end = |from: Hsla, to: Hsla| {
        div()
            .flex_none()
            .bg(linear_gradient(
                angle,
                linear_color_stop(from, 0.0),
                linear_color_stop(to, 1.0),
            ))
            .map(|end| {
                if vertical {
                    end.w_full().h(relative(FADE))
                } else {
                    end.h_full().w(relative(FADE))
                }
            })
    };
    div()
        .flex()
        .when(vertical, |line| line.flex_col().w(gpui_kit::px(1.0)))
        .when(!vertical, |line| line.h(gpui_kit::px(1.0)))
        .child(end(clear, color))
        .child(div().flex_1().bg(color))
        .child(end(color, clear))
}
