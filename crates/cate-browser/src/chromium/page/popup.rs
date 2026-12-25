//! Lists and calendars Chromium itself opens over a page: those the desktop
//! cannot ask for are drawn into the page's picture.
use super::{Page, host, native::Pictures};
use cef::{ImplBrowserHost, KeyEvent, KeyEventType, PaintElementType};
use std::ffi::c_void;

#[derive(Default)]
pub(super) struct Popup {
    pictures: Option<Pictures>,
    /// In pixels of the page.
    at: (i32, i32),
    painted: bool,
    shown: bool,
}

impl Popup {
    pub(super) fn forget_pictures(&mut self) {
        self.pictures = None;
        self.painted = false;
    }
}

impl Page {
    pub(super) fn popup_at(&self, x: i32, y: i32) {
        let scale = self.state().scale;
        let pixels = |points: i32| (points as f32 * scale).round() as i32;
        self.popup.borrow_mut().at = (pixels(x), pixels(y));
        self.redraw();
    }

    pub(super) fn paint_popup(&self, surface: *mut c_void, size: (i32, i32)) {
        let (Ok(width), Ok(height)) = (u32::try_from(size.0), u32::try_from(size.1)) else {
            return;
        };
        let mut popup = self.popup.borrow_mut();
        if popup.pictures.is_none() {
            popup.pictures = host().pictures();
        }
        popup.painted = popup
            .pictures
            .as_mut()
            .is_some_and(|pictures| pictures.copy(surface, width, height));
        let shown = popup.shown;
        drop(popup);
        if shown {
            self.redraw();
        }
    }

    pub(super) fn show_popup(&self) {
        self.popup.borrow_mut().shown = true;
        self.redraw();
    }

    pub(super) fn popup_closed(&self) {
        let shown = std::mem::take(&mut *self.popup.borrow_mut()).shown;
        self.requests.borrow_mut().field_closed();
        if shown {
            self.redraw();
        }
        self.changed();
    }

    /// Closes it as the person would.
    pub(super) fn close_popup(&self) {
        let Some(host) = self.host() else { return };
        for type_ in [KeyEventType::RAWKEYDOWN, KeyEventType::KEYUP] {
            host.send_key_event(Some(&KeyEvent {
                type_,
                windows_key_code: 0x1b,
                native_key_code: 53,
                character: 0x1b,
                unmodified_character: 0x1b,
                ..KeyEvent::default()
            }));
        }
    }

    /// Puts the open popup on this picture of the page.
    pub(super) fn cover(&self, page: &mut Pictures) {
        let popup = self.popup.borrow();
        if popup.shown
            && popup.painted
            && let Some(pictures) = &popup.pictures
        {
            page.cover(pictures, popup.at.0, popup.at.1);
        }
    }

    fn redraw(&self) {
        if let Some(host) = self.host() {
            host.invalidate(PaintElementType::VIEW);
        }
    }
}
