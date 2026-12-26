//! Builds events and hands them to `NSApplication sendEvent:`, where AppKit
//! itself delivers real ones. Nothing is posted to the global event stream.

use super::{application, content_size, emulation, main_display_height, string};
use cate_desktop::e2e_channel::driver::{MouseButton, MousePhase};
use objc2::{
    class,
    encode::{Encoding, RefEncode},
    msg_send,
    rc::Retained,
    runtime::{AnyObject, Bool},
    sel,
};
use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSEventType, NSWindow};
use objc2_core_foundation::CGPoint;
use objc2_foundation::{NSRange, NSString};
use std::ffi::{CString, c_void};

#[repr(C)]
struct CgEvent {
    _opaque: [u8; 0],
}

// SAFETY: The encoding AppKit declares for a `CGEventRef`.
unsafe impl RefEncode for CgEvent {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct("__CGEvent", &[]));
}

/// A source with its own key state, so keys the person holds do not leak in.
const PRIVATE_STATE: i32 = -1;
const SCROLL_PIXELS: u32 = 0;
const SCROLL_LINES: u32 = 1;
const SCROLL_PHASE: u32 = 99;
const BUTTON_NUMBER: u32 = 3;
/// A trackpad gesture and its fields. CoreGraphics does not declare them;
/// AppKit reads a magnification from them.
const GESTURE: u32 = 29;
const GESTURE_KIND: u32 = 110;
const GESTURE_ZOOM: i64 = 8;
const GESTURE_VALUE: u32 = 113;
const GESTURE_PHASE: u32 = 132;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventSourceCreate(state: i32) -> *mut c_void;
    fn CGEventCreateKeyboardEvent(source: *mut c_void, key: u16, down: bool) -> *mut CgEvent;
    fn CGEventCreateScrollWheelEvent2(
        source: *mut c_void,
        units: u32,
        wheels: u32,
        vertical: i32,
        horizontal: i32,
        depth: i32,
    ) -> *mut CgEvent;
    fn CGEventCreate(source: *mut c_void) -> *mut CgEvent;
    fn CGEventSetType(event: *mut CgEvent, kind: u32);
    fn CGEventSetDoubleValueField(event: *mut CgEvent, field: u32, value: f64);
    fn CGEventSetFlags(event: *mut CgEvent, flags: u64);
    fn CGEventSetLocation(event: *mut CgEvent, location: CGPoint);
    fn CGEventSetIntegerValueField(event: *mut CgEvent, field: u32, value: i64);
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(object: *const c_void);
}

fn now() -> f64 {
    // SAFETY: Standard accessors.
    unsafe {
        let process: Retained<AnyObject> = msg_send![class!(NSProcessInfo), processInfo];
        msg_send![&*process, systemUptime]
    }
}

