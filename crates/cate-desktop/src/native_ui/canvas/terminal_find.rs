use super::WorkspaceCanvas;
use crate::native_ui::{
    bind_button_action,
    terminal_session::{TerminalFind, TerminalFindState, TerminalPane, TerminalSearchAction},
    worker::Request,
};
use cate_model::PanelId;
use cate_protocol::terminal_rpc::{MAX_TERMINAL_QUERY_BYTES, SessionId, TerminalSearchDirection};
use gpui_kit::{
    AnyElement, App, Context, Entity, Focusable, IntoElement, KeyDownEvent, MouseButton, Role,
    Window,
    base::Disableable,
    component::{
        ActiveTheme, Sizable,
        button::{Button, ButtonVariants},
        input::{Input, InputEvent, InputState},
    },
    div,
    prelude::*,
};
use std::sync::Arc;

pub(super) struct TerminalFindInput {
    pub session: SessionId,
    query: Entity<InputState>,
}

impl WorkspaceCanvas {
    fn open_terminal_find(&mut self, panel: &PanelId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self
            .terminals
            .get(panel)
            .filter(|pane| pane.frame.is_some())
            .map(|pane| pane.session.id.clone())
        else {
            return;
        };
        if self
            .terminal_find
            .as_ref()
            .is_none_or(|open| open.session != session)
        {
            if !self.close_terminal_find() {
                return;
            }
            let query = cx.new(|cx| InputState::new(window, cx).placeholder("Search terminal..."));
            cx.subscribe(&query, |view, entity, event, cx| {
                if view
                    .terminal_find
                    .as_ref()
                    .is_none_or(|find| find.query != entity)
                {
                    return;
                }
                match event {
                    InputEvent::Change => cx.notify(),
                    InputEvent::PressEnter { shift, .. } => view.navigate_terminal_find(
                        if *shift {
                            TerminalSearchDirection::Previous
                        } else {
                            TerminalSearchDirection::Next
                        },
                        cx,
                    ),
                    _ => {}
                }
            })
            .detach();
            self.terminal_find = Some(TerminalFindInput { session, query });
        }
        self.terminal_focus = None;
        if let Some(find) = &self.terminal_find {
            find.query.update(cx, |input, cx| input.focus(window, cx));
        }
        cx.notify();
    }

    fn close_terminal_find(&mut self) -> bool {
        if let Some(find) = &self.terminal_find
            && self
                .requests
                .try_send(Request::TerminalSearch {
                    folder: self.folder.clone(),
                    action: TerminalSearchAction::Close(find.session.clone()),
                })
                .is_err()
        {
            return false;
        }
        self.terminal_find = None;
        true
    }

    fn dismiss_terminal_find(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(session) = self.terminal_find.as_ref().map(|find| find.session.clone()) else {
            return false;
        };
        if !self.close_terminal_find() {
            return false;
        }
        self.terminal_focus = self
            .terminals
            .get(&session.panel)
            .filter(|pane| pane.session.id == session && pane.frame.is_some())
            .map(|_| session.panel);
        self.focus.focus(window, cx);
        cx.notify();
        true
    }

