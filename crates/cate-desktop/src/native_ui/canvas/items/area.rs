//! An area: a quiet floor behind the panels with its header along the top.

use super::{super::WorkspaceCanvas, item_color, paper};
use crate::native_ui::design::{ActiveCateTheme, ui_px};
use cate_model::{AreaId, CanvasArea, CanvasItem};
use gpui_kit::{
    AnyElement, Context, CursorStyle, FontWeight, IntoElement, MouseButton, Role, div, prelude::*,
    px,
};

/// The height of an area's header, in canvas units.
const HEADER: f32 = 36.0;
const RADIUS: f32 = 12.0;

/// An area without a title says so.
pub(in super::super) fn shown_title(area: &CanvasArea) -> &str {
    if area.title.is_empty() {
        "Untitled"
    } else {
        &area.title
    }
}

impl WorkspaceCanvas {
    pub(super) fn render_area(
        &self,
        id: &AreaId,
        area: &CanvasArea,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let item = CanvasItem::Area {
            id: id.clone(),
            area: area.clone(),
        };
        let key = item.id();
        // A worktree the switch's menu points at tints the area.
        let color = match self.previewed_worktree(id, cx) {
            Some(worktree) => self.checkout_color(&Some(worktree), cx),
            None => None,
        };
        let color = color.unwrap_or_else(|| item_color(&self.document, &item, cx));
        let rect = self.live_item_rect(&key, area.rect);
        let title = shown_title(area).to_owned();
        let text = cx.cate().app.text_primary;
        let name = self.title_field(&key, cx).unwrap_or_else(|| {
            div()
                .min_w_0()
                .truncate()
                .font_weight(FontWeight::MEDIUM)
                .text_color(text)
                .child(title.clone())
                .into_any_element()
        });
        let pressed = key.clone();
        let header = div()
            .h(ui_px(HEADER))
            .flex()
            .items_center()
            .gap(ui_px(10.0))
            .overflow_hidden()
            .whitespace_nowrap()
            .pl(ui_px(14.0))
            .pr(ui_px(12.0))
            .text_size(ui_px(12.0))
            .cursor(CursorStyle::OpenHand)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, event, window, cx| {
                    view.press_item(&pressed, None, event, window, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |view, event, window, cx| {
                    view.open_item_menu(&item, event, window, cx);
                }),
            )
            .child(
                div()
                    .size(ui_px(8.0))
                    .flex_none()
                    .rounded(ui_px(3.0))
                    .bg(color),
            )
            .child(name)
            .children(self.area_worktree_switch(id, self.document.area_worktree(area), cx))
            .child(div().flex_1())
            .children(self.area_agents(id, cx));
        div()
            .id(format!("canvas-area-{}", id.as_str()))
            .role(Role::Group)
            .aria_label(format!("Area {title}"))
            .absolute()
            .left(px(rect.x as f32))
            .top(px(rect.y as f32))
            .w(px(rect.width as f32))
            .h(px(rect.height as f32))
            .rounded(px(RADIUS))
            .border_1()
            .border_color(color.opacity(0.3))
            // What is behind it shows through.
            .bg(paper(color, 0.1, 0.03, 0.14, cx).opacity(0.7))
            .shadow(self.item_glow(&key, cx))
            .child(header)
            .children(self.item_resize_handles(&key, rect, cx))
            .into_any_element()
    }
}
