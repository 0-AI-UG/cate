//! What a drop of dragged files would do here (legacy `FileDropOverlay`):
//! the canvas, a dock and a terminal each say it while files are over them.

use super::WorkspaceCanvas;
use crate::native_ui::{design, files::FilesDrag};
use gpui_kit::{
    AnyElement, AnyWindowHandle, App, Bounds, Context, ExternalPaths, IntoElement, Pixels,
    StyleRefinement, Window, canvas, component::ActiveTheme, div, prelude::*,
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

/// Every terminal drawn last frame that takes files, in its native window.
pub(super) type TerminalDrops = Rc<RefCell<Vec<(AnyWindowHandle, Bounds<Pixels>)>>>;

impl WorkspaceCanvas {
    /// Forgets the terminals `window` drew, before it draws them again.
    pub(super) fn clear_terminal_drops(&self, window: &Window) {
        let handle = window.window_handle();
        self.dock_state
            .terminal_drops
            .borrow_mut()
            .retain(|(owner, _)| *owner != handle);
    }

    /// The canvas's hint.
    pub(super) fn canvas_drop_hint(&self, cx: &Context<Self>) -> AnyElement {
        self.files_drop_hint("Drop to open on canvas", Rc::default(), cx)
    }

    /// A dock's hint; `scene` is the canvas shown in it.
    pub(super) fn dock_drop_hint(
        &self,
        scene: Rc<Cell<Bounds<Pixels>>>,
        cx: &Context<Self>,
    ) -> AnyElement {
        self.files_drop_hint("Drop to open here", scene, cx)
    }

    /// A terminal in the host, and what `inner` covers, show their own.
    fn files_drop_hint(
        &self,
        label: &'static str,
        inner: Rc<Cell<Bounds<Pixels>>>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let drops = Rc::clone(&self.dock_state.terminal_drops);
        let own = move |window: &Window| {
            !inner.get().contains(&window.mouse_position()) && !over_terminal(&drops, window)
        };
        let own_rows = own.clone();
        hint(label, cx)
            .drag_over::<ExternalPaths>(move |style, _, window, _| shown(style, own(window)))
            .drag_over::<FilesDrag>(move |style, drag, window, _| {
                shown(style, !drag.files().0.is_empty() && own_rows(window))
            })
            .into_any_element()
    }

    /// A writable terminal's hint.
    pub(super) fn terminal_drop_hint(&self, cx: &Context<Self>) -> AnyElement {
        let drops = Rc::clone(&self.dock_state.terminal_drops);
        div()
            .absolute()
            .inset_0()
            .child(
                canvas(
                    move |bounds, window, _| {
                        drops.borrow_mut().push((window.window_handle(), bounds));
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .child(
                hint("Drop to paste path", cx)
                    .drag_over::<ExternalPaths>(|style, _, _, _| shown(style, true))
                    .drag_over::<FilesDrag>(|style, drag, _, _| {
                        shown(style, drag.paths().is_some())
                    }),
            )
            .into_any_element()
    }
}

fn over_terminal(drops: &TerminalDrops, window: &Window) -> bool {
    let (handle, pointer) = (window.window_handle(), window.mouse_position());
    drops
        .borrow()
        .iter()
        .any(|(owner, bounds)| *owner == handle && bounds.contains(&pointer))
}

fn shown(style: StyleRefinement, shown: bool) -> StyleRefinement {
    if shown { style.visible() } else { style }
}

fn hint(label: &'static str, cx: &App) -> gpui_kit::Div {
    let theme = cx.theme();
    div()
        .absolute()
        .inset_0()
        .invisible()
        .flex()
        .items_center()
        .justify_center()
        .border_2()
        .border_dashed()
        .border_color(theme.drag_border)
        .bg(theme.drop_target)
        .rounded(design::ui_px(6.0))
        .child(
            div()
                .px_2p5()
                .py_1()
                .rounded(design::ui_px(6.0))
                .bg(theme.primary)
                .text_color(theme.primary_foreground)
                .text_xs()
                .shadow_md()
                .child(label),
        )
}
