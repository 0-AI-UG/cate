//! A note: flat paper in its color with its text, above the panels.

use super::{super::WorkspaceCanvas, item_color, paper};
use crate::native_ui::{
    design::{ActiveCateTheme, ui_px},
    settings::DEVICE_NAME,
};
use cate_model::{CanvasItem, CanvasNote, NoteId};
use gpui_kit::{
    AnyElement, BoxShadow, Context, IntoElement, Role, div, hsla, point, prelude::*, px, relative,
};

const RADIUS: f32 = 6.0;

/// The shadow flat paper casts.
fn card_shadow() -> BoxShadow {
    BoxShadow {
        color: hsla(0.0, 0.0, 0.0, 0.18),
        offset: point(px(0.0), px(1.0)),
        blur_radius: px(2.0),
        spread_radius: px(0.0),
        inset: false,
    }
}

impl WorkspaceCanvas {
    pub(super) fn render_note(
        &self,
        id: &NoteId,
        note: &CanvasNote,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let item = CanvasItem::Note {
            id: id.clone(),
            note: note.clone(),
        };
        let color = item_color(&self.document, &item, cx);
        let app = &cx.cate().app;
        let (text, muted) = (app.text_primary, app.text_muted);
        let rect = note.rect;
        let empty = note.text.is_empty();
        let shown = if empty { "Empty note" } else { &note.text };
        div()
            .id(format!("canvas-note-{}", id.as_str()))
            .role(Role::Group)
            .aria_label("Note")
            .aria_value(note.text.clone())
            .absolute()
            .left(px(rect.x as f32))
            .top(px(rect.y as f32))
            .w(px(rect.width as f32))
            .h(px(rect.height as f32))
            .flex()
            .flex_col()
            .px(ui_px(13.0))
            .py(ui_px(11.0))
            .rounded(px(RADIUS))
            .bg(paper(color, 0.22, 0.07, 0.3, cx))
            .shadow(vec![card_shadow()])
            .text_size(ui_px(13.0))
            .line_height(relative(1.5))
            .text_color(text)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .when(empty, |line| line.text_color(muted))
                    .child(shown.to_owned()),
            )
            .children(Self::note_author(note).map(|author| {
                div()
                    .flex_none()
                    .pt_1()
                    .truncate()
                    .text_size(ui_px(11.0))
                    .text_color(muted)
                    .child(author.to_owned())
            }))
            .into_any_element()
    }

    /// Who wrote the note, when that is not the person at this device.
    fn note_author(note: &CanvasNote) -> Option<&str> {
        let author = note.author.as_deref()?;
        (author != DEVICE_NAME).then_some(author)
    }
}
