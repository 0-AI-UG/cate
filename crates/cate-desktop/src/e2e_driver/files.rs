//! Files from another app: on the app's own pasteboard, or dragged over a
//! window with the messages AppKit sends for a real drag.

use super::{content_size, emulation};
use cate_desktop::e2e_channel::driver::MousePhase;
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, class, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, Bool, NSObject},
};
use objc2_app_kit::NSWindow;
use objc2_core_foundation::CGPoint;
use objc2_foundation::{NSArray, NSString, NSURL};

struct Dragged {
    at: CGPoint,
    board: *mut AnyObject,
}

define_class!(
    // SAFETY: NSObject has no rules for subclasses, and this has no Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Dragged]
    #[name = "CateDriverDrag"]
    struct Drag;

    impl Drag {
        #[unsafe(method(draggingLocation))]
        fn location(&self) -> CGPoint {
            self.ivars().at
        }

        #[unsafe(method(draggingPasteboard))]
        fn board(&self) -> *mut AnyObject {
            self.ivars().board
        }

        #[unsafe(method(draggingSource))]
        fn source(&self) -> *mut AnyObject {
            std::ptr::null_mut()
        }
    }
);

fn put(board: *mut AnyObject, paths: &[String]) -> Result<(), String> {
    let urls: Vec<_> = paths
        .iter()
        .map(|path| NSURL::fileURLWithPath(&NSString::from_str(path)))
        .collect();
    let urls = NSArray::from_retained_slice(&urls);
    // SAFETY: A live pasteboard; standard calls.
    let written: bool = unsafe {
        let _: isize = msg_send![board, clearContents];
        msg_send![board, writeObjects: &*urls]
    };
    written
        .then_some(())
        .ok_or_else(|| "the pasteboard took no files".into())
}

pub(super) fn copy(paths: &[String]) -> Result<(), String> {
    put(emulation::pasteboard(), paths)
}

pub(super) fn copy_picture(path: &str) -> Result<(), String> {
    let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
    let data = objc2_foundation::NSData::with_bytes(&bytes);
    let kind = NSString::from_str("public.png");
    // SAFETY: A live pasteboard; standard calls.
    let written: bool = unsafe {
        let _: isize = msg_send![emulation::pasteboard(), clearContents];
        msg_send![emulation::pasteboard(), setData: &*data, forType: &*kind]
    };
    written
        .then_some(())
        .ok_or_else(|| "the pasteboard took no picture".into())
}

pub(super) fn drag(
    window: &NSWindow,
    phase: MousePhase,
    (x, y): (f64, f64),
    paths: &[String],
) -> Result<(), String> {
    let thread = MainThreadMarker::new().ok_or("not the main thread")?;
    // SAFETY: A standard constructor.
    let board: Retained<AnyObject> =
        unsafe { msg_send![class!(NSPasteboard), pasteboardWithUniqueName] };
    let board = Retained::as_ptr(&board).cast_mut();
    put(board, paths)?;
    let drag = Drag::alloc(thread).set_ivars(Dragged {
        at: CGPoint::new(x, content_size(window).1 - y),
        board,
    });
    // SAFETY: The window takes file drags and reads the three answers above
    // while it handles each message.
    unsafe {
        let drag: Retained<Drag> = msg_send![super(drag), init];
        match phase {
            MousePhase::Down => {
                let _: usize = msg_send![window, draggingEntered: &*drag];
            }
            MousePhase::Move | MousePhase::Drag => {
                let _: usize = msg_send![window, draggingUpdated: &*drag];
            }
            MousePhase::Up => {
                let taken: Bool = msg_send![window, performDragOperation: &*drag];
                if !taken.as_bool() {
                    return Err("the window took no files".into());
                }
            }
        }
        let _: () = msg_send![board, releaseGlobally];
    }
    Ok(())
}
