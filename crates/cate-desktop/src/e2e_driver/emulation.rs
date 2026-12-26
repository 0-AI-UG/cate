//! Makes AppKit answer as if a person were using this app's windows, while
//! the windows stay behind everyone else's. Replaces methods in this process
//! only; nothing here reaches the window server.

use super::{application, later_on_main, main_thread, outside, string};
use objc2::{
    class, msg_send,
    rc::Retained,
    runtime::{AnyClass, AnyObject, Bool, Imp, Sel},
    sel,
};
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSEvent, NSResponder, NSWindow};
use objc2_core_foundation::CGPoint;
use objc2_foundation::NSString;
use std::{
    ffi::CStr,
    io,
    sync::{
        Once, OnceLock,
        atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering},
    },
};

/// The window that plays the key window. Only compared, never dereferenced.
static KEY: AtomicPtr<AnyObject> = AtomicPtr::new(std::ptr::null_mut());
static UNSEEN: AtomicBool = AtomicBool::new(false);
const VISIBLE: usize = 1 << 1;
const PLAIN_TEXT: &str = "public.utf8-plain-text";

/// This app's visible windows.
pub(super) fn windows() -> Vec<Retained<NSWindow>> {
    application()
        .windows()
        .iter()
        .filter(|window| window.isVisible() && is_ours(window))
        .collect()
}

fn is_ours(window: &NSWindow) -> bool {
    // Key-value observers give a window a generated subclass.
    [c"GPUIWindow", c"GPUIPanel"]
        .into_iter()
        .filter_map(AnyClass::get)
        // SAFETY: Every object answers `isKindOfClass:`.
        .any(|class| unsafe { msg_send![window, isKindOfClass: class] })
}

/// The key window. As AppKit does, another window takes over for a closed one.
fn key_window() -> Option<Retained<NSWindow>> {
    let key = KEY.load(Ordering::Relaxed);
    let windows = windows();
    if let Some(window) = windows.iter().find(|w| pointer(w) == key) {
        return Some(window.clone());
    }
    let next = windows.last()?.clone();
    make_key(&next);
    Some(next)
}

fn pointer(window: &NSWindow) -> *mut AnyObject {
    std::ptr::from_ref(window).cast_mut().cast()
}

fn make_key(window: &NSWindow) {
    let next = pointer(window);
    let previous = KEY.swap(next, Ordering::Relaxed);
    if previous == next {
        return;
    }
    let (next, previous) = (next.addr(), previous.addr());
    // AppKit reports a key change after the call that asked for it returns.
    later_on_main(move || {
        for window in windows() {
            let address = pointer(&window).addr();
            if address == previous {
                window.resignKeyWindow();
                window.resignMainWindow();
            }
        }
        for window in windows() {
            if pointer(&window).addr() == next {
                window.becomeKeyWindow();
                window.becomeMainWindow();
            }
        }
    });
}

extern "C-unwind" fn order_behind(this: &NSWindow, _: Sel, _: *mut AnyObject) {
    this.setIgnoresMouseEvents(true);
    this.orderBack(None);
}

extern "C-unwind" fn order_front_regardless(this: &NSWindow, command: Sel) {
    order_behind(this, command, std::ptr::null_mut());
}

extern "C-unwind" fn make_key_and_order(this: &NSWindow, command: Sel, sender: *mut AnyObject) {
    order_behind(this, command, sender);
    make_key_window(this, command);
}

extern "C-unwind" fn make_key_window(this: &NSWindow, _: Sel) {
    if is_ours(this) {
        make_key(this);
    }
}

extern "C-unwind" fn is_key(this: &NSWindow, _: Sel) -> Bool {
    Bool::new(pointer(this) == KEY.load(Ordering::Relaxed))
}

extern "C-unwind" fn visible(_: &NSWindow, _: Sel) -> usize {
    if UNSEEN.load(Ordering::Relaxed) {
        0
    } else {
        VISIBLE
    }
}

