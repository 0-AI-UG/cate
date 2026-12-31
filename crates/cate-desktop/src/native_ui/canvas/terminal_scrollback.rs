use super::{TerminalSurface, WorkspaceCanvas};
use crate::native_ui::{
    design::ActiveCateTheme, terminal_session::TerminalScroll, worker::Request,
};
use cate_model::PanelId;
use cate_protocol::terminal_screen::{Cursor, Frame, modes};
use gpui_kit::{
    AnyElement, Context, DragMoveEvent, KeyDownEvent, MouseButton, Render, Role, ScrollEvent,
    Window, div, prelude::*, px, relative,
};
use std::cell::Cell;

impl WorkspaceCanvas {
    pub(super) fn scroll_terminal(&self, panel: &PanelId, cursor: &Cursor, action: TerminalScroll) {
        let Some(pane) = self.terminals.get(panel).filter(|pane| {
            !pane.failed
                && pane
                    .frame
                    .as_ref()
                    .is_some_and(|frame| &frame.cursor == cursor)
        }) else {
            return;
        };
        let _ = self.requests.try_send(Request::ScrollTerminal {
            folder: self.folder.clone(),
            session: pane.session.id.clone(),
            cursor: cursor.clone(),
            action,
        });
    }

    pub(super) fn terminal_wheel(
        &mut self,
        surface: &TerminalSurface,
        writable: bool,
        event: &ScrollEvent,
        cx: &mut Context<Self>,
    ) {
        let Some(grid) = surface.grid.get() else {
            return;
        };
        let modes = surface.frame.metadata.modes;
        let pointer = self
            .terminal_pointers
            .entry(surface.panel.clone())
            .or_default();
        if writable && let Some(batch) = pointer.scroll(grid, modes, event) {
            if self.requests.capacity() >= 6 {
                for mouse in batch.events() {
                    self.send_terminal_mouse(surface, mouse);
                }
            }
            cx.stop_propagation();
        } else if surface.frame.metadata.history_lines > 0
            && let Some(rows) = pointer.scroll_history(grid, modes, event)
        {
            if rows != 0 {
                self.scroll_terminal(
                    &surface.panel,
                    &surface.frame.cursor,
                    TerminalScroll::Rows(rows),
                );
            }
            cx.stop_propagation();
        }
    }

    pub(super) fn terminal_scrollback_key(&mut self, event: &KeyDownEvent) -> bool {
        let modifiers = event.keystroke.modifiers;
        if !modifiers.shift || modifiers.platform || modifiers.control || modifiers.alt {
            return false;
        }
        let action = match event.keystroke.key.as_str() {
            "pageup" => TerminalScroll::PageUp,
            "pagedown" => TerminalScroll::PageDown,
            "end" => TerminalScroll::Live,
            _ => return false,
        };
        let Some(panel) = self.terminal_focus.clone() else {
            return false;
        };
        let Some(frame) = self
            .terminals
            .get(&panel)
            .filter(|pane| !pane.failed)
            .and_then(|pane| pane.frame.as_ref())
            .filter(|frame| {
                frame.metadata.history_lines > 0 && frame.metadata.modes & modes::ALT_SCREEN == 0
            })
        else {
            return false;
        };
        let cursor = frame.cursor.clone();
        self.scroll_terminal(&panel, &cursor, action);
        true
    }
}

/// The group of a terminal's screen: its scrollbar shows while the pointer
/// is over it.
pub(super) const SCROLL_GROUP: &str = "terminal-scroll";

/// A held scrollbar thumb, with where it was taken hold of.
pub(super) struct ThumbDrag {
    panel: PanelId,
    grab: Cell<f32>,
}

