//! The helper process that shows the alert.
#![allow(unsafe_code)]

use block2::RcBlock;
use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSAlertSecondButtonReturn, NSAlertStyle, NSApplication,
    NSApplicationActivationPolicy, NSEvent, NSEventMask, NSModalResponse,
};
use objc2_core_foundation::{CFArray, CFDictionary, CFRetained, CFString, CFType};
use objc2_core_graphics::{
    CGWindowListCopyWindowInfo, CGWindowListOption, kCGNullWindowID, kCGWindowOwnerName,
};
use objc2_foundation::NSString;
use std::{process::ExitCode, ptr::NonNull, time::Duration};

/// Makes this executable the helper; its value is the alert.
pub(super) const ALERT_ENV: &str = "CATE_DESKTOP_UNRESPONSIVE_ALERT";
pub(super) const ASK: &str = "ask";
/// Asks, and says that a commit message goes with a reload.
pub(super) const ASK_COMMIT: &str = "ask-commit";
pub(super) const UNSENT: &str = "unsent";
const CRASHING: &str = "crashing";
/// Any other exit, a failed helper too, keeps waiting.
pub(super) const RELOAD: u8 = 43;

const ESCAPE: u16 = 53;
const CHECK: Duration = Duration::from_secs(1);

/// Who draws the system's permission and password dialogs.
const SYSTEM_DIALOGS: [&str; 4] = [
    "UserNotificationCenter",
    "SecurityAgent",
    "universalAccessAuthWarn",
    "coreautha",
];

/// Shows the alert, when this process is its helper. It then always has a
/// status: `main` takes none for an app that opens.
pub(in crate::native_ui) fn run() -> Option<ExitCode> {
    std::env::var_os(ALERT_ENV).map(|alert| help(&alert.to_string_lossy()))
}

fn help(alert: &str) -> ExitCode {
    let Some(main) = MainThreadMarker::new() else {
        return ExitCode::FAILURE;
    };
    // The alert has no one to answer to once the app is gone.
    let app = rustix::process::getppid();
    std::thread::spawn(move || {
        while rustix::process::getppid() == app {
            std::thread::sleep(CHECK);
        }
        std::process::exit(1);
    });
    // The app may only be waiting for the person to answer the system. It
    // gets as long again once that dialog is gone.
    if system_dialog() {
        while system_dialog() {
            std::thread::sleep(CHECK);
        }
        return ExitCode::SUCCESS;
    }
    if show(alert, main) == NSAlertSecondButtonReturn {
        ExitCode::from(RELOAD)
    } else {
        ExitCode::SUCCESS
    }
}

/// Whether an app that keeps crashing starts once more.
pub(in crate::native_ui) fn ask_about_crashes() -> bool {
    MainThreadMarker::new().is_some_and(|main| show(CRASHING, main) == NSAlertFirstButtonReturn)
}

/// The button the person chose.
fn show(alert: &str, main: MainThreadMarker) -> NSModalResponse {
    let app = NSApplication::sharedApplication(main);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let question = NSAlert::new(main);
    question.setAlertStyle(if alert == CRASHING {
        NSAlertStyle::Critical
    } else {
        NSAlertStyle::Warning
    });
    let declines = if alert == CRASHING {
        NSAlertSecondButtonReturn
    } else {
        NSAlertFirstButtonReturn
    };
    let (message, detail, buttons): (_, _, &[&str]) = match alert {
        CRASHING => (
            "This window keeps crashing.",
            "Reason: crashed. Your workspaces keep running.",
            &["Reload", "Close Window"],
        ),
        UNSENT => (
            "Cate cannot reload yet",
            "Unsaved text in an Editor has not reached its workspace, and reloading would lose it.",
            &["Keep Waiting"],
        ),
        ASK_COMMIT => (
            "Cate is not responding",
            "This window has become unresponsive. Reloading loses the commit message you have not committed.",
            &["Keep Waiting", "Reload"],
        ),
        _ => (
            "Cate is not responding",
            "This window has become unresponsive.",
            &["Keep Waiting", "Reload"],
        ),
    };
    question.setMessageText(&NSString::from_str(message));
    question.setInformativeText(&NSString::from_str(detail));
    for button in buttons {
        question.addButtonWithTitle(&NSString::from_str(button));
    }
    // Return picks the first button; Escape does so only in an alert with a
    // button named Cancel.
    let escape = RcBlock::new(move |event: NonNull<NSEvent>| {
        // SAFETY: AppKit passes a live event for the call.
        if unsafe { event.as_ref() }.keyCode() == ESCAPE {
            NSApplication::sharedApplication(main).stopModalWithCode(declines);
            std::ptr::null_mut()
        } else {
            event.as_ptr()
        }
    });
    // SAFETY: the block returns the event it was given, or null.
    let _monitor = unsafe {
        NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &escape)
    };
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
    question.runModal()
}

/// Whether a system permission or password dialog is on screen.
fn system_dialog() -> bool {
    let Some(windows) =
        CGWindowListCopyWindowInfo(CGWindowListOption::OptionOnScreenOnly, kCGNullWindowID)
    else {
        return false;
    };
    // SAFETY: documented as an array of dictionaries with string keys.
    let windows: CFRetained<CFArray<CFDictionary<CFString, CFType>>> =
        unsafe { CFRetained::cast_unchecked(windows) };
    // SAFETY: a constant of the framework.
    let owner = unsafe { kCGWindowOwnerName };
    windows.iter().any(|window| {
        window
            .get(owner)
            .and_then(|name| name.downcast::<CFString>().ok())
            .is_some_and(|name| SYSTEM_DIALOGS.contains(&name.to_string().as_str()))
    })
}
