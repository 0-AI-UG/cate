//! The C interface of the core (`ios/Cate/Core/CateCore.h`).
//!
//! This is the one unsafe module of the crate. It is unavoidable: Swift calls
//! Rust through C, so the functions must be exported unmangled and read
//! pointers the app owns. The contract is strings only, so there is nothing
//! to lay out in memory, and no binding generator is needed. The rules the
//! app keeps: a core pointer comes from `cate_core_create` and is used until
//! `cate_core_destroy`, once; strings are NUL-terminated UTF-8 and only
//! borrowed for the call; the callback may run on the core's thread.

#![allow(unsafe_code)]

use crate::{Core, Event};
use cate_protocol::pairing::pairing_link_code;
use std::{
    ffi::{CStr, CString, c_char, c_void},
    ptr,
};

/// The core asks the app; `id` is what `cate_core_answer` takes.
const REQUEST: i32 = 0;
/// The call `id` succeeded with `json`.
const REPLY: i32 = 1;
/// The call `id` failed; `json` is the message, not JSON.
const FAILURE: i32 = 2;

pub type CateCallback = unsafe extern "C" fn(
    context: *mut c_void,
    kind: i32,
    id: u64,
    method: *const c_char,
    json: *const c_char,
);

pub struct CateCore(Core);

struct Target {
    callback: CateCallback,
    context: *mut c_void,
}

// SAFETY: the app's contract is that its context may be used from the core's
// thread; the core only hands it back.
unsafe impl Send for Target {}
// SAFETY: as above; the context is never read here.
unsafe impl Sync for Target {}

impl Target {
    fn deliver(&self, event: Event) {
        let (kind, id, method, json) = match event {
            Event::Request { id, method, params } => {
                (REQUEST, id, method.to_owned(), params.to_string())
            }
            Event::Reply { id, result } => match result {
                Ok(json) => (REPLY, id, String::new(), json),
                Err(message) => (FAILURE, id, String::new(), message),
            },
        };
        // JSON text holds no NUL; an error message with one is cut there.
        let c_string = |text: String| {
            CString::new(text.split('\0').next().unwrap_or_default()).unwrap_or_default()
        };
        let (method, json) = (c_string(method), c_string(json));
        // SAFETY: both strings live until the call returns, and the callback
        // came with this context.
        unsafe { (self.callback)(self.context, kind, id, method.as_ptr(), json.as_ptr()) };
    }
}

/// # Safety
/// `text` is null or a NUL-terminated string that outlives the result.
unsafe fn text<'a>(text: *const c_char) -> Option<&'a str> {
    if text.is_null() {
        return None;
    }
    // SAFETY: not null, and the caller promises the terminator and lifetime.
    unsafe { CStr::from_ptr(text) }.to_str().ok()
}

/// Starts a core. Null when its thread cannot be started.
///
/// # Safety
/// `callback` must be callable with `context` from another thread until
/// `cate_core_destroy` returns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cate_core_create(
    callback: CateCallback,
    context: *mut c_void,
) -> *mut CateCore {
    let target = Target { callback, context };
    match Core::start(move |event| target.deliver(event)) {
        Ok(core) => Box::into_raw(Box::new(CateCore(core))),
        Err(_) => ptr::null_mut(),
    }
}

/// # Safety
/// `core` is from `cate_core_create` and not destroyed; the strings are
/// NUL-terminated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cate_core_call(
    core: *const CateCore,
    id: u64,
    method: *const c_char,
    json: *const c_char,
) {
    // SAFETY: the caller's contract above.
    let (core, method, json) = unsafe { (core.as_ref(), text(method), text(json)) };
    if let (Some(core), Some(method), Some(json)) = (core, method, json) {
        core.0.call(id, method, json);
    }
}

/// Answers the request `id`: with `ok`, `json` is its result, else the error.
///
/// # Safety
/// As `cate_core_call`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cate_core_answer(
    core: *const CateCore,
    id: u64,
    ok: bool,
    json: *const c_char,
) {
    // SAFETY: the caller's contract above.
    let (core, json) = unsafe { (core.as_ref(), text(json)) };
    if let Some(core) = core {
        let json = json.unwrap_or("null");
        core.0.answer(id, if ok { Ok(json) } else { Err(json) });
    }
}

/// Stops the core. No callback follows.
///
/// # Safety
/// `core` is from `cate_core_create`, destroyed once, and not from inside the
/// callback.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cate_core_destroy(core: *mut CateCore) {
    if !core.is_null() {
        // SAFETY: the box made by `cate_core_create`, given back once.
        drop(unsafe { Box::from_raw(core) });
    }
}

/// Whether `link` is a pairing link this app opens.
///
/// # Safety
/// `link` is null or NUL-terminated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cate_is_pairing_link(link: *const c_char) -> bool {
    // SAFETY: the caller's contract above.
    unsafe { text(link) }.is_some_and(|link| pairing_link_code(link).is_some())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    unsafe extern "C" fn record(
        context: *mut c_void,
        kind: i32,
        id: u64,
        method: *const c_char,
        json: *const c_char,
    ) {
        // SAFETY: the context is the sender the test keeps until after the
        // core is destroyed, and the strings are the core's.
        unsafe {
            let sender = &*context.cast::<mpsc::Sender<(i32, u64, String, String)>>();
            let owned = |p| text(p).unwrap_or_default().to_owned();
            let _ = sender.send((kind, id, owned(method), owned(json)));
        }
    }

    #[test]
    fn a_call_through_the_c_interface_boots_the_core_and_is_answered() {
        let (sender, events) = mpsc::channel::<(i32, u64, String, String)>();
        let context = ptr::from_ref(&sender).cast_mut().cast();
        // SAFETY: `sender` outlives the core, and every string is a literal.
        unsafe {
            let core = cate_core_create(record, context);
            cate_core_call(
                core,
                7,
                c"app.setActive".as_ptr(),
                c"{\"active\":true}".as_ptr(),
            );
            loop {
                let (kind, id, method, json) = events
                    .recv_timeout(std::time::Duration::from_secs(20))
                    .unwrap();
                if kind == REQUEST {
                    let answer: &CStr = match method.as_str() {
                        "app.info" => c"{\"device\":\"Phone\",\"features\":[]}",
                        _ => c"null",
                    };
                    cate_core_answer(core, id, true, answer.as_ptr());
                } else {
                    assert_eq!((kind, id, json.as_str()), (REPLY, 7, "null"));
                    break;
                }
            }
            cate_core_destroy(core);
            assert!(cate_is_pairing_link(c"cate-beta://pair?x".as_ptr()));
            assert!(!cate_is_pairing_link(c"cate://pair?x".as_ptr()));
        }
    }
}
