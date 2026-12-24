//! The mouse in a web page and what the page shows outside its picture.

use super::PageKeyModifiers;
use serde::{Deserialize, Serialize};

/// Web navigation, an event count byte (`1..=MAX_PAGE_MOUSE_EVENTS`) and that
/// many `PageMouse` records, which reach the page in order. Replies with one
/// frame status byte. Part of the page events level.
pub const MOUSE_PAGE: u8 = 38;
/// Web navigation. Ok is followed by a big-endian u32 length and a `PageState`
/// as JSON. Part of the page events level.
pub const PAGE_STATE: u8 = 39;
pub const MAX_PAGE_MOUSE_EVENTS: usize = 64;
pub const PAGE_MOUSE_BYTES: usize = 7;
pub const MAX_PAGE_STATE_BYTES: usize = 1024 * 1024;

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageMouseButton {
    Left = 0,
    Middle = 1,
    Right = 2,
    Back = 3,
    Forward = 4,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageMouseAction {
    Move,
    Down(PageMouseButton),
    Up(PageMouseButton),
    /// The pointer left the page.
    Leave,
}

/// One mouse event in physical page pixels with the modifiers held.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageMouse {
    pub action: PageMouseAction,
    pub modifiers: PageKeyModifiers,
    pub x: u16,
    pub y: u16,
}

impl PageMouse {
    pub fn encode(self) -> [u8; PAGE_MOUSE_BYTES] {
        let (action, button) = match self.action {
            PageMouseAction::Move => (0, 0),
            PageMouseAction::Down(button) => (1, button as u8),
            PageMouseAction::Up(button) => (2, button as u8),
            PageMouseAction::Leave => (3, 0),
        };
        let (x, y) = (self.x.to_be_bytes(), self.y.to_be_bytes());
        [
            action,
            button,
            self.modifiers.encode(),
            x[0],
            x[1],
            y[0],
            y[1],
        ]
    }

    pub fn decode(record: [u8; PAGE_MOUSE_BYTES]) -> Option<Self> {
        let button = match record[1] {
            0 => PageMouseButton::Left,
            1 => PageMouseButton::Middle,
            2 => PageMouseButton::Right,
            3 => PageMouseButton::Back,
            4 => PageMouseButton::Forward,
            _ => return None,
        };
        Some(Self {
            action: match record[0] {
                0 => PageMouseAction::Move,
                1 => PageMouseAction::Down(button),
                2 => PageMouseAction::Up(button),
                3 => PageMouseAction::Leave,
                _ => return None,
            },
            modifiers: PageKeyModifiers::decode(record[2])?,
            x: u16::from_be_bytes([record[3], record[4]]),
            y: u16::from_be_bytes([record[5], record[6]]),
        })
    }
}

/// What a page shows outside its picture.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PageState {
    /// The CSS name of the pointer shape.
    pub cursor: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mouse_events_keep_their_button_modifiers_and_place() {
        for action in [
            PageMouseAction::Move,
            PageMouseAction::Down(PageMouseButton::Right),
            PageMouseAction::Up(PageMouseButton::Forward),
            PageMouseAction::Leave,
        ] {
            let event = PageMouse {
                action,
                modifiers: PageKeyModifiers {
                    shift: true,
                    command: true,
                    ..PageKeyModifiers::default()
                },
                x: 700,
                y: 3,
            };
            assert_eq!(PageMouse::decode(event.encode()), Some(event));
        }
        assert_eq!(PageMouse::decode([4, 0, 0, 0, 0, 0, 0]), None);
        assert_eq!(PageMouse::decode([1, 5, 0, 0, 0, 0, 0]), None);
        assert_eq!(PageMouse::decode([1, 0, 16, 0, 0, 0, 0]), None);
    }
}