/// As macOS does when other windows cover the app's, or no longer do.
pub(super) fn set_unseen(unseen: bool) {
    UNSEEN.store(unseen, Ordering::Relaxed);
    let name = NSString::from_str("NSWindowDidChangeOcclusionStateNotification");
    for window in windows() {
        // SAFETY: AppKit posts the same on the main thread, where this runs.
        unsafe {
            let center: Retained<AnyObject> =
                msg_send![class!(NSNotificationCenter), defaultCenter];
            let _: () = msg_send![&*center, postNotificationName: &*name, object: &*window];
        }
    }
}

/// Pop-up and floating levels would put a window above other apps.
extern "C-unwind" fn normal_level(_: &NSWindow, _: Sel, _: isize) {}

extern "C-unwind" fn app_key_window(_: &NSApplication, _: Sel) -> *mut NSWindow {
    key_window().map_or(std::ptr::null_mut(), Retained::autorelease_ptr)
}

extern "C-unwind" fn yes(_: &NSApplication, _: Sel) -> Bool {
    Bool::YES
}

type Pointer = extern "C-unwind" fn(&AnyObject, Sel, *mut AnyObject);

/// GPUI's own `mouseMoved:`, and whether the driver calls it now.
static MOUSE_MOVED: OnceLock<Pointer> = OnceLock::new();
static DELIVERING: AtomicBool = AtomicBool::new(false);

/// Where the test's pointer is in a window, as bits. Far outside until it moves.
static POINTER: [AtomicU64; 2] = [
    AtomicU64::new((-1e4_f64).to_bits()),
    AtomicU64::new((-1e4_f64).to_bits()),
];

pub(super) fn pointer_is_at(location: CGPoint) {
    POINTER[0].store(location.x.to_bits(), Ordering::Relaxed);
    POINTER[1].store(location.y.to_bits(), Ordering::Relaxed);
}

/// GPUI asks for it when a window changes its size or its state. The answer
/// would be the person's pointer, which ends a hover the test began.
extern "C-unwind" fn pointer_in_window(_: &NSWindow, _: Sel) -> CGPoint {
    let [x, y] = [0, 1].map(|axis: usize| f64::from_bits(POINTER[axis].load(Ordering::Relaxed)));
    CGPoint::new(x, y)
}

/// Hands the view a move of the test's pointer.
pub(super) fn deliver_move(view: &NSResponder, event: &NSEvent) {
    DELIVERING.store(true, Ordering::Relaxed);
    view.mouseMoved(event);
    DELIVERING.store(false, Ordering::Relaxed);
}

/// The view's tracking area also reports the person's pointer over the parts
/// of the window that show. It would hover and end drags.
extern "C-unwind" fn mouse_moved(this: &AnyObject, command: Sel, event: *mut AnyObject) {
    if DELIVERING.load(Ordering::Relaxed)
        && let Some(moved) = MOUSE_MOVED.get()
    {
        moved(this, command, event);
    } else {
        person_passes();
    }
}

extern "C-unwind" fn mouse_exited(_: &AnyObject, _: Sel, _: *mut AnyObject) {
    person_passes();
}

fn person_passes() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| eprintln!("driver: ignores the person's pointer over the window"));
}

/// AppKit asks this before a press in an inactive app. GPUI then marks the
/// press as the one that only activates the window.
extern "C-unwind" fn plain_mouse_press(_: &AnyObject, _: Sel, _: *mut AnyObject) -> Bool {
    Bool::YES
}

extern "C-unwind" fn ignore(_: &NSApplication, _: Sel) {}

extern "C-unwind" fn ignore_flag(_: &NSApplication, _: Sel, _: Bool) {}

extern "C-unwind" fn ignore_sender(_: &NSApplication, _: Sel, _: *mut AnyObject) {}

