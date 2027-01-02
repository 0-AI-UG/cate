//! Reads the tree AccessKit publishes to AppKit, as an assistive tool would,
//! but without leaving the process. The first read turns the tree on.

use super::{content_size, string};
use cate_desktop::e2e_channel::driver::Element;
use objc2::{msg_send, rc::Retained, runtime::AnyObject, sel};
use objc2_app_kit::NSWindow;
use objc2_core_foundation::CGRect;
use std::sync::atomic::{AtomicBool, Ordering};

const MAX_DEPTH: usize = 64;

static READ: AtomicBool = AtomicBool::new(false);

/// Whether a request turned the tree on.
pub(super) fn was_read() -> bool {
    READ.load(Ordering::Relaxed)
}

pub(super) fn elements(window: &NSWindow) -> Vec<Element> {
    READ.store(true, Ordering::Relaxed);
    gpui_kit::build_every_accessibility_tree();
    let mut elements = Vec::new();
    if let Some(view) = window.contentView() {
        collect(window, &view, 0, &mut elements);
    }
    elements
}

fn collect(window: &NSWindow, object: &AnyObject, depth: usize, elements: &mut Vec<Element>) {
    if depth > MAX_DEPTH {
        return;
    }
    // SAFETY: NSAccessibility getters of a live object on the main thread,
    // each sent only to an object that implements it.
    let children: Option<Retained<AnyObject>> = unsafe {
        macro_rules! read {
            ($name:ident, $default:expr) => {
                if msg_send![object, respondsToSelector: sel!($name)] {
                    msg_send![object, $name]
                } else {
                    $default
                }
            };
        }
        let text = |object: Option<Retained<AnyObject>>| {
            object.map_or_else(String::new, |object| string(&object))
        };
        let role: Option<Retained<AnyObject>> = read!(accessibilityRole, None);
        let label: Option<Retained<AnyObject>> = read!(accessibilityLabel, None);
        // AccessKit publishes a control's name as its title.
        let title: Option<Retained<AnyObject>> = read!(accessibilityTitle, None);
        let value: Option<Retained<AnyObject>> = read!(accessibilityValue, None);
        let subrole: Option<Retained<AnyObject>> = read!(accessibilitySubrole, None);
        let help: Option<Retained<AnyObject>> = read!(accessibilityHelp, None);
        let frame: CGRect = read!(accessibilityFrame, CGRect::ZERO);
        let frame = window.convertRectFromScreen(frame);
        elements.push(Element {
            depth,
            role: text(role),
            label: text(label.or(title)),
            value: text(value),
            subrole: text(subrole),
            help: text(help),
            x: frame.origin.x,
            y: content_size(window).1 - frame.origin.y - frame.size.height,
            width: frame.size.width,
            height: frame.size.height,
            focused: read!(isAccessibilityFocused, false),
            enabled: read!(isAccessibilityEnabled, false),
            selected: read!(isAccessibilitySelected, false),
            modal: read!(isAccessibilityModal, false),
        });
        read!(accessibilityChildren, None)
    };
    let Some(children) = children else { return };
    // SAFETY: `accessibilityChildren` is an `NSArray`, retained here.
    let count: usize = unsafe { msg_send![&*children, count] };
    for index in 0..count {
        // SAFETY: `index` is below `count`.
        let child: Retained<AnyObject> = unsafe { msg_send![&*children, objectAtIndex: index] };
        collect(window, &child, depth + 1, elements);
    }
}

/// What an assistive tool gets when it asks this window for its focused element.
pub(super) fn focused(window: &NSWindow) -> String {
    if !was_read() {
        return String::new();
    }
    // SAFETY: NSAccessibility getters on the main thread, each sent only to an
    // object that implements it.
    unsafe {
        let Some(element): Option<Retained<AnyObject>> =
            msg_send![window, accessibilityFocusedUIElement]
        else {
            return String::new();
        };
        let text = |object: Option<Retained<AnyObject>>| {
            object.map_or_else(String::new, |object| string(&object))
        };
        let role: Option<Retained<AnyObject>> = msg_send![&*element, accessibilityRole];
        let label: Option<Retained<AnyObject>> = msg_send![&*element, accessibilityLabel];
        let title: Option<Retained<AnyObject>> = msg_send![&*element, accessibilityTitle];
        format!("{} {}", text(role), text(label.or(title)))
    }
}
