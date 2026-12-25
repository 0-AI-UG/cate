//! The pointer shape a window asks AppKit for. The pointer itself belongs to
//! the person using the Mac, so the request is recorded and not carried out.

use objc2::{
    class, msg_send,
    runtime::{AnyObject, Sel},
    sel,
};
use objc2_app_kit::{NSView, NSWindow};
use objc2_core_foundation::CGRect;
use std::cell::Cell;

thread_local! {
    static ASKED: Cell<*const AnyObject> = const { Cell::new(std::ptr::null()) };
}

pub(super) fn install() {
    // SAFETY: The signature is that of `-[NSView addCursorRect:cursor:]`.
    unsafe {
        replace!(
            class!(NSView),
            sel!(addCursorRect:cursor:),
            c"v@:{CGRect={CGPoint=dd}{CGSize=dd}}@",
            add_cursor_rect,
            extern "C" fn(&AnyObject, Sel, CGRect, *const AnyObject)
        );
    }
}

extern "C" fn add_cursor_rect(_: &AnyObject, _: Sel, _: CGRect, cursor: *const AnyObject) {
    ASKED.set(cursor);
}

pub(super) fn shape(window: &NSWindow) -> Result<String, String> {
    ASKED.set(std::ptr::null());
    if let Some(view) = window.contentView() {
        ask(&view);
    }
    let asked = ASKED.get();
    // SAFETY: These class methods take nothing and return shared cursors.
    let shapes: [(&str, *const AnyObject); 9] = unsafe {
        [
            ("arrow", msg_send![class!(NSCursor), arrowCursor]),
            ("text", msg_send![class!(NSCursor), IBeamCursor]),
            ("pointer", msg_send![class!(NSCursor), pointingHandCursor]),
            ("crosshair", msg_send![class!(NSCursor), crosshairCursor]),
            ("open hand", msg_send![class!(NSCursor), openHandCursor]),
            ("closed hand", msg_send![class!(NSCursor), closedHandCursor]),
            (
                "not allowed",
                msg_send![class!(NSCursor), operationNotAllowedCursor],
            ),
            (
                "left right",
                msg_send![class!(NSCursor), resizeLeftRightCursor],
            ),
            ("up down", msg_send![class!(NSCursor), resizeUpDownCursor]),
        ]
    };
    shapes
        .iter()
        .find(|(_, cursor)| *cursor == asked)
        .map(|(name, _)| (*name).to_owned())
        .ok_or_else(|| "the window asks for no known pointer".into())
}

fn ask(view: &NSView) {
    view.resetCursorRects();
    for inner in view.subviews() {
        ask(&inner);
    }
}
