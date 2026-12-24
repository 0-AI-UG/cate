//! What the app asks of the rest of the Mac. Nothing here happens: a request
//! is recorded for the test, and an open or save panel waits for its answer.

use super::string;
use block2::{Block, RcBlock};
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, class, define_class, msg_send,
    rc::Retained,
    runtime::{AnyClass, AnyObject, Bool, NSObject, Sel},
    sel,
};
use objc2_app_kit::{NSApplication, NSWindow};
use objc2_foundation::NSString;
use std::{
    cell::RefCell,
    sync::{Mutex, PoisonError},
};

static REQUESTS: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn requests() -> std::sync::MutexGuard<'static, Vec<String>> {
    REQUESTS.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(super) fn record(request: impl Into<String>) {
    requests().push(request.into());
}

/// The requests since the last call.
pub(super) fn take() -> Vec<String> {
    std::mem::take(&mut requests())
}

type Done = RcBlock<dyn Fn(isize)>;

#[derive(Default)]
struct PanelState {
    kind: &'static str,
    /// The button of an open panel, the suggested name of a save panel.
    text: RefCell<String>,
    paths: RefCell<Vec<String>>,
}

thread_local! {
    static SHOWN: RefCell<Vec<(Retained<Panel>, Done)>> = const { RefCell::new(Vec::new()) };
}

define_class!(
    // Stands in for `NSOpenPanel` and `NSSavePanel` with the methods GPUI uses.
    // SAFETY: `NSObject` has no subclassing requirements and `Panel` has no `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "CateTestPanel"]
    #[ivars = PanelState]
    struct Panel;

    impl Panel {
        #[unsafe(method(setCanChooseDirectories:))]
        fn directories(&self, _: bool) {}

        #[unsafe(method(setCanChooseFiles:))]
        fn files(&self, _: bool) {}

        #[unsafe(method(setAllowsMultipleSelection:))]
        fn multiple(&self, _: bool) {}

        #[unsafe(method(setCanCreateDirectories:))]
        fn create(&self, _: bool) {}

        #[unsafe(method(setResolvesAliases:))]
        fn aliases(&self, _: bool) {}

        #[unsafe(method(setDirectoryURL:))]
        fn directory(&self, _: Option<&AnyObject>) {}

        #[unsafe(method(setPrompt:))]
        fn prompt(&self, text: Option<&NSString>) {
            *self.ivars().text.borrow_mut() = text.map_or_else(String::new, |text| string(text));
        }

        #[unsafe(method(setNameFieldStringValue:))]
        fn name(&self, text: &NSString) {
            *self.ivars().text.borrow_mut() = string(text);
        }

        #[unsafe(method(beginWithCompletionHandler:))]
        fn begin(&self, done: &Block<dyn Fn(isize)>) {
            let state = self.ivars();
            record(format!("{} panel {}", state.kind, state.text.borrow()));
            // SAFETY: `self` is a live object of this class.
            let panel = unsafe { Retained::retain(std::ptr::from_ref(self).cast_mut()) };
            let panel = panel.expect("a live panel");
            SHOWN.with_borrow_mut(|shown| shown.push((panel, done.copy())));
        }

        #[unsafe(method_id(URLs))]
        fn urls(&self) -> Retained<AnyObject> {
            // SAFETY: Standard constructors and `NSMutableArray` calls.
            unsafe {
                let urls: Retained<AnyObject> = msg_send![class!(NSMutableArray), array];
                for path in self.ivars().paths.borrow().iter() {
                    let () = msg_send![&*urls, addObject: &*file_url(path)];
                }
                urls
            }
        }

        #[unsafe(method_id(URL))]
        fn url(&self) -> Option<Retained<AnyObject>> {
            self.ivars().paths.borrow().first().map(|path| file_url(path))
        }
    }
);

fn file_url(path: &str) -> Retained<AnyObject> {
    let path = NSString::from_str(path);
    // SAFETY: The standard constructor of a file URL.
    unsafe { msg_send![class!(NSURL), fileURLWithPath: &*path] }
}

fn panel(kind: &'static str) -> *mut AnyObject {
    let main = MainThreadMarker::new().expect("GPUI opens panels on the main thread");
    let panel = Panel::alloc(main).set_ivars(PanelState {
        kind,
        ..PanelState::default()
    });
    // SAFETY: `NSObject`'s initializer.
    let panel: Retained<Panel> = unsafe { msg_send![super(panel), init] };
    Retained::autorelease_ptr(panel).cast()
}

