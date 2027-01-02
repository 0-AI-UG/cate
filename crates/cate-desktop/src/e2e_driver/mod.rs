//! The in-process test driver of `cate-desktop-e2e`. It reads the app's own
//! accessibility tree and delivers `NSEvent`s through `NSApplication`, so a
//! test needs neither the keyboard focus nor the pointer of the person using
//! the Mac. What the app asks of the rest of the Mac is recorded and does not
//! happen; a test fails on a request it did not expect (`outside`). It proves
//! nothing about real window activation and ordering, input methods and
//! keyboard layouts, the shared clipboard, drags to other apps, assistive
//! tools, or the signed and sandboxed app.
#![allow(unsafe_code)] // AppKit messaging and method replacement.

/// Replaces an Objective-C method in this process.
macro_rules! replace {
    ($class:expr, $selector:expr, $types:expr, $function:expr, $signature:ty) => {
        let function: $signature = $function;
        let function = std::mem::transmute::<$signature, objc2::runtime::Imp>(function);
        let types: &std::ffi::CStr = $types;
        objc2::ffi::class_replaceMethod(
            std::ptr::from_ref::<objc2::runtime::AnyClass>($class).cast_mut(),
            $selector,
            function,
            types.as_ptr(),
        );
    };
}

mod accessibility;
mod capture;
mod colors;
mod cursor;
mod emulation;
mod files;
mod input;
mod outside;
mod page;
mod pictures;
mod shapes;

pub(super) use colors::attach;

use cate_desktop::e2e_channel::driver::{DriverChannel, DriverReply, DriverRequest, DriverWindow};
use objc2::{
    MainThreadMarker, class, msg_send,
    rc::{Retained, autoreleasepool},
    runtime::{AnyClass, AnyObject},
};
use objc2_app_kit::{NSApplication, NSWindow};
use objc2_core_foundation::{CGRect, CGSize};
use std::{
    ffi::c_void,
    io,
    path::PathBuf,
    sync::mpsc,
    time::{Duration, Instant},
};

/// Emulates an app in use and starts answering the fixture. Call it once on
/// the main thread, before the app runs.
pub(super) fn install() -> io::Result<()> {
    let fixture = required_directory("CATE_E2E_FIXTURE_ROOT")?;
    if fixture != std::env::current_dir()?.canonicalize()?
        || !required_directory("CATE_DESKTOP_DATA_ROOT")?.starts_with(&fixture)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a driven desktop runs in its fixture directory with its data inside it",
        ));
    }
    let channel = DriverChannel::connect(&fixture)?;
    emulation::install()?;
    cursor::install();
    std::thread::Builder::new()
        .name("cate-e2e-driver".into())
        .spawn(move || {
            if let Err(error) = channel.serve(|request| on_main(move || answer(request))) {
                eprintln!("cate-desktop-e2e: driver connection: {error}");
            }
        })?;
    std::thread::Builder::new()
        .name("cate-e2e-frames".into())
        .spawn(draw_without_the_display_link)?;
    Ok(())
}

fn required_directory(key: &str) -> io::Result<PathBuf> {
    std::env::var_os(key)
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, format!("{key} is missing")))?
        .canonicalize()
}

type Answer = (DriverReply, Option<Vec<u8>>);

