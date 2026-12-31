//! The pieces the Repository dialog is built from, as Electron draws them: a
//! ghost action, a row without a box of its own, and a titled card.
use super::{
    RepositoryPane,
    design::{self, ActiveCateTheme, Glyph, HAIRLINE, ui_px},
};
use gpui_kit::{
    AnyElement, Context, ElementId, FontWeight, Hsla, IntoElement, Role, SharedString,
    base::Disableable,
    component::{
        button::{Button, ButtonCustomVariant, ButtonVariants},
        input::Input,
    },
    div,
    prelude::*,
};

/// A 28 point ghost button of an 11 point label, with its glyph before it.
pub(super) fn action(
    id: impl Into<ElementId>,
    glyph: Option<Glyph>,
    label: impl Into<SharedString>,
    disabled: bool,
    cx: &Context<RepositoryPane>,
) -> Button {
    let label = label.into();
    let color = cx.cate().app.text_secondary;
    let color = if disabled { color.opacity(0.4) } else { color };
    Button::new(id)
        .ghost()
        .h(ui_px(28.0))
        .px_2()
        .disabled(disabled)
        .accessibility_label(label.clone())
        .child(
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .text_size(ui_px(11.0))
                .text_color(color)
                .when_some(glyph, |row, glyph| {
                    row.child(design::icon(glyph).size(ui_px(14.0)).text_color(color))
                })
                .child(label),
        )
}

/// A button that is a whole row: it shows `hover` under the pointer and
/// nothing otherwise, so it never draws a box inside its card.
pub(super) fn row(id: impl Into<ElementId>, hover: Hsla, cx: &Context<RepositoryPane>) -> Button {
    let clear = gpui_kit::transparent_black();
    Button::new(id).custom(
        ButtonCustomVariant::new(cx)
            .color(clear)
            .hover(hover)
            .active(hover),
    )
}

/// The round count beside a card's title.
pub(super) fn count(count: usize, cx: &Context<RepositoryPane>) -> impl IntoElement {
    let theme = &cx.cate().app;
    div()
        .flex_none()
        .min_w(ui_px(24.0))
        .flex()
        .justify_center()
        .px_2()
        .py_0p5()
        .rounded_full()
        .bg(theme.surface[3])
        .text_size(ui_px(11.0))
        .line_height(ui_px(16.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.text_secondary)
        .child(count.to_string())
}

/// Electron's search field: 32 points high, a faint frame on surface-2.
pub(super) fn field(input: Input, cx: &Context<RepositoryPane>) -> Input {
    let theme = &cx.cate().app;
    input
        .h(ui_px(32.0))
        .bg(theme.surface[2])
        .border(HAIRLINE)
        .border_color(theme.border_subtle)
        .prefix(design::icon(Glyph::Search).text_color(theme.text_muted))
}

impl RepositoryPane {
    /// A bordered card under a header that folds it away.
    pub(super) fn section(
        &self,
        title: &'static str,
        total: usize,
        body: AnyElement,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = &cx.cate().app;
        let open = !self.folded.contains(title);
        div()
            .flex()
            .flex_col()
            .min_h_0()
            .rounded(ui_px(8.0))
            .border(HAIRLINE)
            .border_color(theme.border_subtle)
            .overflow_hidden()
            .child(
                div()
                    .id(title)
                    .role(Role::Button)
                    .aria_label(format!("{title} section"))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_4()
                    .py_3()
                    .bg(theme.surface[1])
                    .hover(|header| header.bg(theme.hover))
                    .text_size(ui_px(13.0))
                    .line_height(ui_px(20.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .cursor_pointer()
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if !view.folded.remove(title) {
                            view.folded.insert(title);
                        }
                        cx.notify();
                        cx.stop_propagation();
                    }))
                    .child(
                        design::icon(if open {
                            Glyph::ChevronDown
                        } else {
                            Glyph::ChevronRight
                        })
                        .size(ui_px(12.0)),
                    )
                    .child(div().flex_1().child(title))
                    .child(count(total, cx)),
            )
            .when(open, |card| {
                card.child(
                    div()
                        .flex()
                        .flex_col()
                        .min_h_0()
                        .border_t(HAIRLINE)
                        .border_color(theme.border_subtle)
                        .child(body),
                )
            })
            .into_any_element()
    }
}