pub(super) fn mouse(
    window: &NSWindow,
    phase: MousePhase,
    button: MouseButton,
    (x, y): (f64, f64),
    clicks: isize,
    held: &str,
) -> Result<(), String> {
    let kind = match (phase, button) {
        (MousePhase::Move, _) => NSEventType::MouseMoved,
        (MousePhase::Down, MouseButton::Left) => NSEventType::LeftMouseDown,
        (MousePhase::Drag, MouseButton::Left) => NSEventType::LeftMouseDragged,
        (MousePhase::Up, MouseButton::Left) => NSEventType::LeftMouseUp,
        (MousePhase::Down, MouseButton::Right) => NSEventType::RightMouseDown,
        (MousePhase::Drag, MouseButton::Right) => NSEventType::RightMouseDragged,
        (MousePhase::Up, MouseButton::Right) => NSEventType::RightMouseUp,
        (MousePhase::Down, MouseButton::Middle) => NSEventType::OtherMouseDown,
        (MousePhase::Drag, MouseButton::Middle) => NSEventType::OtherMouseDragged,
        (MousePhase::Up, MouseButton::Middle) => NSEventType::OtherMouseUp,
    };
    let location = CGPoint::new(x, content_size(window).1 - y);
    emulation::pointer_is_at(location);
    let pressure: f32 = if matches!(phase, MousePhase::Down | MousePhase::Drag) {
        1.0
    } else {
        0.0
    };
    let mut flags = 0;
    for key in held.split('-').filter(|key| !key.is_empty()) {
        flags |= modifier(key).ok_or_else(|| format!("unknown modifier in {held}"))?;
    }
    let modifiers = NSEventModifierFlags::from_bits_retain(flags as usize);
    // SAFETY: The standard constructor for a mouse event.
    let event: Option<Retained<NSEvent>> = unsafe {
        msg_send![class!(NSEvent), mouseEventWithType: kind,
            location: location,
            modifierFlags: modifiers,
            timestamp: now(),
            windowNumber: window.windowNumber(),
            context: std::ptr::null_mut::<AnyObject>(),
            eventNumber: 0isize,
            clickCount: clicks,
            pressure: pressure]
    };
    let mut event = event.ok_or("AppKit built no mouse event")?;
    let number = match button {
        MouseButton::Left => 0,
        MouseButton::Right => 1,
        MouseButton::Middle => 2,
    };
    if number != 0 && phase != MousePhase::Move {
        // The constructor leaves the button number at 0, which GPUI reads as
        // a left click.
        // SAFETY: The event owns the `CGEventRef` it returns, and the new
        // event copies it.
        event = unsafe {
            let raw: *mut CgEvent = msg_send![&*event, CGEvent];
            if raw.is_null() {
                return Err("the click has no system event".into());
            }
            CGEventSetIntegerValueField(raw, BUTTON_NUMBER, number);
            let event: Option<Retained<NSEvent>> =
                msg_send![class!(NSEvent), eventWithCGEvent: raw];
            event.ok_or("AppKit built no click")?
        };
    }
    if phase == MousePhase::Move {
        // AppKit delivers moves through the view's tracking area, which
        // follows the real pointer.
        let view = window.firstResponder().ok_or("no view receives the move")?;
        emulation::deliver_move(&view, &event);
    } else {
        application().sendEvent(&event);
    }
    Ok(())
}

pub(super) fn scroll(
    window: &NSWindow,
    at: (f64, f64),
    (dx, dy): (i32, i32),
) -> Result<(), String> {
    // SAFETY: Event constructors and setters.
    unsafe {
        let source = CGEventSourceCreate(PRIVATE_STATE);
        let raw = CGEventCreateScrollWheelEvent2(source, SCROLL_PIXELS, 2, dy, dx, 0);
        CFRelease(source);
        if !raw.is_null() {
            CGEventSetIntegerValueField(raw, SCROLL_PHASE, 2);
        }
        // The event names no window, so it goes to the one the test chose.
        window.sendEvent(&*event_at(window, raw, at)?);
    }
    Ok(())
}

pub(super) fn wheel(window: &NSWindow, at: (f64, f64), notches: i32) -> Result<(), String> {
    // SAFETY: Event constructors.
    unsafe {
        let source = CGEventSourceCreate(PRIVATE_STATE);
        let raw = CGEventCreateScrollWheelEvent2(source, SCROLL_LINES, 1, notches, 0, 0);
        CFRelease(source);
        // The event names no window, so it goes to the one the test chose.
        window.sendEvent(&*event_at(window, raw, at)?);
    }
    Ok(())
}

pub(super) fn pinch(window: &NSWindow, at: (f64, f64), percent: i32) -> Result<(), String> {
    // SAFETY: Event constructors and setters.
    unsafe {
        let source = CGEventSourceCreate(PRIVATE_STATE);
        let raw = CGEventCreate(source);
        CFRelease(source);
        if !raw.is_null() {
            CGEventSetType(raw, GESTURE);
            CGEventSetIntegerValueField(raw, GESTURE_KIND, GESTURE_ZOOM);
            CGEventSetIntegerValueField(raw, GESTURE_PHASE, 2);
            CGEventSetDoubleValueField(raw, GESTURE_VALUE, f64::from(percent) / 100.0);
        }
        let event = event_at(window, raw, at)?;
        // AppKit delivers a gesture to the view where the fingers began it.
        let view = window
            .firstResponder()
            .ok_or("no view receives the pinch")?;
        let () = msg_send![&*view, magnifyWithEvent: &*event];
    }
    Ok(())
}

