//! The main window's frame across launches (legacy boot `geometry`): a moved
//! or resized main window saves its frame to the device's shell state after a
//! short pause, and the first main window of the next launch opens there when
//! the frame is still on a connected display.

use super::{Request, WorkspacesView};
use gpui_kit::{App, Bounds, Context, Pixels, Task, Window, point, px, size};
use std::{cell::RefCell, rc::Rc, time::Duration};

/// Legacy `BOUNDS_DEBOUNCE_MS`.
const SAVE_DELAY: Duration = Duration::from_millis(300);
/// How much of a saved frame must lie on a display to restore it.
const MIN_VISIBLE: f32 = 64.0;

/// The saved frame, when it still shows on one of `displays`.
pub(super) fn restorable(
    saved: Option<[f32; 4]>,
    displays: &[Bounds<Pixels>],
) -> Option<Bounds<Pixels>> {
    let [x, y, width, height] = saved?;
    let bounds = Bounds::new(point(px(x), px(y)), size(px(width), px(height)));
    displays
        .iter()
        .any(|display| {
            let visible = bounds.intersect(display);
            visible.size.width >= px(MIN_VISIBLE) && visible.size.height >= px(MIN_VISIBLE)
        })
        .then_some(bounds)
}

/// The saved frame of the first main window, checked against the displays.
pub(super) fn restored(saved: Option<[f32; 4]>, cx: &App) -> Option<Bounds<Pixels>> {
    let displays: Vec<_> = cx
        .displays()
        .iter()
        .map(|display| display.bounds())
        .collect();
    restorable(saved, &displays)
}

fn saved(bounds: Bounds<Pixels>) -> [f32; 4] {
    [
        f32::from(bounds.origin.x),
        f32::from(bounds.origin.y),
        f32::from(bounds.size.width),
        f32::from(bounds.size.height),
    ]
}

/// Saves this main window's frame after it stops moving. A maximized or
/// full-screen window saves the frame it returns to.
pub(super) fn follow(window: &mut Window, cx: &mut Context<WorkspacesView>) {
    let pending: Rc<RefCell<Option<Task<()>>>> = Rc::default();
    cx.observe_window_bounds(window, move |_, window, cx| {
        let frame = saved(window.window_bounds().get_bounds());
        let delay = cx.background_executor().timer(SAVE_DELAY);
        *pending.borrow_mut() = Some(cx.spawn(async move |view, cx| {
            delay.await;
            let _ = view.update(cx, |view, cx| {
                let Some(mut state) = view.snapshot.ui_state.clone() else {
                    return;
                };
                if state.main_window_bounds == Some(frame) {
                    return;
                }
                state.main_window_bounds = Some(frame);
                if state.valid() {
                    view.request(Request::SaveUiState(state), cx);
                }
            });
        }));
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn display(x: f32, y: f32, width: f32, height: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(width), px(height)))
    }

    #[test]
    fn a_saved_frame_restores_only_while_a_display_shows_it() {
        let main = display(0.0, 0.0, 1512.0, 982.0);
        let left = display(-1920.0, 0.0, 1920.0, 1080.0);
        let frame = [-1500.0, 100.0, 1100.0, 720.0];
        assert_eq!(
            restorable(Some(frame), &[main, left]),
            Some(display(-1500.0, 100.0, 1100.0, 720.0))
        );
        // The left display was unplugged.
        assert_eq!(restorable(Some(frame), &[main]), None);
        // A sliver at the edge of a display is not enough.
        assert_eq!(
            restorable(Some([1500.0, 100.0, 800.0, 600.0]), &[main]),
            None
        );
        assert_eq!(restorable(None, &[main]), None);
        assert_eq!(
            saved(display(10.0, 20.0, 800.0, 600.0)),
            [10.0, 20.0, 800.0, 600.0]
        );
    }
}
