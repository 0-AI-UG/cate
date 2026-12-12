//! The signal handler that tells the supervisor about a fault.
#![allow(unsafe_code)]

use std::{
    ffi::{c_int, c_void},
    io,
    os::fd::AsRawFd,
    ptr,
    sync::{
        OnceLock,
        atomic::{AtomicI32, Ordering},
    },
};

/// macOS `struct sigaction`.
#[repr(C)]
#[derive(Clone, Copy)]
struct Action {
    handler: usize,
    mask: u32,
    flags: c_int,
}

unsafe extern "C" {
    fn sigaction(signal: c_int, action: *const Action, previous: *mut Action) -> c_int;
    fn raise(signal: c_int) -> c_int;
    fn write(file: c_int, bytes: *const c_void, count: usize) -> isize;
}

const SA_ONSTACK: c_int = 1;

/// The signals of a process that cannot go on: SIGILL, SIGTRAP, SIGABRT,
/// SIGFPE, SIGBUS and SIGSEGV. Ending the app from outside uses others.
const FAULTS: [c_int; 6] = [4, 5, 6, 8, 10, 11];

static PIPE: AtomicI32 = AtomicI32::new(-1);
static PREVIOUS: OnceLock<[Action; FAULTS.len()]> = OnceLock::new();

/// Reports a fault of this process on `pipe`, which stays open until the end.
pub(super) fn report_crashes(pipe: &impl AsRawFd) -> io::Result<()> {
    let mut previous = [Action {
        handler: 0,
        mask: 0,
        flags: 0,
    }; FAULTS.len()];
    for (signal, action) in FAULTS.into_iter().zip(&mut previous) {
        // SAFETY: a null action only reads the current one into `action`.
        if unsafe { sigaction(signal, ptr::null(), action) } != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    PIPE.store(pipe.as_raw_fd(), Ordering::Release);
    if PREVIOUS.set(previous).is_err() {
        return Ok(());
    }
    let reports = Action {
        handler: crashed as extern "C" fn(c_int) as usize,
        mask: 0,
        // On the alternate stack, so that a stack overflow reaches it too.
        flags: SA_ONSTACK,
    };
    for signal in FAULTS {
        // SAFETY: `crashed` only makes async-signal-safe calls.
        if unsafe { sigaction(signal, &reports, ptr::null_mut()) } != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Reports the fault, then lets it take its usual course.
extern "C" fn crashed(signal: c_int) {
    let byte = [super::CRASHED];
    // SAFETY: write, sigaction and raise are async-signal-safe.
    unsafe {
        write(PIPE.load(Ordering::Acquire), byte.as_ptr().cast(), 1);
        if let Some(previous) = PREVIOUS.get()
            && let Some(index) = FAULTS.iter().position(|fault| *fault == signal)
        {
            sigaction(signal, &previous[index], ptr::null_mut());
        }
        // Delivered once this handler returns.
        raise(signal);
    }
}
