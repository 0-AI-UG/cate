//! Legacy draws its text antialiased (`-webkit-font-smoothing: antialiased`),
//! without the thickening macOS font smoothing adds. GPUI applies that
//! thickening unless the app's `AppleFontSmoothing` preference is zero.
#![allow(unsafe_code)] // AppKit messaging.

use objc2::{class, msg_send, rc::Retained, runtime::AnyObject};
use objc2_foundation::NSString;

/// Turns font smoothing off for this process only: the argument domain is
/// never written to disk. Call before the first text is drawn.
pub(super) fn disable() {
    let key = NSString::from_str("AppleFontSmoothing");
    let domain = NSString::from_str("NSArgumentDomain");
    // SAFETY: Foundation accessors with the argument types they declare.
    unsafe {
        let defaults: Retained<AnyObject> = msg_send![class!(NSUserDefaults), standardUserDefaults];
        let current: Retained<AnyObject> = msg_send![&*defaults, volatileDomainForName: &*domain];
        let values: Retained<AnyObject> = msg_send![&*current, mutableCopy];
        let zero: Retained<AnyObject> = msg_send![class!(NSNumber), numberWithInteger: 0_isize];
        let _: () = msg_send![&*values, setObject: &*zero, forKey: &*key];
        let _: () = msg_send![&*defaults, setVolatileDomain: &*values, forName: &*domain];
    }
}
