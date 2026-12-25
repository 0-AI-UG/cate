//! The colors GPUI drew, read from the frame it hands to the GPU. Unlike a
//! picture of the window they are there while the display sleeps.

use gpui_kit::{App, AsyncApp, Bounds, Window, point, px, size};
use objc2::{msg_send, rc::Retained, runtime::AnyObject};
use objc2_app_kit::NSWindow;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::cell::OnceCell;

thread_local! {
    static APP: OnceCell<AsyncApp> = const { OnceCell::new() };
}

/// Lets the driver read the running app's windows.
pub(crate) fn attach(cx: &mut App) {
    APP.with(|app| {
        let _ = app.set(cx.to_async());
    });
}

/// Each color of the letters and icons drawn in this part of the window.
pub(super) fn drawn(
    window: &NSWindow,
    (x, y): (f64, f64),
    (width, height): (f64, f64),
) -> Result<Vec<String>, String> {
    let [x, y, width, height] = [x, y, width, height].map(|value| value as f32);
    let part = Bounds::new(point(px(x), px(y)), size(px(width), px(height)));
    read(window, |window| colors_in(window, part))
}

/// What `read` finds in GPUI's side of this native window.
pub(super) fn read<T>(window: &NSWindow, read: impl Fn(&Window) -> T) -> Result<T, String> {
    update(window, |window, _| read(window))
}

/// Does `update` in GPUI's side of this native window.
pub(super) fn update<T>(
    window: &NSWindow,
    update: impl Fn(&mut Window, &mut App) -> T,
) -> Result<T, String> {
    let app = APP
        .with(|app| app.get().cloned())
        .ok_or("the app has not started")?;
    let number = window.windowNumber();
    app.update(|cx| {
        for handle in cx.windows() {
            let found = handle.update(cx, |_, window, cx| {
                (native_number(window) == Some(number)).then(|| update(window, cx))
            });
            if let Ok(Some(found)) = found {
                return Ok(found);
            }
        }
        Err(format!("GPUI has no window {number}"))
    })
}

fn native_number(window: &Window) -> Option<isize> {
    let RawWindowHandle::AppKit(handle) = HasWindowHandle::window_handle(window).ok()?.as_raw()
    else {
        return None;
    };
    // SAFETY: The handle names this open window's own view, on the main thread.
    unsafe {
        let view: &AnyObject = handle.ns_view.cast().as_ref();
        let window: Option<Retained<NSWindow>> = msg_send![view, window];
        window.map(|window| window.windowNumber())
    }
}

fn colors_in(window: &Window, part: Bounds<gpui_kit::Pixels>) -> Vec<String> {
    let part = part.scale(window.scale_factor());
    let scene = window.rendered_scene();
    let plain = scene.monochrome_sprites.iter();
    let plain = plain.map(|sprite| (sprite.bounds, sprite.content_mask.bounds, sprite.color));
    let smoothed = scene.subpixel_sprites.iter();
    let smoothed = smoothed.map(|sprite| (sprite.bounds, sprite.content_mask.bounds, sprite.color));
    let mut colors: Vec<_> = plain
        .chain(smoothed)
        .filter(|(bounds, mask, color)| {
            color.a > 0.0 && !bounds.intersect(mask).intersect(&part).is_empty()
        })
        .map(|(_, _, color)| format!("#{:08x}", u32::from(color.to_rgb())))
        .collect();
    colors.sort();
    colors.dedup();
    colors
}
