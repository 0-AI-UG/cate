//! Writing an area's title and a note's text in place.

use super::super::WorkspaceCanvas;
use crate::native_ui::design::ui_px;
use cate_model::{
    AreaPatch, CanvasItem, CanvasItemId, CanvasItemPatch, MAX_ITEM_NAME, MAX_NOTE_TEXT, NotePatch,
    Operation, Rect,
};
use gpui_kit::{
    AnyElement, App, Bounds, Context, Entity, IntoElement, MouseButton, Pixels, PromptLevel,
    Subscription, Window, canvas,
    component::{
        Sizable,
        input::{Enter, Escape, Input, InputEvent, InputState, Textarea, TextareaState},
    },
    div,
    prelude::*,
    relative,
};
use std::{cell::Cell, rc::Rc};

/// The item whose text is being written.
pub(in super::super) struct ItemEdit {
    pub item: CanvasItemId,
    field: Field,
    /// What the text needs, in canvas points, measured as it is drawn.
    height: Rc<Cell<f64>>,
    _events: Subscription,
}

#[derive(Clone)]
enum Field {
    Title(Entity<InputState>),
    Text(Entity<TextareaState>),
}

impl Field {
    fn value(&self, cx: &App) -> String {
        match self {
            Self::Title(field) => field.read(cx).value().to_string(),
            Self::Text(field) => field.read(cx).value().to_string(),
        }
    }
}

/// What Enter does after `before`, the text up to the caret, in a list.
#[derive(Debug, PartialEq)]
enum ListLine {
    /// The next item's mark.
    Next(String),
    /// The item was left empty, which ends the list: so many characters go.
    End(usize),
}

fn continue_list(before: &str) -> Option<ListLine> {
    let line = &before[before.rfind('\n').map_or(0, |at| at + 1)..];
    let mark = line.trim_start();
    let indent = &line[..line.len() - mark.len()];
    let (mark, text) = mark.split_once(' ')?;
    let next = match mark {
        "-" | "*" => mark.to_owned(),
        _ => {
            let number = mark.strip_suffix('.')?;
            let digits = !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit());
            let number: u64 = number.parse().ok().filter(|_| digits)?;
            format!("{}.", number.checked_add(1)?)
        }
    };
    Some(if text.trim().is_empty() {
        ListLine::End(line.len())
    } else {
        ListLine::Next(format!("\n{indent}{next} "))
    })
}

/// The change an area's title makes, unless it is empty or as before.
fn renamed(title: &str, before: &str) -> Option<String> {
    let title: String = title.trim().chars().take(MAX_ITEM_NAME).collect();
    (!title.is_empty() && title != before).then_some(title)
}

