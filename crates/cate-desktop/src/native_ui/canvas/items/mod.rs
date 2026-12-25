//! What a canvas shows besides its panels: areas behind them and notes above
//! them. What an area holds follows from position and is never kept here.

mod area;
mod note;

use super::{WorkspaceCanvas, mix};
use crate::native_ui::design::ActiveCateTheme;
use cate_model::{CanvasItem, Document};
use gpui_kit::{AnyElement, App, Context, Hsla, hsla};

/// The theme color an item draws in; there always is one.
pub(super) fn item_color(document: &Document, item: &CanvasItem, cx: &App) -> Hsla {
    let theme = cx.cate();
    let key = document.item_color(item);
    key.and_then(|key| theme.worktree_color(key))
        .unwrap_or(theme.app.surface[5])
}

/// `share` of an item's color on canvas paper that is lighter by `dark` or,
/// in a light theme, by `light`.
fn paper(color: Hsla, share: f32, dark: f32, light: f32, cx: &App) -> Hsla {
    let theme = cx.cate();
    let lighter = if theme.dark { dark } else { light };
    let white = hsla(0.0, 0.0, 1.0, 1.0);
    mix(color, mix(white, theme.app.canvas, lighter), share)
}

impl WorkspaceCanvas {
    /// The areas of the shown canvas, larger ones first, so a nested area is
    /// on top.
    pub(super) fn render_areas(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(canvas) = self.canvas() else {
            return Vec::new();
        };
        let areas = cate_model::canvas::largest_first(&canvas.areas).into_iter();
        areas
            .map(|(id, area)| self.render_area(id, area, cx))
            .collect()
    }

    pub(super) fn render_notes(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(canvas) = self.canvas() else {
            return Vec::new();
        };
        let notes = canvas.notes.iter();
        notes
            .map(|(id, note)| self.render_note(id, note, cx))
            .collect()
    }
}