fn answer(request: DriverRequest) -> Answer {
    let result = match request {
        DriverRequest::Windows => Ok(DriverReply::Windows(
            emulation::windows().iter().map(|w| describe(w)).collect(),
        )),
        DriverRequest::Elements { window } => {
            find(window).map(|window| DriverReply::Elements(accessibility::elements(&window)))
        }
        DriverRequest::Mouse {
            window,
            phase,
            button,
            x,
            y,
            clicks,
            held,
        } => find(window)
            .and_then(|window| input::mouse(&window, phase, button, (x, y), clicks, &held))
            .map(|()| DriverReply::Done),
        DriverRequest::Scroll {
            window,
            x,
            y,
            dx,
            dy,
        } => find(window)
            .and_then(|window| input::scroll(&window, (x, y), (dx, dy)))
            .map(|()| DriverReply::Done),
        DriverRequest::Wheel {
            window,
            x,
            y,
            notches,
        } => find(window)
            .and_then(|window| input::wheel(&window, (x, y), notches))
            .map(|()| DriverReply::Done),
        DriverRequest::Pinch {
            window,
            x,
            y,
            percent,
        } => find(window)
            .and_then(|window| input::pinch(&window, (x, y), percent))
            .map(|()| DriverReply::Done),
        DriverRequest::Key(chord) => input::key(&chord).map(|()| DriverReply::Done),
        DriverRequest::Text(text) => input::text(&text).map(|()| DriverReply::Done),
        DriverRequest::Mark(text) => input::compose(&text, true).map(|()| DriverReply::Done),
        DriverRequest::Insert(text) => input::compose(&text, false).map(|()| DriverReply::Done),
        DriverRequest::Close { window } => find(window).map(|window| {
            window.performClose(None);
            DriverReply::Done
        }),
        DriverRequest::Resize {
            window,
            width,
            height,
        } => find(window).map(|window| {
            window.setContentSize(CGSize::new(width, height));
            DriverReply::Done
        }),
        DriverRequest::MenuSample { window, name, x, y } => find(window)
            .and_then(|window| {
                colors::update(&window, |window, cx| {
                    crate::native_ui::menu_sample::open(&name, (x, y), window, cx);
                })
            })
            .map(|()| DriverReply::Done),
        DriverRequest::Clipboard => Ok(DriverReply::Clipboard(emulation::clipboard())),
        DriverRequest::SetClipboard(text) => {
            emulation::set_clipboard(&text).map(|()| DriverReply::Done)
        }
        DriverRequest::Unseen(unseen) => {
            emulation::set_unseen(unseen);
            Ok(DriverReply::Done)
        }
        DriverRequest::CopyFiles(paths) => files::copy(&paths).map(|()| DriverReply::Done),
        DriverRequest::CopyPicture(path) => files::copy_picture(&path).map(|()| DriverReply::Done),
        DriverRequest::DragFiles {
            window,
            phase,
            x,
            y,
            paths,
        } => find(window)
            .and_then(|window| files::drag(&window, phase, (x, y), &paths))
            .map(|()| DriverReply::Done),
        DriverRequest::Outside => Ok(DriverReply::Outside(outside::take())),
        DriverRequest::AnswerPanel(paths) => {
            outside::answer_panel(paths).map(|()| DriverReply::Done)
        }
        DriverRequest::Colors {
            window,
            x,
            y,
            width,
            height,
        } => find(window)
            .and_then(|window| colors::drawn(&window, (x, y), (width, height)))
            .map(DriverReply::Colors),
        DriverRequest::Pictures { window } => find(window)
            .and_then(|window| pictures::drawn(&window))
            .map(DriverReply::Pictures),
        DriverRequest::Page { window, x, y } => find(window)
            .and_then(|window| page::drawn(&window, (x, y)))
            .map(DriverReply::Page),
        DriverRequest::Over { window, x, y } => find(window)
            .and_then(|window| page::over(&window, (x, y)))
            .map(DriverReply::Colors),
        DriverRequest::Cursor { window } => find(window)
            .and_then(|window| cursor::shape(&window))
            .map(DriverReply::Cursor),
        DriverRequest::Shapes { window } => find(window)
            .and_then(|window| shapes::drawn(&window))
            .map(DriverReply::Shapes),
        DriverRequest::PageImage { window, x, y } => {
            return match find(window).and_then(|window| page::png(&window, (x, y))) {
                Ok(png) => (DriverReply::Image, Some(png)),
                Err(error) => (DriverReply::Failed(error), None),
            };
        }
        DriverRequest::Letters { window } => find(window)
            .and_then(|window| shapes::letters(&window))
            .map(DriverReply::Shapes),
        DriverRequest::Capture { window } => {
            return match find(window).and_then(|window| capture::png(&window)) {
                Ok(png) => (DriverReply::Image, Some(png)),
                Err(error) => (DriverReply::Failed(error), None),
            };
        }
    };
    (result.unwrap_or_else(DriverReply::Failed), None)
}

fn display_sleeps() -> bool {
    // SAFETY: Both functions only read the display's state, on any thread.
    unsafe { CGDisplayIsAsleep(CGMainDisplayID()) != 0 }
}

/// While the display sleeps, macOS never gives back the drawables a window
/// presented, so its display link stops after three frames. With the display
/// on the same happens now and then to a window behind all others, as a driven
/// one is: what the app shows then stays old. This thread asks for frames
/// whatever the test does meanwhile, because `displayLayer:` draws without the
/// link and starts a new one: at a display's pace while it sleeps, else only
/// often enough to end such a stop.
fn draw_without_the_display_link() {
    const FRAME: Duration = Duration::from_millis(16);
    const STOPPED: Duration = Duration::from_millis(250);
    let mut drawn = Instant::now();
    loop {
        std::thread::sleep(FRAME);
        if display_sleeps() || drawn.elapsed() >= STOPPED {
            on_main(draw_windows);
            drawn = Instant::now();
        }
    }
}

