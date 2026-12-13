//! Finds the view a window shows. `gpui_kit::open_window` puts every view
//! inside a `Root`, so a window handle never downcasts to the view itself.

use super::WorkspacesView;
use gpui_kit::{AnyWindowHandle, App, Entity, Render, Window, base::Root};

/// The view of another window. `None` when it shows something else, or while
/// that window is being updated.
pub(super) fn view_in<V: Render>(window: AnyWindowHandle, cx: &App) -> Option<Entity<V>> {
    let root = window.downcast::<Root>()?.read(cx).ok()?;
    root.view().clone().downcast().ok()
}

/// Whether this window shows a `V`.
pub(super) fn shows<V: Render>(window: &Window, cx: &App) -> bool {
    let root = window.root::<Root>().flatten();
    root.is_some_and(|root| root.read(cx).view().clone().downcast::<V>().is_ok())
}

/// The active window of workspaces, else the frontmost, which speaks for
/// the app.
pub(super) fn active_main(cx: &App) -> Option<(AnyWindowHandle, Entity<WorkspacesView>)> {
    let stack = cx.window_stack().unwrap_or_default();
    (cx.active_window()
        .into_iter()
        .chain(stack)
        .chain(cx.windows()))
    .find_map(|window| Some((window, view_in::<WorkspacesView>(window, cx)?)))
}
