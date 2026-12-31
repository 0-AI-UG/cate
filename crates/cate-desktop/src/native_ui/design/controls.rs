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
    App, BoxShadow, Div, ElementId, Entity, Hsla, IntoElement, ParentElement, Role, SharedString,
    Stateful, Styled, Svg,
    component::{
        Icon, Sizable, Size,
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

/// Legacy's 24 point button with a 16 point glyph (sidebar header and footer).
/// The kit sizes a button's glyph from the button's size preset, so the preset
/// and the box are set apart.
pub(in crate::native_ui) fn wide_glyph(button: Button) -> Button {
    button.with_size(Size::Medium).size(ui_px(24.0)).p_0()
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
            Self::Danger => theme.git_deleted.opacity(0.26),
        };
        button.custom(
            ButtonCustomVariant::new(cx)
                .foreground(theme.text_muted)
                .hover(hover)
                .active(hover),
        )
    }
}

/// A muted 24 point button whose glyph turns primary under the pointer
/// (Electron `IconButton tone="muted"`).
pub(in crate::native_ui) fn muted_icon_button(
    id: &'static str,
    glyph: Glyph,
    label: impl Into<Tip>,
    cx: &App,
) -> Button {
    muted_button(id, id, glyph, 16.0, label, cx).size(ui_px(24.0))
}

/// As [`muted_icon_button`] with the glyph's size, for a button whose id is
/// one of many: `group` names it for the hover.
pub(in crate::native_ui) fn muted_button(
    id: impl Into<ElementId>,
    group: impl Into<SharedString>,
    glyph: Glyph,
    size: f32,
    label: impl Into<Tip>,
    cx: &App,
) -> Button {
    let theme = &cx.cate().app;
    let (group, primary) = (group.into(), theme.text_primary);
    let tip = label.into();
    Button::new(id)
        .custom(
            ButtonCustomVariant::new(cx)
                .foreground(theme.text_muted)
                .hover(theme.hover)
                .active(theme.hover_strong),
        )
        .small()
        .p_0()
        .group(group.clone())
        .child(
            div()
                .flex()
                .group_hover(group, move |mark| mark.text_color(primary))
                .child(icon(glyph).size(ui_px(size))),
        )
        .accessibility_label(tip.text())
        .tip(tip)
}

/// A bordered secondary button (legacy `Button` default variant).
pub(in crate::native_ui) fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
) -> Button {
    Button::new(id)
        .outline()
        .small()
        .border(super::HAIRLINE)
        .label(label)
}

/// The filled accent button for the primary action of a view.
pub(in crate::native_ui) fn primary_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
) -> Button {
    Button::new(id).primary().small().label(label)
}

/// The dimmed backdrop behind every modal (legacy `BACKDROP`, `bg-black/65`).
pub(in crate::native_ui) fn backdrop() -> Hsla {
    gpui_kit::hsla(0.0, 0.0, 0.0, 0.65)
}

/// The hairline around modal cards (legacy `CARD_SURFACE`, `border-white/[0.08]`).
pub(in crate::native_ui) fn dialog_border() -> Hsla {
    gpui_kit::hsla(0.0, 0.0, 1.0, 0.08)
}

/// The shadow under a modal card (legacy `CARD_SURFACE`,
/// `0 16px 48px -16px black/80`).
pub(in crate::native_ui) fn modal_shadow() -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: gpui_kit::hsla(0.0, 0.0, 0.0, 0.8),
        offset: gpui_kit::point(px(0.0), px(16.0)),
        blur_radius: px(48.0),
        spread_radius: px(-16.0),
        inset: false,
    }]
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
        .border(crate::native_ui::design::HAIRLINE)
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
        // The line under a row runs to the card's edges (legacy `-mx-3 px-3`).
        .mx(ui_px(-12.0))
        .px_3()
        .min_h(ui_px(56.0))
        .flex()
        .items_center()
        .justify_between()
        .gap_4()
        .py_2()
        .border_b(crate::native_ui::design::HAIRLINE)
        .border_color(theme.border_subtle)
        .child(
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .child(
                    div()
                        .text_size(ui_px(TEXT_MD))
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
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