extern "C-unwind" fn no_attention(_: &NSApplication, _: Sel, _: usize) -> isize {
    0
}

extern "C-unwind" fn accessory_policy(this: &NSApplication, _: Sel, _: isize) -> Bool {
    // SAFETY: The replaced method lives on GPUI's subclass, so `super` is AppKit's.
    unsafe {
        msg_send![super(this, class!(NSApplication)),
            setActivationPolicy: NSApplicationActivationPolicy::Accessory]
    }
}

extern "C-unwind" fn private_pasteboard(_: &AnyClass, _: Sel) -> *mut AnyObject {
    pasteboard()
}

/// Copying in a test must not replace what the person copied.
pub(super) fn pasteboard() -> *mut AnyObject {
    static PASTEBOARD: OnceLock<usize> = OnceLock::new();
    let address = *PASTEBOARD.get_or_init(|| {
        // SAFETY: A standard constructor; the app keeps the one object for good.
        let board: Retained<AnyObject> =
            unsafe { msg_send![class!(NSPasteboard), pasteboardWithUniqueName] };
        Retained::into_raw(board).expose_provenance()
    });
    std::ptr::with_exposed_provenance_mut(address)
}

/// The text on the app's own pasteboard.
pub(super) fn clipboard() -> String {
    let kind = NSString::from_str(PLAIN_TEXT);
    // SAFETY: The pasteboard lives for good; a standard accessor.
    let text: Option<Retained<AnyObject>> =
        unsafe { msg_send![pasteboard(), stringForType: &*kind] };
    text.map_or_else(String::new, |text| string(&text))
}

pub(super) fn set_clipboard(text: &str) -> Result<(), String> {
    let (text, kind) = (NSString::from_str(text), NSString::from_str(PLAIN_TEXT));
    // SAFETY: The pasteboard lives for good; standard calls.
    let written: bool = unsafe {
        let _: isize = msg_send![pasteboard(), clearContents];
        msg_send![pasteboard(), setString: &*text, forType: &*kind]
    };
    written
        .then_some(())
        .ok_or_else(|| "the pasteboard took no text".into())
}

/// A native menu would take the person's pointer and keyboard.
extern "C-unwind" fn no_native_menu(
    _: &AnyObject,
    _: Sel,
    _: *mut AnyObject,
    _: CGPoint,
    _: *mut AnyObject,
) -> Bool {
    outside::record("native menu");
    Bool::NO
}

