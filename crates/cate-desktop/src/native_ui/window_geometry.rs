//! The main window's frame across launches (legacy boot `geometry`): a moved
//! or resized main window saves its frame to the device's shell state after a
//! short pause, and the first main window of the next launch opens there,
//! kept whole on a connected display. Each further main window
//! cascades from the frontmost one (macOS convention).

use super::{Request, WorkspacesView, window_view::view_in};
use gpui_kit::{App, Bounds, Context, Pixels, Task, Window, point, px, size};
use std::{cell::RefCell, rc::Rc, time::Duration};
use tokio::sync::watch;

/// Legacy `BOUNDS_DEBOUNCE_MS`.
const SAVE_DELAY: Duration = Duration::from_millis(300);
/// How far each cascaded window steps down and right.
const CASCADE_STEP: f32 = 22.0;

/// The saved frame, kept whole on the display holding most of it, else on
/// the first display: moved inside it and shrunk to fit (legacy
/// `clampToScreens`), so a frame on an unplugged display comes back.
pub(super) fn restorable(
    saved: Option<[f32; 4]>,
    displays: &[Bounds<Pixels>],
) -> Option<Bounds<Pixels>> {
    let [x, y, width, height] = saved?;
    let bounds = Bounds::new(point(px(x), px(y)), size(px(width), px(height)));
    let overlap = |display: &Bounds<Pixels>| {
        let visible = bounds.intersect(display);
        f32::from(visible.size.width).max(0.0) * f32::from(visible.size.height).max(0.0)
    };
    let Some(display) = displays
        .iter()
        .fold(None, |best: Option<&Bounds<Pixels>>, display| match best {
            Some(best) if overlap(best) >= overlap(display) => Some(best),
            _ => Some(display),
        })
    else {
        return Some(bounds);
    };
    let size = size(
        bounds.size.width.min(display.size.width),
        bounds.size.height.min(display.size.height),
    );
    let corner = display.bottom_right() - point(size.width, size.height);
    let origin = point(
        bounds.origin.x.max(display.origin.x).min(corner.x),
        bounds.origin.y.max(display.origin.y).min(corner.y),
    );
    Some(Bounds::new(origin, size))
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

/// `front` stepped down and right. A step that would leave the display
/// showing `front` starts again at that display's top left corner.
pub(super) fn cascade(front: Bounds<Pixels>, displays: &[Bounds<Pixels>]) -> Bounds<Pixels> {
    let step = point(px(CASCADE_STEP), px(CASCADE_STEP));
    let next = Bounds::new(front.origin + step, front.size);
    let Some(display) = displays
        .iter()
        .find(|display| display.contains(&front.origin))
        .or_else(|| displays.first())
    else {
        return next;
    };
    if next.bottom_right().x <= display.bottom_right().x
        && next.bottom_right().y <= display.bottom_right().y
    {
        next
    } else {
        Bounds::new(display.origin + step, front.size)
    }
}

/// Where a further main window opens: cascaded from the frontmost main
/// window, or `None` (centered) when no main window shows.
pub(super) fn cascaded(cx: &mut App) -> Option<Bounds<Pixels>> {
    let front = cx
        .window_stack()?
        .into_iter()
        .filter(|handle| view_in::<WorkspacesView>(*handle, cx).is_some())
        .collect::<Vec<_>>()
        .into_iter()
        .find_map(|handle| handle.update(cx, |_, window, _| window.bounds()).ok())?;
    let displays: Vec<_> = cx
        .displays()
        .iter()
        .map(|display| display.bounds())
        .collect();
    Some(cascade(front, &displays))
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
/// full-screen window saves the frame it returns to. `shown` follows it at
/// once, for an app that starts again.
pub(super) fn follow(
    shown: watch::Sender<Option<[f32; 4]>>,
    window: &mut Window,
    cx: &mut Context<WorkspacesView>,
) {
    shown.send_replace(Some(saved(window.window_bounds().get_bounds())));
    let pending: Rc<RefCell<Option<Task<()>>>> = Rc::default();
    cx.observe_window_bounds(window, move |_, window, cx| {
        let frame = saved(window.window_bounds().get_bounds());
        shown.send_replace(Some(frame));
        let delay = cx.background_executor().timer(SAVE_DELAY);
        *pending.borrow_mut() = Some(cx.spawn(async move |view, cx| {
            delay.await;
            let _ = view.update(cx, |view, cx| {
                super::crash_recovery::update(cx);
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
    fn a_saved_frame_restores_where_a_display_shows_it_else_on_the_first() {
        let main = display(0.0, 0.0, 1512.0, 982.0);
        let left = display(-1920.0, 0.0, 1920.0, 1080.0);
        let frame = [-1500.0, 100.0, 1100.0, 720.0];
        assert_eq!(
            restorable(Some(frame), &[main, left]),
            Some(display(-1500.0, 100.0, 1100.0, 720.0))
        );
        // The left display was unplugged: the frame comes back on the main one.
        assert_eq!(
            restorable(Some(frame), &[main]),
            Some(display(0.0, 100.0, 1100.0, 720.0))
        );
        // A sliver at the edge of a display moves fully onto it.
        assert_eq!(
            restorable(Some([1500.0, 100.0, 800.0, 600.0]), &[main]),
            Some(display(712.0, 100.0, 800.0, 600.0))
        );
        assert_eq!(restorable(None, &[main]), None);
    }

    #[test]
    fn a_saved_frame_spanning_displays_is_clamped_to_its_largest_intersection() {
        let displays = [
            display(0.0, 0.0, 1440.0, 900.0),
            display(1440.0, 0.0, 1920.0, 1080.0),
        ];
        assert_eq!(
            restorable(Some([1300.0, 50.0, 800.0, 600.0]), &displays),
            Some(display(1440.0, 50.0, 800.0, 600.0)),
            "the frame should fit within the display that contains most of it"
        );
    }

    #[test]
    fn an_offscreen_oversized_saved_frame_is_restored_with_clamped_dimensions() {
        let displays = [
            display(0.0, 0.0, 1440.0, 900.0),
            display(1440.0, 0.0, 1920.0, 1080.0),
        ];
        assert_eq!(
            restorable(Some([-5000.0, -40.0, 3000.0, 600.0]), &displays),
            Some(display(0.0, 0.0, 1440.0, 600.0)),
            "the restored frame should move onto a display and shrink to fit it"
        );
    }

    #[test]
    fn a_further_window_cascades_from_the_frontmost_and_wraps_on_its_display() {
        let main = display(0.0, 0.0, 1512.0, 982.0);
        let left = display(-1920.0, 0.0, 1920.0, 1080.0);
        let displays = [main, left];
        assert_eq!(
            cascade(display(100.0, 50.0, 1100.0, 720.0), &displays),
            display(122.0, 72.0, 1100.0, 720.0)
        );
        // The frontmost window is on the left display: the cascade stays there.
        assert_eq!(
            cascade(display(-1500.0, 100.0, 1100.0, 720.0), &displays),
            display(-1478.0, 122.0, 1100.0, 720.0)
        );
        // A step past the bottom edge starts again at the top left.
        assert_eq!(
            cascade(display(300.0, 250.0, 1100.0, 720.0), &displays),
            display(22.0, 22.0, 1100.0, 720.0)
        );
        assert_eq!(
            saved(display(10.0, 20.0, 800.0, 600.0)),
            [10.0, 20.0, 800.0, 600.0]
        );
    }
}