impl Render for ThumbDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// The overlay scrollbar of a terminal with history (legacy xterm): where the
/// shown rows sit in it. On the live screen it shows only under the pointer;
/// scrolled back it stays. Dragging it scrolls.
pub(super) fn scroll_thumb(
    panel: &PanelId,
    frame: &Frame,
    cx: &Context<WorkspaceCanvas>,
) -> Option<AnyElement> {
    let history = frame.metadata.history_lines;
    if history == 0 || frame.metadata.modes & modes::ALT_SCREEN != 0 {
        return None;
    }
    let offset = frame.cursor.viewport;
    let (top, height) = span(offset, frame.size.rows, history)?;
    let theme = &cx.cate().app;
    let (thumb, over) = (theme.scrollbar_thumb, theme.scrollbar_thumb_hover);
    Some(
        div()
            .id("terminal-scrollback-position")
            // Only a scrolled-back view has a position to tell.
            .when(offset > 0, |bar| {
                bar.role(Role::ScrollBar)
                    .aria_label("Terminal scrollback position")
            })
            .when(offset == 0, |bar| {
                bar.opacity(0.0)
                    .group_hover(SCROLL_GROUP, |bar| bar.opacity(1.0))
            })
            .absolute()
            .right(px(2.0))
            .top(relative(top))
            .h(relative(height))
            .w(px(6.0))
            .rounded_full()
            .bg(thumb)
            .hover(move |bar| bar.bg(over))
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_drag(
                ThumbDrag {
                    panel: panel.clone(),
                    grab: Cell::new(0.0),
                },
                |drag, at, _, cx| {
                    drag.grab.set(at.y.as_f32());
                    cx.new(|_| ThumbDrag {
                        panel: drag.panel.clone(),
                        grab: Cell::new(0.0),
                    })
                },
            )
            .into_any_element(),
    )
}

impl WorkspaceCanvas {
    /// Scrolls `panel`'s screen to follow its held thumb.
    pub(super) fn terminal_thumb_drag(
        panel: PanelId,
    ) -> impl Fn(&mut Self, &DragMoveEvent<ThumbDrag>, &mut Window, &mut Context<Self>) {
        move |view, event, _, cx| {
            let drag = event.drag(cx);
            if drag.panel != panel || event.bounds.size.height <= px(0.0) {
                return;
            }
            let top = (event.event.position.y - event.bounds.origin.y).as_f32() - drag.grab.get();
            let Some(frame) = view
                .terminals
                .get(&panel)
                .and_then(|pane| pane.frame.as_ref())
            else {
                return;
            };
            let target = offset_at(
                top / event.bounds.size.height.as_f32(),
                frame.size.rows,
                frame.metadata.history_lines,
            );
            // Rows count towards the oldest.
            let rows = i32::from(target) - i32::from(frame.cursor.viewport);
            let cursor = frame.cursor.clone();
            if let Ok(rows) = i16::try_from(rows)
                && rows != 0
            {
                view.scroll_terminal(&panel, &cursor, TerminalScroll::Rows(rows));
            }
        }
    }
}

/// The thumb's top and height as fractions of the screen, for a view
/// `offset` rows above the live screen.
fn span(offset: u16, rows: u16, history: u16) -> Option<(f32, f32)> {
    if rows == 0 || history == 0 {
        return None;
    }
    let total = f32::from(rows) + f32::from(history);
    let height = (f32::from(rows) / total).max(0.05);
    let top = f32::from(history.saturating_sub(offset.min(history))) / total;
    Some((top.min(1.0 - height), height))
}

/// The rows above the live screen that put the thumb's top at `top`, a
/// fraction of the screen.
fn offset_at(top: f32, rows: u16, history: u16) -> u16 {
    let total = f32::from(rows) + f32::from(history);
    let above = (top.clamp(0.0, 1.0) * total).round() as u16;
    history.saturating_sub(above)
}

#[cfg(test)]
mod tests {
    use super::{offset_at, span};

    #[test]
    fn scroll_thumb_tracks_the_shown_rows_in_history() {
        assert_eq!(span(5, 24, 0), None);
        // The live screen sits at the bottom.
        let (top, height) = span(0, 24, 76).unwrap();
        assert!((top + height - 1.0).abs() < 1e-6);
        // The oldest rows put the thumb at the top.
        let (top, height) = span(76, 24, 76).unwrap();
        assert_eq!(top, 0.0);
        assert_eq!(height, 0.24);
        // One row back sits just above the bottom.
        let (top, height) = span(1, 24, 76).unwrap();
        assert!((top + height - 0.99).abs() < 1e-6);
        // A long history keeps the thumb visible.
        assert_eq!(span(10, 24, 60_000).unwrap().1, 0.05);
    }

    #[test]
    fn a_dragged_thumb_names_the_rows_it_points_at() {
        assert_eq!(offset_at(-0.2, 24, 76), 76);
        assert_eq!(offset_at(0.0, 24, 76), 76);
        assert_eq!(offset_at(0.5, 24, 76), 26);
        assert_eq!(offset_at(0.76, 24, 76), 0);
        assert_eq!(offset_at(1.5, 24, 76), 0);
    }
}