/// Closes the oldest panel with these paths, or as Cancel without any.
pub(super) fn answer_panel(paths: Vec<String>) -> Result<(), String> {
    let shown = SHOWN.with_borrow_mut(|shown| (!shown.is_empty()).then(|| shown.remove(0)));
    let (panel, done) = shown.ok_or("the app shows no open or save panel")?;
    let response = isize::from(!paths.is_empty());
    *panel.ivars().paths.borrow_mut() = paths;
    done.call((response,));
    Ok(())
}

extern "C-unwind" fn open_panel(_: &AnyClass, _: Sel) -> *mut AnyObject {
    panel("open")
}

extern "C-unwind" fn save_panel(_: &AnyClass, _: Sel) -> *mut AnyObject {
    panel("save")
}

extern "C-unwind" fn open_url(_: &AnyObject, _: Sel, url: &AnyObject) -> Bool {
    record(format!("open {}", string(url)));
    Bool::YES
}

extern "C-unwind" fn reveal(_: &AnyObject, _: Sel, path: &AnyObject, _: &AnyObject) -> Bool {
    record(format!("reveal {}", string(path)));
    Bool::YES
}

extern "C-unwind" fn show_all(_: &NSApplication, _: Sel, _: *mut AnyObject) {
    record("show all apps");
}

extern "C-unwind" fn full_screen(_: &NSWindow, _: Sel, _: *mut AnyObject) {
    record("full screen");
}

extern "C-unwind" fn minimize(_: &NSWindow, _: Sel, _: *mut AnyObject) {
    record("minimize");
}

extern "C-unwind" fn move_window(_: &NSWindow, _: Sel, _: *mut AnyObject) {
    record("move the window");
}

/// GPUI then goes on with the drag inside the app.
extern "C-unwind" fn drag_out(
    _: &AnyObject,
    _: Sel,
    items: &AnyObject,
    _: *mut AnyObject,
    _: *mut AnyObject,
) -> *mut AnyObject {
    // SAFETY: `items` is an array of `NSDraggingItem`s, each with its writer.
    let first: Option<Retained<AnyObject>> = unsafe {
        let item: Option<Retained<AnyObject>> = msg_send![items, firstObject];
        item.and_then(|item| msg_send![&*item, item])
    };
    let first = first.map_or_else(String::new, |item| string(&item));
    record(format!("drag out {first}"));
    std::ptr::null_mut()
}

/// # Safety
/// Call it before any window or app exists.
pub(super) unsafe fn install(application: &AnyClass) {
    type App = extern "C-unwind" fn(&NSApplication, Sel, *mut AnyObject);
    type Window = extern "C-unwind" fn(&NSWindow, Sel, *mut AnyObject);
    type Panel = extern "C-unwind" fn(&AnyClass, Sel) -> *mut AnyObject;
    let window = class!(NSWindow);
    let workspace = class!(NSWorkspace);
    // SAFETY: Every function has the signature its encoding states, which is
    // the one AppKit declares.
    unsafe {
        replace!(
            class!(NSOpenPanel).metaclass(),
            sel!(openPanel),
            c"@@:",
            open_panel,
            Panel
        );
        replace!(
            class!(NSSavePanel).metaclass(),
            sel!(savePanel),
            c"@@:",
            save_panel,
            Panel
        );
        replace!(
            workspace,
            sel!(openURL:),
            c"B@:@",
            open_url,
            extern "C-unwind" fn(&AnyObject, Sel, &AnyObject) -> Bool
        );
        replace!(
            workspace,
            sel!(selectFile:inFileViewerRootedAtPath:),
            c"B@:@@",
            reveal,
            extern "C-unwind" fn(&AnyObject, Sel, &AnyObject, &AnyObject) -> Bool
        );
        replace!(
            application,
            sel!(unhideAllApplications:),
            c"v@:@",
            show_all,
            App
        );
        replace!(
            window,
            sel!(toggleFullScreen:),
            c"v@:@",
            full_screen,
            Window
        );
        replace!(window, sel!(miniaturize:), c"v@:@", minimize, Window);
        replace!(
            window,
            sel!(performWindowDragWithEvent:),
            c"v@:@",
            move_window,
            Window
        );
        replace!(
            class!(NSView),
            sel!(beginDraggingSessionWithItems:event:source:),
            c"@@:@@@",
            drag_out,
            extern "C-unwind" fn(
                &AnyObject,
                Sel,
                &AnyObject,
                *mut AnyObject,
                *mut AnyObject,
            ) -> *mut AnyObject
        );
    }
}
