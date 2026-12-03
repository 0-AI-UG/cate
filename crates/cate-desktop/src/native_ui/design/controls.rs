//! Shared controls in Cate's legacy look. They wrap GPUI Kit components,
//! whose colors follow the installed Cate theme, so views keep GPUI Kit's
//! focus, keyboard and accessibility behavior.

use super::ui_px;
use super::{
    Glyph,
    icons::LOGO,
    metrics::{RADIUS_LG, ROW_HEIGHT, TEXT_MD, TEXT_XS},
    theme::ActiveCateTheme,
};
use gpui_kit::{
    App, Div, ElementId, Hsla, IntoElement, ParentElement, Role, SharedString, Stateful, Styled,
    Svg,
    component::{
        Icon, Selectable, Sizable,
        button::{Button, ButtonVariants},
    },
    div,
    prelude::*,
    px, svg,
};

/// A Cate glyph for GPUI Kit controls (`Button::icon`, menus).
pub(in crate::native_ui) fn icon(glyph: Glyph) -> Icon {
    Icon::default().path(glyph.path())
}

/// The Cate wordmark, tinted with `color`.
pub(in crate::native_ui) fn logo(height: f32, color: Hsla) -> Svg {
    // The source viewBox is 389 x 204.
    svg()
        .path(LOGO)
        .h(px(height))
        .w(px(height * 389.0 / 204.0))
        .flex_none()
        .text_color(color)
}

/// A quiet square icon button (legacy `IconButton`): the label is its
/// tooltip and accessible name.
pub(in crate::native_ui) fn icon_button(
    id: impl Into<ElementId>,
    glyph: Glyph,
    label: impl Into<SharedString>,
) -> Button {
    let label = label.into();
    Button::new(id)
        .ghost()
        .small()
        .icon(icon(glyph))
        .tooltip(label.clone())
        .accessibility_label(label)
}

/// A bordered secondary button (legacy `Button` default variant).
pub(in crate::native_ui) fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
) -> Button {
    Button::new(id).outline().small().label(label)
}

/// The filled accent button for the primary action of a view.
pub(in crate::native_ui) fn primary_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
) -> Button {
    Button::new(id).primary().small().label(label)
}

/// The dimmed backdrop behind every modal (legacy `BACKDROP`, `bg-black/60`).
pub(in crate::native_ui) fn backdrop() -> Hsla {
    gpui_kit::hsla(0.0, 0.0, 0.0, 0.6)
}

/// The hairline around modal cards (legacy `CARD_SURFACE`, `border-white/[0.08]`).
pub(in crate::native_ui) fn dialog_border() -> Hsla {
    gpui_kit::hsla(0.0, 0.0, 1.0, 0.08)
}

/// A key cap in dialog footers (legacy `Kbd`): a quiet tinted chip.
pub(in crate::native_ui) fn kbd(key: impl Into<SharedString>, cx: &App) -> Div {
    let theme = &cx.cate().app;
    div()
        .h(ui_px(18.0))
        .min_w(ui_px(18.0))
        .px_1()
        .flex()
        .items_center()
        .justify_center()
        .rounded(ui_px(4.0))
        .bg(theme.text_primary.opacity(0.09))
        .text_size(ui_px(10.5))
        .font_weight(gpui_kit::FontWeight::MEDIUM)
        .text_color(theme.text_primary)
        .child(key.into())
}

/// A full-width navigation row (sidebar and settings navigation).
pub(in crate::native_ui) fn nav_item(
    id: impl Into<ElementId>,
    glyph: Glyph,
    label: impl Into<SharedString>,
    selected: bool,
) -> Button {
    Button::new(id)
        .ghost()
        .small()
        .w_full()
        .h(ui_px(ROW_HEIGHT))
        .icon(icon(glyph))
        .label(label)
        // Content is centered; the spacer keeps icon and label at the start.
        .child(div().flex_1())
        .selected(selected)
}

/// A small muted heading above a group of rows.
pub(in crate::native_ui) fn section_label(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .px_2()
        .pt_3()
        .pb_1()
        .text_size(ui_px(TEXT_XS))
        .text_color(cx.cate().app.text_muted)
        .child(text.into())
}

/// A rounded surface that groups related rows (settings pages, the welcome
/// picker).
pub(in crate::native_ui) fn card(cx: &App) -> Div {
    let theme = &cx.cate().app;
    div()
        .rounded(ui_px(RADIUS_LG))
        .border_1()
        .border_color(theme.border_subtle)
        .bg(theme.surface[1])
        .px_3()
        .py_2()
}

/// A settings row: label and description at the start, the control at the end.
pub(in crate::native_ui) fn setting_row(
    label: impl Into<SharedString>,
    description: Option<SharedString>,
    control: impl IntoElement,
    cx: &App,
) -> Div {
    let theme = &cx.cate().app;
    div()
        .min_h(ui_px(56.0))
        .flex()
        .items_center()
        .justify_between()
        .gap_4()
        .py_2()
        .border_b_1()
        .border_color(theme.border_subtle)
        .child(
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .child(
                    div()
                        .text_size(ui_px(TEXT_MD))
                        .text_color(theme.text_primary)
                        .child(label.into()),
                )
                .when_some(description, |column, text| {
                    column.child(
                        div()
                            .mt_0p5()
                            .text_size(ui_px(TEXT_XS))
                            .text_color(theme.text_muted)
                            .child(text),
                    )
                }),
        )
        .child(div().flex_none().child(control))
}

/// How an inline notice reads.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::native_ui) enum Tone {
    Info,
    Warning,
    Danger,
}

/// A tinted notice bar (legacy `InlineNotice`), exposed as a label.
pub(in crate::native_ui) fn inline_notice(
    id: impl Into<ElementId>,
    tone: Tone,
    message: impl Into<SharedString>,
    cx: &App,
) -> Stateful<Div> {
    let theme = &cx.cate().app;
    let message = message.into();
    let color = match tone {
        Tone::Info => theme.text_secondary,
        Tone::Warning => theme.activity_orange,
        Tone::Danger => theme.git_deleted,
    };
    let tint = match tone {
        Tone::Info => theme.hover,
        Tone::Warning | Tone::Danger => color.opacity(0.14),
    };
    div()
        .id(id)
        .role(Role::Label)
        .aria_value(message.clone())
        .flex_none()
        .flex()
        .items_center()
        .gap_2()
        .mx_3()
        .mt_2()
        .px_3()
        .py_2()
        .rounded(ui_px(super::metrics::RADIUS))
        .bg(tint)
        .text_size(ui_px(TEXT_MD))
        .text_color(color)
        .child(div().flex_1().min_w_0().child(message))
}
