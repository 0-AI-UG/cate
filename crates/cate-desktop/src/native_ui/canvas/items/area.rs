//! An area: a quiet floor behind the panels with its header along the top.

use super::{super::WorkspaceCanvas, item_color, paper};
use crate::native_ui::design::{ActiveCateTheme, ui_px};
use cate_model::{AreaId, CanvasArea, CanvasItem};
use gpui_kit::{AnyElement, Context, FontWeight, IntoElement, Role, div, prelude::*, px};

/// The height of an area's header, in canvas units.
const HEADER: f32 = 36.0;
const RADIUS: f32 = 12.0;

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
        let color = item_color(&self.document, &item, cx);
        let rect = area.rect;
        let title = if area.title.is_empty() {
            "Untitled".to_owned()
        } else {
            area.title.clone()
        };
        let text = cx.cate().app.text_primary;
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
            .child(
                div()
                    .size(ui_px(8.0))
                    .flex_none()
                    .rounded(ui_px(3.0))
                    .bg(color),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(text)
                    .child(title.clone()),
            )
            .children(self.area_worktree_label(area, cx));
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
            .child(header)
            .into_any_element()
    }

    /// The worktree new panels in the area start in.
    fn area_worktree_label(&self, area: &CanvasArea, cx: &Context<Self>) -> Option<AnyElement> {
        let id = self.document.area_worktree(area)?;
        let name = super::super::worktree_tint::checkout_name(&self.document.worktrees[id]);
        let color = self.checkout_color(&Some(id.clone()), cx);
        Some(
            div()
                .flex_none()
                .text_color(color.unwrap_or(cx.cate().app.text_muted))
                .child(name)
                .into_any_element(),
        )
    }
}
