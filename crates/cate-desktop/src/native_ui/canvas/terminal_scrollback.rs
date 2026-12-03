use super::{TerminalSurface, WorkspaceCanvas};
use crate::native_ui::{
    design::ActiveCateTheme, terminal_session::TerminalScroll, terminal_settings, worker::Request,
};
use cate_model::PanelId;
use cate_protocol::terminal_screen::{Cursor, Frame, modes};
use gpui_kit::{
    AnyElement, Context, KeyDownEvent, Role, ScrollDelta, ScrollEvent, div, point, prelude::*, px,
    relative,
};

impl WorkspaceCanvas {
    fn scroll_terminal(
        &mut self,
        panel: &PanelId,
        cursor: &Cursor,
        action: TerminalScroll,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.terminals.get(panel).filter(|pane| {
            !pane.failed
                && pane
                    .frame
                    .as_ref()
                    .is_some_and(|frame| &frame.cursor == cursor)
        }) else {
            return;
        };
        if self
            .requests
            .try_send(Request::ScrollTerminal {
                folder: self.folder.clone(),
                session: pane.session.id.clone(),
                cursor: cursor.clone(),
                action,
            })
            .is_ok()
            && self
                .terminal_selection
                .as_ref()
                .is_some_and(|selection| selection.panel() == panel)
        {
            self.clear_terminal_selection();
            cx.notify();
        }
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
        let event = &scaled(event, terminal_settings::scroll_speed(cx));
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
                    cx,
                );
            }
            cx.stop_propagation();
        }
    }

    pub(super) fn terminal_scrollback_key(
        &mut self,
        event: &KeyDownEvent,
        cx: &mut Context<Self>,
    ) -> bool {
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
        self.scroll_terminal(&panel, &cursor, action, cx);
        true
    }
}

/// The overlay scrollbar of a scrolled-back terminal: where the shown rows
/// sit in the retained history. The live screen shows none, as macOS
/// overlay scrollbars hide at rest.
pub(super) fn scroll_thumb(frame: &Frame, cx: &Context<WorkspaceCanvas>) -> Option<AnyElement> {
    let (top, height) = thumb_span(
        frame.cursor.viewport,
        frame.size.rows,
        frame.metadata.history_lines,
    )?;
    let color = cx.cate().app.text_muted;
    Some(
        div()
            .id("terminal-scrollback-position")
            .role(Role::ScrollBar)
            .aria_label("Terminal scrollback position")
            .absolute()
            .right(px(2.0))
            .top(relative(top))
            .h(relative(height))
            .w(px(6.0))
            .rounded_full()
            .bg(color.opacity(0.5))
            .into_any_element(),
    )
}

/// The thumb's top and height as fractions of the screen, for a view
/// `offset` rows above the live screen.
/// The wheel `event` with its delta scaled by the scroll speed setting.
fn scaled(event: &ScrollEvent, speed: f32) -> ScrollEvent {
    ScrollEvent {
        delta: match event.delta {
            ScrollDelta::Lines(lines) => {
                ScrollDelta::Lines(point(lines.x * speed, lines.y * speed))
            }
            ScrollDelta::Pixels(pixels) => {
                ScrollDelta::Pixels(point(pixels.x * speed, pixels.y * speed))
            }
        },
        ..event.clone()
    }
}

fn thumb_span(offset: u16, rows: u16, history: u16) -> Option<(f32, f32)> {
    if offset == 0 || rows == 0 || history == 0 {
        return None;
    }
    let total = f32::from(rows) + f32::from(history);
    let height = (f32::from(rows) / total).max(0.05);
    let top = f32::from(history.saturating_sub(offset.min(history))) / total;
    Some((top.min(1.0 - height), height))
}

#[cfg(test)]
mod tests {
    use super::thumb_span;

    #[test]
    fn scroll_thumb_tracks_the_shown_rows_in_history() {
        assert_eq!(thumb_span(0, 24, 100), None);
        assert_eq!(thumb_span(5, 24, 0), None);
        // The oldest rows put the thumb at the top.
        let (top, height) = thumb_span(76, 24, 76).unwrap();
        assert_eq!(top, 0.0);
        assert_eq!(height, 0.24);
        // One row back sits just above the bottom.
        let (top, height) = thumb_span(1, 24, 76).unwrap();
        assert!((top + height - 0.99).abs() < 1e-6);
        // A long history keeps the thumb visible.
        assert_eq!(thumb_span(10, 24, 60_000).unwrap().1, 0.05);
    }
}
