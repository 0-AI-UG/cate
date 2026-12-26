//! A note: flat paper in its color with its text, above the panels.

use super::{super::WorkspaceCanvas, item_color, paper};
use crate::native_ui::{
    design::{ActiveCateTheme, ui_px},
    settings::DEVICE_NAME,
};
use cate_model::{CanvasItem, CanvasNote, NoteId, Point, RelationEnd};
use gpui_kit::{
    AnyElement, BoxShadow, Context, CursorStyle, IntoElement, MouseButton, Role, SharedString, div,
    hsla, point, prelude::*, px, relative,
};

pub(super) const RADIUS: f32 = 6.0;
/// The size of a note's text and the height of its lines.
pub(super) const TEXT: f32 = 13.0;
pub(super) const LINE: f32 = 1.5;

/// The shadow flat paper casts.
pub(super) fn card_shadow() -> BoxShadow {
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
        let key = item.id();
        let rect = self.live_item_rect(&key, note.rect);
        let field = self.note_field(&key, cx);
        let editing = field.is_some();
        let empty = note.text.is_empty();
        let shown = if empty { "Empty note" } else { &note.text };
        let text_line = field.unwrap_or_else(|| {
            div()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .when(empty, |line| line.text_color(muted))
                .child(shown.to_owned())
                .into_any_element()
        });
        let mut shadows = vec![card_shadow()];
        shadows.extend(self.item_glow(&key, cx));
        let pressed = key.clone();
        let group = SharedString::from(format!("canvas-note-{}", id.as_str()));
        div()
            .id(group.clone())
            .group(group.clone())
            .role(Role::Group)
            .aria_label("Note")
            .aria_value(note.text.clone())
            .absolute()
            .left(px(rect.x as f32))
            .top(px(rect.y as f32))
            .w(px(rect.width as f32))
            // It grows with the text that is written in it.
            .map(|card| {
                let height = px(rect.height as f32);
                if editing {
                    card.min_h(height)
                } else {
                    card.h(height)
                }
            })
            .cursor(if editing {
                CursorStyle::IBeam
            } else {
                CursorStyle::OpenHand
            })
            .occlude()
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
            .flex()
            .flex_col()
            .px(ui_px(13.0))
            .py(ui_px(11.0))
            .rounded(px(RADIUS))
            .bg(paper(color, 0.22, 0.07, 0.3, cx))
            .shadow(shadows)
            .text_size(ui_px(TEXT))
            .line_height(relative(LINE))
            .text_color(text)
            .child(text_line)
            .children(Self::note_author(note).map(|author| {
                div()
                    .flex_none()
                    .pt_1()
                    .truncate()
                    .text_size(ui_px(11.0))
                    .text_color(muted)
                    .child(author.to_owned())
            }))
            .children(self.measure_note(&key))
            .children(self.item_resize_handles(&key, rect, cx))
            .children(self.item_port(
                RelationEnd::Note { id: id.clone() },
                "Drag to a terminal or an area to give it this note",
                Point {
                    x: rect.width,
                    y: rect.height / 2.0,
                },
                Point {
                    x: rect.x + rect.width,
                    y: rect.y + rect.height / 2.0,
                },
                Some(group.clone()),
                cx,
            ))
            .into_any_element()
    }

    /// Who wrote the note, when that is not the person at this device.
    fn note_author(note: &CanvasNote) -> Option<&str> {
        let author = note.author.as_deref()?;
        (author != DEVICE_NAME).then_some(author)
    }
}
