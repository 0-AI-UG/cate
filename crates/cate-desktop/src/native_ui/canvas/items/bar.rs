//! The bar above the one selected item: its colors and Delete. It is part of
//! the canvas world, as everything on it.

use super::super::WorkspaceCanvas;
use crate::native_ui::{
    bind_button_action,
    design::{ActiveCateTheme, Glyph, Tip, icon_button, swatches, ui_px},
};
use cate_model::CanvasItem;
use gpui_kit::{
    AnyElement, Context, IntoElement, MouseButton, Role, component::button::ButtonVariants, div,
    prelude::*, px,
};

const HEIGHT: f32 = 36.0;
const GAP: f32 = 8.0;

impl WorkspaceCanvas {
    /// None while something moves, is resized or is placed.
    pub(super) fn render_item_bar(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let id = self.sole_item()?;
        if self.gesture_active() || self.placement_waits() || self.editable_epoch().is_none() {
            return None;
        }
        let item = self.canvas()?.item(id)?;
        let (label, remove) = match &item {
            CanvasItem::Area { .. } => ("Area", "Delete area"),
            CanvasItem::Note { .. } => ("Note", "Delete note"),
            CanvasItem::Skill { .. } => ("Skill", "Remove from canvas"),
        };
        let view = cx.weak_entity();
        let colored = id.clone();
        let colors = self.recolors(&item).then(|| {
            let pick = move |color: Option<&'static str>, _: &mut _, cx: &mut _| {
                let _ = view.update(cx, |view: &mut Self, _| view.recolor(&colored, color));
            };
            let none = cx.cate().app.surface[5];
            let dots = swatches("item-bar-color", item.color(), Some(none), pick, cx);
            div()
                .flex()
                .items_center()
                .gap(ui_px(8.0))
                .px(ui_px(6.0))
                .children(dots)
                .child(
                    div()
                        .flex_none()
                        .w(px(1.0))
                        .h(ui_px(12.0))
                        .bg(cx.cate().app.surface[5]),
                )
        });
        let removed = id.clone();
        let remove = bind_button_action(
            icon_button("item-bar-delete", Glyph::Trash2, Tip::new(remove).top()).danger(),
            cx,
            move |view: &mut Self, window, cx| {
                // Text being written is saved first.
                view.commit_item_edit(window, cx);
                view.remove_item(&removed, window, cx);
            },
        );
        let rect = item.rect();
        Some(
            self.card(cx)
                .id("canvas-item-bar")
                .role(Role::Toolbar)
                .aria_label(label)
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                .absolute()
                .left(px(rect.x as f32))
                .top(px(rect.y as f32 - HEIGHT - GAP))
                .h(px(HEIGHT))
                .flex()
                .items_center()
                .gap(ui_px(2.0))
                .px(ui_px(4.0))
                .children(colors)
                .child(remove)
                .into_any_element(),
        )
    }
}