/// The event of `raw`, which this releases, at a point of the window's content.
///
/// # Safety
/// `raw` is null or an event this owns.
unsafe fn event_at(
    window: &NSWindow,
    raw: *mut CgEvent,
    (x, y): (f64, f64),
) -> Result<Retained<NSEvent>, String> {
    if raw.is_null() {
        return Err("CoreGraphics built no event".into());
    }
    // A wheel event carries a screen position from the top left of the main
    // display; AppKit turns it into a window position when there is a window.
    // Without one `locationInWindow` is that position measured from the bottom.
    let height = content_size(window).1;
    // SAFETY: Standard accessors; the event is released once.
    unsafe {
        CGEventSetLocation(raw, CGPoint::new(x, main_display_height() - (height - y)));
        let event: Option<Retained<NSEvent>> = msg_send![class!(NSEvent), eventWithCGEvent: raw];
        CFRelease(raw.cast());
        event.ok_or_else(|| "AppKit built no event".into())
    }
}

const COMMAND: u64 = 1 << 20;
const OPTION: u64 = 1 << 19;
const CONTROL: u64 = 1 << 18;
const SHIFT: u64 = 1 << 17;
/// Arrow and function keys carry these, as on a real keyboard.
const FUNCTION: u64 = (1 << 23) | (1 << 21);

/// AppKit and CoreGraphics number the modifiers alike.
fn modifier(key: &str) -> Option<u64> {
    Some(match key {
        "cmd" => COMMAND,
        "alt" => OPTION,
        "ctrl" => CONTROL,
        "shift" => SHIFT,
        _ => return None,
    })
}

fn named(key: &str) -> Option<(u16, u64)> {
    Some(match key {
        "enter" => (36, 0),
        "tab" => (48, 0),
        "space" => (49, 0),
        "backspace" => (51, 0),
        "delete" => (117, FUNCTION),
        "escape" => (53, 0),
        "left" => (123, FUNCTION),
        "right" => (124, FUNCTION),
        "down" => (125, FUNCTION),
        "up" => (126, FUNCTION),
        "home" => (115, FUNCTION),
        "end" => (119, FUNCTION),
        "pageup" => (116, FUNCTION),
        "pagedown" => (121, FUNCTION),
        _ => return None,
    })
}

pub(super) fn key(chord: &str) -> Result<(), String> {
    let mut flags = 0;
    let mut rest = chord;
    while let Some((modifier, key)) = rest.split_once('-').filter(|(_, key)| !key.is_empty()) {
        flags |= self::modifier(modifier).ok_or_else(|| format!("unknown modifier in {chord}"))?;
        rest = key;
    }
    let (code, extra) = named(rest)
        .or_else(|| {
            let mut characters = rest.chars();
            let key = characters.next().filter(|_| characters.next().is_none())?;
            // With the Shift that types the key here: `/` is Shift-7 on a
            // German keyboard.
            key_for(key)
        })
        .ok_or_else(|| format!("no key for {chord} on this keyboard layout"))?;
    press(|down| keyboard_event(code, flags | extra, down))
}

pub(super) fn text(text: &str) -> Result<(), String> {
    for character in text.chars() {
        match key_for(character) {
            Some((code, flags)) => press(|down| keyboard_event(code, flags, down))?,
            None => press(|down| character_event(character, down))?,
        }
    }
    Ok(())
}

/// Gives the first responder what an input method gives it: the text being
/// composed (`marked`), or the text it commits.
pub(super) fn compose(text: &str, marked: bool) -> Result<(), String> {
    activate_text_input()?;
    let window = application().keyWindow().ok_or("no window takes keys")?;
    let view = window.firstResponder().ok_or("nothing takes text")?;
    let text_length = text.encode_utf16().count();
    let text = NSString::from_str(text);
    // `NSNotFound` as a location stands for where the input method is.
    let here = NSRange::new(isize::MAX as usize, 0);
    // SAFETY: The messages of `NSTextInputClient`, which GPUI's view takes.
    unsafe {
        if !msg_send![&*view, respondsToSelector: sel!(insertText:replacementRange:)] {
            return Err("the first responder takes no composed text".into());
        }
        if marked {
            let selected = NSRange::new(text_length, 0);
            let () = msg_send![&*view, setMarkedText: &*text, selectedRange: selected, replacementRange: here];
        } else {
            let () = msg_send![&*view, insertText: &*text, replacementRange: here];
        }
    }
    Ok(())
}

