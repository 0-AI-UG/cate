//! Shared controls in Cate's legacy look. They wrap GPUI Kit components,
//! whose colors follow the installed Cate theme, so views keep GPUI Kit's
//! focus, keyboard and accessibility behavior.

use super::ui_px;
use super::{
    Glyph,
    icons::LOGO,
    metrics::{RADIUS_LG, TEXT_MD, TEXT_XS},
    theme::ActiveCateTheme,
    tip::{Tip, Tipped},
};
use gpui_kit::{
    App, Div, ElementId, Entity, Hsla, IntoElement, ParentElement, Role, SharedString, Stateful,
    Styled, Svg,
    component::{
        Icon, Sizable,
        button::{Button, ButtonCustomVariant, ButtonVariants},
        slider::{Slider, SliderState},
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

/// A quiet square icon button (Electron `IconButton`): the label is its hover
/// label and accessible name.
pub(in crate::native_ui) fn icon_button(
    id: impl Into<ElementId>,
    glyph: Glyph,
    label: impl Into<Tip>,
) -> Button {
    let tip = label.into();
    Button::new(id)
        .ghost()
        .small()
        .icon(icon(glyph))
        .accessibility_label(tip.text())
        .tip(tip)
}

/// How an icon button looks beside what it belongs to (Electron
/// `IconButtonTone`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::native_ui) enum Tone {
    /// Closes or dismisses something, or is only at hand.
    Muted,
    /// Takes something away.
    Danger,
}

impl Tone {
    pub fn of(self, button: Button, cx: &App) -> Button {
        let theme = &cx.cate().app;
        let hover = match self {
            Self::Muted => theme.hover,
            Self::Danger => theme.git_deleted.opacity(0.15),
        };
        button.custom(
            ButtonCustomVariant::new(cx)
                .foreground(theme.text_muted)
                .hover(hover)
                .active(hover),
        )
    }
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

/// Text an assistive tool reads. GPUI does not expose bare text.
pub(in crate::native_ui) fn read_text(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
) -> Stateful<Div> {
    let text = text.into();
    div()
        .id(id)
        .role(Role::Label)
        .aria_value(text.clone())
        .child(text)
}

/// A slider named `name`, like its row, with its value in words before the
/// track (Electron `Slider`).
#[allow(
    dead_code,
    reason = "the settings that Electron shows with a slider are still to come"
)]
pub(in crate::native_ui) fn slider(
    state: &Entity<SliderState>,
    name: impl Into<SharedString>,
    shown: impl Into<SharedString>,
    cx: &App,
) -> Div {
    div()
        .flex()
        .items_center()
        .gap_3()
        .child(
            read_text(("slider-value", state.entity_id()), shown)
                .min_w(ui_px(56.0))
                .text_right()
                .text_size(ui_px(TEXT_XS))
                .text_color(cx.cate().app.text_secondary),
        )
        .child(
            Slider::new(state)
                .accessibility_label(name)
                .w(ui_px(144.0))
                .flex_none(),
        )
}

/// What was typed into a field for whole numbers, rounded (Electron
/// `NumberInput`).
pub(in crate::native_ui) fn whole_number(typed: &str) -> Option<u64> {
    let number = typed.trim().parse::<f64>().ok()?.round();
    // Everything these fields count is far smaller.
    (0.0..=f64::from(u32::MAX))
        .contains(&number)
        .then_some(number as u64)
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

/// A tinted notice bar (legacy `InlineNotice`), exposed as a label.
pub(in crate::native_ui) fn inline_notice(
    id: impl Into<ElementId>,
    message: impl Into<SharedString>,
    cx: &App,
) -> Stateful<Div> {
    let theme = &cx.cate().app;
    let message = message.into();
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
        .bg(theme.hover)
        .text_size(ui_px(TEXT_MD))
        .text_color(theme.text_secondary)
        .child(div().flex_1().min_w_0().child(message))
}