pub(super) fn install() -> io::Result<()> {
    main_thread();
    let application = gpui_class(c"GPUIApplication")?;
    if application.instance_method(sel!(_keyWindow)).is_none() {
        return Err(io::Error::other(
            "this macOS has no -[NSApplication _keyWindow], so the driver cannot deliver keys",
        ));
    }
    let window = class!(NSWindow);
    let ours = [gpui_class(c"GPUIWindow")?, gpui_class(c"GPUIPanel")?];
    // SAFETY: Every function below has the signature its encoding states,
    // which is the one AppKit declares. No window or app exists yet.
    unsafe {
        type Window = extern "C-unwind" fn(&NSWindow, Sel);
        type WindowSender = extern "C-unwind" fn(&NSWindow, Sel, *mut AnyObject);
        type App = extern "C-unwind" fn(&NSApplication, Sel);
        type AppSender = extern "C-unwind" fn(&NSApplication, Sel, *mut AnyObject);
        replace!(
            window,
            sel!(orderFront:),
            c"v@:@",
            order_behind,
            WindowSender
        );
        replace!(
            window,
            sel!(orderFrontRegardless),
            c"v@:",
            order_front_regardless,
            Window
        );
        replace!(
            window,
            sel!(makeKeyAndOrderFront:),
            c"v@:@",
            make_key_and_order,
            WindowSender
        );
        replace!(window, sel!(makeKeyWindow), c"v@:", make_key_window, Window);
        replace!(
            window,
            sel!(setLevel:),
            c"v@:q",
            normal_level,
            extern "C-unwind" fn(&NSWindow, Sel, isize)
        );
        for class in ours {
            type Flag = extern "C-unwind" fn(&NSWindow, Sel) -> Bool;
            replace!(class, sel!(isKeyWindow), c"B@:", is_key, Flag);
            replace!(class, sel!(isMainWindow), c"B@:", is_key, Flag);
            replace!(
                class,
                sel!(mouseLocationOutsideOfEventStream),
                c"{CGPoint=dd}@:",
                pointer_in_window,
                extern "C-unwind" fn(&NSWindow, Sel) -> CGPoint
            );
            replace!(
                class,
                sel!(occlusionState),
                c"Q@:",
                visible,
                extern "C-unwind" fn(&NSWindow, Sel) -> usize
            );
        }
        // `sendEvent:` finds the window for a key press with the private `_keyWindow`.
        for selector in [sel!(keyWindow), sel!(_keyWindow), sel!(mainWindow)] {
            replace!(
                application,
                selector,
                c"@@:",
                app_key_window,
                extern "C-unwind" fn(&NSApplication, Sel) -> *mut NSWindow
            );
        }
        replace!(
            application,
            sel!(isActive),
            c"B@:",
            yes,
            extern "C-unwind" fn(&NSApplication, Sel) -> Bool
        );
        replace!(
            gpui_class(c"GPUIView")?,
            sel!(acceptsFirstMouse:),
            c"B@:@",
            plain_mouse_press,
            extern "C-unwind" fn(&AnyObject, Sel, *mut AnyObject) -> Bool
        );
        let view = gpui_class(c"GPUIView")?;
        let moved = view
            .instance_method(sel!(mouseMoved:))
            .ok_or_else(|| io::Error::other("GPUI's view has no mouseMoved:"))?;
        let _ = MOUSE_MOVED.set(std::mem::transmute::<Imp, Pointer>(moved.implementation()));
        replace!(view, sel!(mouseMoved:), c"v@:@", mouse_moved, Pointer);
        replace!(view, sel!(mouseExited:), c"v@:@", mouse_exited, Pointer);
        replace!(application, sel!(activate), c"v@:", ignore, App);
        replace!(
            application,
            sel!(activateIgnoringOtherApps:),
            c"v@:B",
            ignore_flag,
            extern "C-unwind" fn(&NSApplication, Sel, Bool)
        );
        replace!(application, sel!(hide:), c"v@:@", ignore_sender, AppSender);
        replace!(
            application,
            sel!(hideOtherApplications:),
            c"v@:@",
            ignore_sender,
            AppSender
        );
        replace!(
            application,
            sel!(requestUserAttention:),
            c"q@:Q",
            no_attention,
            extern "C-unwind" fn(&NSApplication, Sel, usize) -> isize
        );
        replace!(
            application,
            sel!(setActivationPolicy:),
            c"B@:q",
            accessory_policy,
            extern "C-unwind" fn(&NSApplication, Sel, isize) -> Bool
        );
        replace!(
            class!(NSPasteboard).metaclass(),
            sel!(generalPasteboard),
            c"@@:",
            private_pasteboard,
            extern "C-unwind" fn(&AnyClass, Sel) -> *mut AnyObject
        );
        replace!(
            class!(NSMenu),
            sel!(popUpMenuPositioningItem:atLocation:inView:),
            c"B@:@{CGPoint=dd}@",
            no_native_menu,
            extern "C-unwind" fn(&AnyObject, Sel, *mut AnyObject, CGPoint, *mut AnyObject) -> Bool
        );
        outside::install(application);
    }
    Ok(())
}

fn gpui_class(name: &CStr) -> io::Result<&'static AnyClass> {
    AnyClass::get(name)
        .ok_or_else(|| io::Error::other(format!("GPUI registered no {}", name.to_string_lossy())))
}
