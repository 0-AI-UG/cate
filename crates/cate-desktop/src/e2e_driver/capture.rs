//! An image of this app's own window, which macOS allows without a screen
//! recording permission, also while other windows cover it.

use objc2::{
    class,
    encode::{Encoding, RefEncode},
    msg_send,
    rc::Retained,
    runtime::AnyObject,
};
use objc2_app_kit::NSWindow;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use std::ffi::{CStr, c_char, c_void};

#[repr(C)]
struct CgImage {
    _opaque: [u8; 0],
}

// SAFETY: The encoding AppKit declares for a `CGImageRef`.
unsafe impl RefEncode for CgImage {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct("CGImage", &[]));
}

const INCLUDING_WINDOW: u32 = 1 << 3;
const IGNORE_FRAMING: u32 = 1;
const PNG: usize = 4;
/// `RTLD_DEFAULT` on macOS.
const ANY_IMAGE: *mut c_void = std::ptr::without_provenance_mut(-2isize as usize);

type CreateImage = unsafe extern "C" fn(CGRect, u32, u32, u32) -> *mut CgImage;

unsafe extern "C" {
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn CGImageRelease(image: *mut CgImage);
}

pub(super) fn png(window: &NSWindow) -> Result<Vec<u8>, String> {
    if super::display_sleeps() {
        // The compositor then answers with an empty window instead of an error.
        return Err("the display is asleep, so macOS composes no window image".into());
    }
    // The SDK withholds this function in favour of ScreenCaptureKit, which
    // asks for the screen recording permission even for one's own windows.
    const NAME: &CStr = c"CGWindowListCreateImage";
    let number = u32::try_from(window.windowNumber()).map_err(|_| "the window is not on screen")?;
    // A null rectangle means the window's own bounds.
    let bounds = CGRect::new(
        CGPoint::new(f64::INFINITY, f64::INFINITY),
        CGSize::new(0.0, 0.0),
    );
    // SAFETY: `CreateImage` is the function's published signature. The image
    // is released once, after its PNG copy exists.
    unsafe {
        let create = dlsym(ANY_IMAGE, NAME.as_ptr());
        if create.is_null() {
            return Err("this macOS cannot capture a window in its own process".into());
        }
        let create = std::mem::transmute::<*mut c_void, CreateImage>(create);
        let image = create(bounds, INCLUDING_WINDOW, number, IGNORE_FRAMING);
        if image.is_null() {
            return Err("the window server returned no image".into());
        }
        let bitmap: *mut AnyObject = msg_send![class!(NSBitmapImageRep), alloc];
        let bitmap: *mut AnyObject = msg_send![bitmap, initWithCGImage: image];
        CGImageRelease(image);
        let bitmap = Retained::from_raw(bitmap).ok_or("the window image is unreadable")?;
        let options: Retained<AnyObject> = msg_send![class!(NSDictionary), dictionary];
        let data: Option<Retained<AnyObject>> =
            msg_send![&*bitmap, representationUsingType: PNG, properties: &*options];
        let data = data.ok_or("the window image has no PNG form")?;
        let bytes: *const c_void = msg_send![&*data, bytes];
        let length: usize = msg_send![&*data, length];
        Ok(std::slice::from_raw_parts(bytes.cast::<u8>(), length).to_vec())
    }
}
