use super::WorkspaceCanvas;
use crate::native_ui::design::{ActiveCateTheme, ui_px};
use gpui_kit::{AnyElement, Context, IntoElement, MouseButton, Role, div, prelude::*};

impl WorkspaceCanvas {
    /// The zoom card's percent (legacy): a click eases the zoom back to
    /// 100%. Its accessible value is the shown percent.
    pub(super) fn zoom_button(&self, cx: &Context<Self>) -> AnyElement {
        let theme = &cx.cate().app;
        let percent = format!("{}%", (self.zoom * 100.0).round());
        let hover = theme.hover;
        div()
            .id("canvas-reset-zoom")
            .role(Role::Button)
            .aria_label("Reset Zoom")
            .aria_value(percent.clone())
            .flex_none()
            .min_w(ui_px(40.0))
            .h(ui_px(24.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded_md()
            .text_xs()
            .text_color(theme.text_muted)
            .cursor_pointer()
            .hover(move |button| button.bg(hover))
            .tooltip(|window, cx| {
                gpui_kit::component::tooltip::Tooltip::new("Reset zoom").build(window, cx)
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|view, _, window, cx| view.set_zoom(1.0, window, cx)))
            .child(percent)
            .into_any_element()
    }
}
