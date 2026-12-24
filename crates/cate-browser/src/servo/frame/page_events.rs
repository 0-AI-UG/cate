//! The mouse for `MOUSE_PAGE` and what a page shows outside its picture for
//! `PAGE_STATE`.
use super::{LivePage, RenderEnvironment};
use cate_protocol::browser_host::{
    PageKeyModifiers, PageMouse, PageMouseAction, PageMouseButton, PageState, ProbeFrameStatus,
};
use servo::{
    Code, Cursor, InputEvent, Key, KeyState, KeyboardEvent, Location, Modifiers, MouseButton,
    MouseButtonAction, MouseButtonEvent, MouseLeftViewportEvent, MouseMoveEvent, NamedKey, WebView,
};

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
            renderer
                .view
                .notify_input_event(InputEvent::MouseButton(MouseButtonEvent::new(
                    action,
                    button,
                    point.into(),
                )));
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
        let (Some(renderer), Some((current, _, _))) = (&self.renderer, &self.request) else {
            return Err(ProbeFrameStatus::Unavailable);
        };
        if navigation != *current {
            return Err(ProbeFrameStatus::Stale);
        }
        renderer.servo.spin_event_loop();
        Ok(PageState {
            cursor: cursor_name(renderer.view.cursor()).into(),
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