    pub(super) fn terminal_find_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let modifiers = event.keystroke.modifiers;
        let search_focused = self
            .terminal_find
            .as_ref()
            .is_some_and(|find| find.query.read(cx).focus_handle(cx).is_focused(window));
        if search_focused && event.keystroke.key == "escape" {
            if self.dismiss_terminal_find(window, cx) {
                cx.stop_propagation();
            }
        } else if modifiers.platform
            && !modifiers.shift
            && !modifiers.alt
            && !modifiers.control
            && event.keystroke.key == "f"
            && let Some(panel) = self.terminal_focus.clone()
        {
            self.open_terminal_find(&panel, window, cx);
            cx.stop_propagation();
            return true;
        }
        search_focused
    }

    fn navigate_terminal_find(&self, direction: TerminalSearchDirection, cx: &App) {
        let Some(find) = &self.terminal_find else {
            return;
        };
        let Some(pane) = self.terminals.get(&find.session.panel) else {
            return;
        };
        let query = find.query.read(cx).value();
        if search_ready(pane, query.as_ref())
            && let Some(frame) = &pane.frame
        {
            let _ = self.requests.try_send(Request::TerminalSearch {
                folder: self.folder.clone(),
                action: TerminalSearchAction::Find {
                    session: find.session.clone(),
                    cursor: frame.cursor.clone(),
                    query: Arc::from(query.as_ref()),
                    direction,
                },
            });
        }
    }

    pub(super) fn current_terminal_find<'a>(
        &self,
        panel: &PanelId,
        pane: &'a TerminalPane,
        cx: &App,
    ) -> Option<&'a TerminalFind> {
        let open = self
            .terminal_find
            .as_ref()
            .filter(|open| &open.session.panel == panel)?;
        let query = open.query.read(cx).value();
        pane.find
            .as_ref()
            .filter(|find| find.query.as_ref() == query.as_ref())
    }

    pub(super) fn render_terminal_find(
        &self,
        panel: &PanelId,
        pane: &TerminalPane,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let open = self
            .terminal_find
            .as_ref()
            .filter(|open| &open.session.panel == panel)?;
        let query = open.query.read(cx).value();
        let ready = search_ready(pane, query.as_ref());
        let status = if query.len() > MAX_TERMINAL_QUERY_BYTES {
            Some("Search text is too long")
        } else {
            self.current_terminal_find(panel, pane, cx)
                .map(|find| find.state.status(pane.frame.as_deref()))
        };
        // One row under the panel's caption, as in the legacy terminal:
        // the query, then previous / next / close as small glyph buttons.
        let glyph = |id: &'static str, glyph: &'static str, label: &'static str, tip| {
            Button::new(id)
                .label(glyph)
                .accessibility_label(label)
                .tooltip(tip)
                .ghost()
                .xsmall()
        };
        let navigation = |id, glyph_text, label, tip, direction| {
            bind_button_action(
                glyph(id, glyph_text, label, tip).disabled(!ready),
                cx,
                move |view, _, cx| {
                    view.navigate_terminal_find(direction, cx);
                    cx.stop_propagation();
                },
            )
        };
        let theme = cx.theme();
        Some(
            div()
                .id("terminal-find-controls")
                .flex()
                .flex_none()
                .items_center()
                .gap_1()
                .px_2()
                .py_1()
                .bg(theme.secondary)
                .border_b_1()
                .border_color(theme.border)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(
                    div().flex_1().min_w_0().child(
                        Input::new(&open.query)
                            .id("terminal-find-query")
                            .aria_label("Terminal search text")
                            .xsmall()
                            .readonly(search_pending(pane) || pane.scrolling),
                    ),
                )
                .when_some(status, |row, status| {
                    row.child(
                        div()
                            .id("terminal-find-status")
                            .role(Role::Label)
                            .aria_value(status)
                            .flex_none()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(status),
                    )
                })
                .child(navigation(
                    "terminal-find-previous",
                    "↑",
                    "Previous Match",
                    "Previous match (Shift+Enter)",
                    TerminalSearchDirection::Previous,
                ))
                .child(navigation(
                    "terminal-find-next",
                    "↓",
                    "Next Match",
                    "Next match (Enter)",
                    TerminalSearchDirection::Next,
                ))
                .child(bind_button_action(
                    glyph(
                        "close-terminal-find",
                        "✕",
                        "Close Terminal Search",
                        "Close (Escape)",
                    ),
                    cx,
                    |view, window, cx| {
                        view.dismiss_terminal_find(window, cx);
                        cx.stop_propagation();
                    },
                ))
                .into_any_element(),
        )
    }
}

fn search_ready(pane: &TerminalPane, query: &str) -> bool {
    pane.frame.is_some()
        && !pane.failed
        && !pane.scrolling
        && !query.is_empty()
        && query.len() <= MAX_TERMINAL_QUERY_BYTES
        && !query.chars().any(char::is_control)
        && !search_pending(pane)
}

fn search_pending(pane: &TerminalPane) -> bool {
    pane.find
        .as_ref()
        .is_some_and(|find| find.state == TerminalFindState::Pending)
}
