//! The mouse for `MOUSE_PAGE` and what a page shows outside its picture for
//! `PAGE_STATE`.
use super::{LivePage, LoopbackRenderer, RenderEnvironment};
use cate_protocol::browser_host::{
    PageKeyModifiers, PageMouse, PageMouseAction, PageMouseButton, PageState, ProbeFrameStatus,
};
use servo::{
    Code, Cursor, InputEvent, Key, KeyState, KeyboardEvent, Location, Modifiers, MouseButton,
    MouseButtonAction, MouseButtonEvent, MouseLeftViewportEvent, MouseMoveEvent, NamedKey, WebView,
};
use std::time::{Duration, Instant};

impl RenderEnvironment {
    /// Servo gives a mouse or wheel event the modifiers of the last key event
    /// of any page. This presses and releases modifier keys until they are
    /// `wanted`, as a person's keys do.
    pub(super) fn hold(&self, view: &WebView, wanted: Modifiers) {
        for (modifier, key, code) in [
            (Modifiers::SHIFT, NamedKey::Shift, Code::ShiftLeft),
            (Modifiers::CONTROL, NamedKey::Control, Code::ControlLeft),
            (Modifiers::ALT, NamedKey::Alt, Code::AltLeft),
            (Modifiers::META, NamedKey::Meta, Code::MetaLeft),
        ] {
            let held = self.modifiers.get();
            let state = match (held.contains(modifier), wanted.contains(modifier)) {
                (false, true) => KeyState::Down,
                (true, false) => KeyState::Up,
                _ => continue,
            };
            let now = held ^ modifier;
            view.notify_input_event(InputEvent::Keyboard(KeyboardEvent::new_without_event(
                state,
                Key::Named(key),
                code,
                Location::Left,
                now,
                false,
                false,
            )));
            self.modifiers.set(now);
        }
    }
}

/// A page handles its input with its next frame.
const BUTTON_DEADLINE: Duration = Duration::from_millis(100);

impl LoopbackRenderer {
    /// Waits until the page has handled the last button event. Servo puts a
    /// move in the place of one that still waits, even across a press between
    /// them: a quick drag would start where it ends.
    fn after_button(&self) {
        let deadline = Instant::now() + BUTTON_DEADLINE;
        while self.ready.button.get().is_some() {
            self.servo.spin_event_loop();
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                self.ready.button.set(None);
                return;
            }
            let _ = self
                .events
                .recv_timeout(remaining.min(Duration::from_millis(10)));
        }
    }
}

pub(super) fn modifiers(pressed: PageKeyModifiers) -> Modifiers {
    [
        (pressed.shift, Modifiers::SHIFT),
        (pressed.control, Modifiers::CONTROL),
        (pressed.option, Modifiers::ALT),
        (pressed.command, Modifiers::META),
    ]
    .into_iter()
    .filter_map(|(held, modifier)| held.then_some(modifier))
    .collect()
}

impl LivePage {
    pub(in super::super) fn mouse(
        &self,
        navigation: u64,
        events: &[PageMouse],
    ) -> ProbeFrameStatus {
        if !self.published {
            return ProbeFrameStatus::Unavailable;
        }
        for event in events {
            let (renderer, point) = match self.input_at(navigation, event.x, event.y) {
                Ok(target) => target,
                Err(status) => return status,
            };
            let (action, button) =
                match event.action {
                    PageMouseAction::Move => {
                        renderer.after_button();
                        // A hover presses no key: only a click carries modifiers.
                        renderer.view.notify_input_event(InputEvent::MouseMove(
                            MouseMoveEvent::new(point.into()),
                        ));
                        continue;
                    }
                    PageMouseAction::Leave => {
                        renderer
                            .view
                            .notify_input_event(InputEvent::MouseLeftViewport(
                                MouseLeftViewportEvent::default(),
                            ));
                        continue;
                    }
                    PageMouseAction::Down(button) => (MouseButtonAction::Down, button),
                    PageMouseAction::Up(button) => (MouseButtonAction::Up, button),
                };
            let button = match button {
                PageMouseButton::Left => MouseButton::Primary,
                PageMouseButton::Middle => MouseButton::Auxiliary,
                PageMouseButton::Right => MouseButton::Secondary,
                PageMouseButton::Back => MouseButton::Back,
                PageMouseButton::Forward => MouseButton::Forward,
            };
            renderer.hold(&renderer.view, modifiers(event.modifiers));
            let sent =
                renderer
                    .view
                    .notify_input_event(InputEvent::MouseButton(MouseButtonEvent::new(
                        action,
                        button,
                        point.into(),
                    )));
            renderer.ready.button.set(Some(sent));
            renderer.ready.acted.set(Some(Instant::now()));
            if action == MouseButtonAction::Up {
                renderer.hold(&renderer.view, Modifiers::empty());
            }
        }
        if let Some(renderer) = &self.renderer {
            renderer.servo.spin_event_loop();
        }
        ProbeFrameStatus::Ok
    }

    pub(in super::super) fn state(&self, navigation: u64) -> Result<PageState, ProbeFrameStatus> {
        let Some((current, _, _)) = &self.request else {
            return Err(ProbeFrameStatus::Unavailable);
        };
        if navigation != *current {
            return Err(ProbeFrameStatus::Stale);
        }
        let Some(renderer) = &self.renderer else {
            return Ok(PageState {
                load: self.load(),
                ..PageState::default()
            });
        };
        renderer.servo.spin_event_loop();
        Ok(PageState {
            cursor: cursor_name(renderer.view.cursor()).into(),
            request: renderer.ready.controls.borrow().request(),
            load: self.load(),
            opened: renderer.ready.opened_pages(),
            closed: renderer.ready.closed.get(),
        })
    }
}

fn cursor_name(cursor: Cursor) -> &'static str {
    match cursor {
        Cursor::None => "none",
        Cursor::Default => "default",
        Cursor::Pointer => "pointer",
        Cursor::ContextMenu => "context-menu",
        Cursor::Help => "help",
        Cursor::Progress => "progress",
        Cursor::Wait => "wait",
        Cursor::Cell => "cell",
        Cursor::Crosshair => "crosshair",
        Cursor::Text => "text",
        Cursor::VerticalText => "vertical-text",
        Cursor::Alias => "alias",
        Cursor::Copy => "copy",
        Cursor::Move => "move",
        Cursor::NoDrop => "no-drop",
        Cursor::NotAllowed => "not-allowed",
        Cursor::Grab => "grab",
        Cursor::Grabbing => "grabbing",
        Cursor::EResize => "e-resize",
        Cursor::NResize => "n-resize",
        Cursor::NeResize => "ne-resize",
        Cursor::NwResize => "nw-resize",
        Cursor::SResize => "s-resize",
        Cursor::SeResize => "se-resize",
        Cursor::SwResize => "sw-resize",
        Cursor::WResize => "w-resize",
        Cursor::EwResize => "ew-resize",
        Cursor::NsResize => "ns-resize",
        Cursor::NeswResize => "nesw-resize",
        Cursor::NwseResize => "nwse-resize",
        Cursor::ColResize => "col-resize",
        Cursor::RowResize => "row-resize",
        Cursor::AllScroll => "all-scroll",
        Cursor::ZoomIn => "zoom-in",
        Cursor::ZoomOut => "zoom-out",
    }
}