fn press(event: impl Fn(bool) -> Option<Retained<NSEvent>>) -> Result<(), String> {
    activate_text_input()?;
    for down in [true, false] {
        let event = event(down).ok_or("AppKit built no key event")?;
        application().sendEvent(&event);
    }
    Ok(())
}

/// Makes the first responder's `NSTextInputContext` the current one, as it is
/// in a real key window. Because macOS knows this app is inactive, the context
/// does not stay current after `becomeKeyWindow`, and a context that is not
/// current swallows key events without inserting their text.
fn activate_text_input() -> Result<(), String> {
    let window = application().keyWindow().ok_or("no window takes keys")?;
    let Some(responder) = window.firstResponder() else {
        return Ok(());
    };
    // SAFETY: Standard accessors; only an `NSView` has an input context.
    unsafe {
        if !msg_send![&*responder, isKindOfClass: class!(NSView)] {
            return Ok(());
        }
        let wanted: Option<Retained<AnyObject>> = msg_send![&*responder, inputContext];
        let current: Option<Retained<AnyObject>> =
            msg_send![class!(NSTextInputContext), currentInputContext];
        if let Some(wanted) = wanted
            && current.is_none_or(|current| !std::ptr::eq(&*current, &*wanted))
        {
            let () = msg_send![&*wanted, activate];
        }
    }
    Ok(())
}

/// The key and modifiers that type `character` on the current layout.
fn key_for(character: char) -> Option<(u16, u64)> {
    if character == '\n' {
        return named("enter");
    }
    // The letter, digit and punctuation keys.
    (0..51)
        .filter(|code| !matches!(code, 36 | 48))
        .flat_map(|code| [(code, 0), (code, SHIFT)])
        .find(|&(code, flags)| {
            keyboard_event(code, flags, true).is_some_and(|event| {
                // SAFETY: `event` is a key event, so it has characters.
                let typed: Option<Retained<AnyObject>> = unsafe { msg_send![&*event, characters] };
                typed.is_some_and(|typed| string(&typed) == character.to_string())
            })
        })
}

fn keyboard_event(code: u16, flags: u64, down: bool) -> Option<Retained<NSEvent>> {
    // SAFETY: Event constructors and setters; the event is released once.
    unsafe {
        let source = CGEventSourceCreate(PRIVATE_STATE);
        let raw = CGEventCreateKeyboardEvent(source, code, down);
        CFRelease(source);
        if raw.is_null() {
            return None;
        }
        CGEventSetFlags(raw, flags);
        let event = msg_send![class!(NSEvent), eventWithCGEvent: raw];
        CFRelease(raw.cast());
        event
    }
}

/// A key press that carries a character the layout has no key for.
fn character_event(character: char, down: bool) -> Option<Retained<NSEvent>> {
    let text = CString::new(character.to_string()).ok()?;
    let kind = if down {
        NSEventType::KeyDown
    } else {
        NSEventType::KeyUp
    };
    // SAFETY: The standard constructors for a string and a key event.
    unsafe {
        let text: Retained<AnyObject> =
            msg_send![class!(NSString), stringWithUTF8String: text.as_ptr()];
        msg_send![class!(NSEvent), keyEventWithType: kind,
            location: CGPoint::ZERO,
            modifierFlags: NSEventModifierFlags::empty(),
            timestamp: now(),
            windowNumber: 0isize,
            context: std::ptr::null_mut::<AnyObject>(),
            characters: &*text,
            charactersIgnoringModifiers: &*text,
            isARepeat: Bool::NO,
            keyCode: 0u16]
    }
}