impl WorkspaceCanvas {
    /// Starts writing the item's text; a skill has none.
    pub(in super::super) fn edit_item(
        &mut self,
        id: &CanvasItemId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(item) = self.canvas().and_then(|canvas| canvas.item(id)) else {
            return;
        };
        if self.editable_epoch().is_none() || self.dock_state.items.edits(id) {
            return;
        }
        let (field, events) = match item {
            CanvasItem::Area { area, .. } => {
                let field = cx.new(|cx| InputState::new(window, cx).default_value(area.title));
                let events = cx.subscribe_in(&field, window, |view, _, event, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                        view.commit_item_edit(window, cx);
                    }
                });
                field.update(cx, |field, cx| {
                    field.focus(window, cx);
                    field.select_all(window, cx);
                });
                (Field::Title(field), events)
            }
            CanvasItem::Note { note, .. } => {
                let end = note.text.len();
                let field = cx.new(|cx| {
                    TextareaState::new(window, cx)
                        .default_value(note.text)
                        .placeholder(
                            "Write a note. Connect it to a terminal to give it to the agent.",
                        )
                });
                let events = cx.subscribe_in(&field, window, |view, _, event, window, cx| {
                    match event {
                        InputEvent::Blur
                        | InputEvent::PressEnter {
                            secondary: true, ..
                        } => view.commit_item_edit(window, cx),
                        // The note grows with it.
                        InputEvent::Change => cx.notify(),
                        _ => {}
                    }
                });
                field.update(cx, |field, cx| {
                    field.focus(window, cx);
                    field.set_selected_range(end..end, cx);
                });
                (Field::Text(field), events)
            }
            CanvasItem::Skill { .. } => return,
        };
        self.terminal_focus = None;
        self.dock_state.items.editing = Some(ItemEdit {
            item: id.clone(),
            field,
            height: Rc::default(),
            _events: events,
        });
        cx.notify();
    }

    /// Saves what was written and gives the keyboard back to the canvas.
    pub(in super::super) fn commit_item_edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(edit) = self.dock_state.items.editing.take() else {
            return;
        };
        let text = edit.field.value(cx);
        if matches!(edit.field, Field::Text(_)) && text.chars().count() > MAX_NOTE_TEXT {
            // It stays in the field, so nothing written is lost.
            self.dock_state.items.editing = Some(edit);
            let message = "A note holds up to 20,000 characters. Shorten it to save it".to_owned();
            drop(window.prompt(PromptLevel::Warning, &message, None, &["OK"], cx));
            return;
        }
        let item = self.canvas().and_then(|canvas| canvas.item(&edit.item));
        let patch = match item {
            Some(CanvasItem::Area { id, area }) => {
                renamed(&text, &area.title).map(|title| CanvasItemPatch::Area {
                    id,
                    patch: AreaPatch {
                        title: Some(title),
                        ..Default::default()
                    },
                })
            }
            Some(CanvasItem::Note { id, note }) => {
                let height = edit.height.get();
                let patch = NotePatch {
                    text: (text != note.text).then_some(text),
                    rect: (height > note.rect.height).then_some(Rect {
                        height,
                        ..note.rect
                    }),
                    ..Default::default()
                };
                (patch != NotePatch::default()).then_some(CanvasItemPatch::Note { id, patch })
            }
            _ => None,
        };
        if let (Some(patch), Some(canvas)) = (patch, self.canvas.clone()) {
            self.submit_items(vec![Operation::UpdateItem { canvas, patch }]);
        }
        self.focus.focus(window, cx);
        cx.notify();
    }

    /// Escape: a title keeps its old text, a note is saved.
    fn escape_item_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let editing = self.dock_state.items.editing.as_ref();
        if editing.is_some_and(|edit| matches!(edit.field, Field::Title(_))) {
            self.dock_state.items.editing = None;
            self.focus.focus(window, cx);
            cx.notify();
        } else {
            self.commit_item_edit(window, cx);
        }
    }

    /// Enter in a note goes on with a list, or ends it.
    fn note_enter(&mut self, enter: &Enter, window: &mut Window, cx: &mut Context<Self>) {
        let editing = self.dock_state.items.editing.as_ref();
        let Some(Field::Text(field)) = editing.map(|edit| edit.field.clone()) else {
            return;
        };
        if enter.secondary || enter.shift {
            return;
        }
        let state = field.read(cx);
        let selected = state.selected_range();
        let Some(line) = state.value().get(..selected.start).and_then(continue_list) else {
            return;
        };
        cx.stop_propagation();
        field.update(cx, |field, cx| match line {
            ListLine::Next(text) => field.replace(text, window, cx),
            ListLine::End(length) => {
                field.set_selected_range(selected.start - length..selected.end, cx);
                field.replace("", window, cx);
            }
        });
    }

    /// The field in place of an area's title.
    pub(super) fn title_field(
        &self,
        item: &CanvasItemId,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let edit = self.dock_state.items.editing.as_ref()?;
        let Field::Title(field) = &edit.field else {
            return None;
        };
        (&edit.item == item).then(|| {
            div()
                .w(ui_px(240.0))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .capture_action(cx.listener(|view, _: &Escape, window, cx| {
                    cx.stop_propagation();
                    view.escape_item_edit(window, cx);
                }))
                .child(Input::new(field).xsmall().aria_label("Area title"))
                .into_any_element()
        })
    }

    /// The field in place of a note's text. A copy of the text that nobody
    /// sees makes the note as tall as it needs.
    pub(super) fn note_field(&self, item: &CanvasItemId, cx: &Context<Self>) -> Option<AnyElement> {
        let edit = self.dock_state.items.editing.as_ref()?;
        let Field::Text(field) = &edit.field else {
            return None;
        };
        (&edit.item == item).then(|| {
            // A last empty line has a height too.
            let text = format!("{}\u{200b}", field.read(cx).value());
            div()
                .relative()
                .flex_1()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .capture_action(cx.listener(|view, _: &Escape, window, cx| {
                    cx.stop_propagation();
                    view.escape_item_edit(window, cx);
                }))
                .capture_action(cx.listener(Self::note_enter))
                .child(div().invisible().child(text))
                .child(
                    div().absolute().inset_0().child(
                        Textarea::new(field)
                            .appearance(false)
                            .bordered(false)
                            .p_0()
                            .h(relative(1.0))
                            .text_size(ui_px(super::note::TEXT))
                            .line_height(relative(super::note::LINE))
                            .aria_label("Note text"),
                    ),
                )
                .into_any_element()
        })
    }

    /// Measures the note that is written in.
    pub(super) fn measure_note(&self, item: &CanvasItemId) -> Option<AnyElement> {
        let edit = self.dock_state.items.editing.as_ref()?;
        (&edit.item == item).then(|| {
            let height = Rc::clone(&edit.height);
            canvas(
                move |bounds: Bounds<Pixels>, _, _| {
                    height.set(f64::from(bounds.size.height.as_f32()));
                },
                |_, (), _, _| {},
            )
            .absolute()
            .inset_0()
            .into_any_element()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enter_goes_on_with_a_list_and_ends_it_on_an_empty_item() {
        let next = |text: &str| Some(ListLine::Next(text.into()));
        assert_eq!(continue_list("Todo\n- one"), next("\n- "));
        assert_eq!(continue_list("  * one"), next("\n  * "));
        assert_eq!(continue_list("9. nine"), next("\n10. "));
        assert_eq!(continue_list("- one\n- "), Some(ListLine::End(2)));
        for text in ["plain", "a. b", ".  x", "+1. x", ""] {
            assert_eq!(continue_list(text), None, "{text:?}");
        }
    }

    #[test]
    fn a_title_is_saved_trimmed_and_only_when_it_changed() {
        assert_eq!(renamed("  API ", "Old"), Some("API".into()));
        assert_eq!(renamed("Old ", "Old"), None);
        assert_eq!(renamed("  ", "Old"), None);
        assert_eq!(renamed(&"x".repeat(300), "Old").unwrap().len(), 200);
    }
}