fn draw_windows() {
    let Some(class) = AnyClass::get(c"GPUIView") else {
        return;
    };
    let windows = emulation::windows();
    for content in windows.iter().filter_map(|window| window.contentView()) {
        for view in content.subviews().iter().chain([content]) {
            // SAFETY: GPUI's view implements this method, ignores its argument
            // and is called on the main thread, as AppKit does.
            unsafe {
                if msg_send![&*view, isKindOfClass: class] {
                    let layer: Option<&AnyObject> = None;
                    let () = msg_send![&*view, displayLayer: layer];
                }
            }
        }
    }
}

fn find(id: isize) -> Result<Retained<NSWindow>, String> {
    emulation::windows()
        .into_iter()
        .find(|window| window.windowNumber() == id)
        .ok_or_else(|| format!("no window {id}"))
}

fn describe(window: &NSWindow) -> DriverWindow {
    let (width, height) = content_size(window);
    let (x, y) = content_origin(window);
    // SAFETY: Standard accessors, on the main thread.
    let (title, active): (Option<Retained<AnyObject>>, bool) = unsafe {
        let current: Retained<AnyObject> =
            msg_send![class!(NSRunningApplication), currentApplication];
        (msg_send![window, title], msg_send![&*current, isActive])
    };
    DriverWindow {
        id: window.windowNumber(),
        title: title.map_or_else(String::new, |title| string(&title)),
        x,
        y,
        width,
        height,
        focused_element: accessibility::focused(window),
        tree_read: accessibility::was_read(),
        key: window.isKeyWindow(),
        app_really_active: active,
    }
}

fn content_size(window: &NSWindow) -> (f64, f64) {
    window.contentView().map_or((0.0, 0.0), |view| {
        let size = view.frame().size;
        (size.width, size.height)
    })
}

/// The content's top left corner, from the top left of the main display.
fn content_origin(window: &NSWindow) -> (f64, f64) {
    let content = window.contentRectForFrameRect(window.frame());
    (
        content.origin.x,
        main_display_height() - content.origin.y - content.size.height,
    )
}

fn main_display_height() -> f64 {
    // SAFETY: Standard accessors; the first screen is the main display.
    unsafe {
        let screens: Retained<AnyObject> = msg_send![class!(NSScreen), screens];
        let main: Option<Retained<AnyObject>> = msg_send![&*screens, firstObject];
        main.map_or(0.0, |main| {
            let frame: CGRect = msg_send![&*main, frame];
            frame.size.height
        })
    }
}

fn application() -> Retained<NSApplication> {
    NSApplication::sharedApplication(main_thread())
}

fn main_thread() -> MainThreadMarker {
    MainThreadMarker::new().expect("the driver answers on the main thread")
}

/// The text of an `NSString`, or the description of another object.
fn string(object: &AnyObject) -> String {
    // SAFETY: `description` of an `NSString` is itself, and its UTF-8 bytes
    // live as long as the retained string.
    unsafe {
        let text: Retained<AnyObject> = msg_send![object, description];
        let bytes: *const std::ffi::c_char = msg_send![&*text, UTF8String];
        if bytes.is_null() {
            return String::new();
        }
        std::ffi::CStr::from_ptr(bytes)
            .to_string_lossy()
            .into_owned()
    }
}

#[repr(C)]
struct DispatchQueue {
    _opaque: [u8; 0],
}

unsafe extern "C" {
    fn CGMainDisplayID() -> u32;
    fn CGDisplayIsAsleep(display: u32) -> u32;
    static _dispatch_main_q: DispatchQueue;
    fn dispatch_async_f(
        queue: *const DispatchQueue,
        context: *mut c_void,
        work: extern "C" fn(*mut c_void),
    );
}

/// Queues `work` behind the main run loop's pending events.
fn later_on_main(work: impl FnOnce() + Send + 'static) {
    type Work = Box<dyn FnOnce() + Send>;
    extern "C" fn run(context: *mut c_void) {
        // SAFETY: `context` is the box leaked below, handed over exactly once.
        let work = unsafe { Box::from_raw(context.cast::<Work>()) };
        autoreleasepool(|_| work());
    }
    let work: Box<Work> = Box::new(Box::new(work));
    // SAFETY: The main queue is static and `run` takes over the box.
    unsafe { dispatch_async_f(&raw const _dispatch_main_q, Box::into_raw(work).cast(), run) };
}

fn on_main<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    let (done, result) = mpsc::sync_channel(1);
    later_on_main(move || {
        let _ = done.send(work());
    });
    result.recv().expect("the main run loop answers the driver")
}
