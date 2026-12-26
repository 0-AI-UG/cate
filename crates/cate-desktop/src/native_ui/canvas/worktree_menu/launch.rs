//! A row's buttons that start a panel in its checkout (legacy `SpawnButton`),
//! by a click or by dragging one onto the canvas.

use super::{
    super::{WorkspaceCanvas, toolbar::toolbar_spawns, tools::SpawnKind},
    MenuRow,
};
use crate::native_ui::{
    bind_button_action,
    design::{Glyph, Tipped},
};
use gpui_kit::{
    AnyElement, Context, MouseButton, MouseDownEvent,
    base::Disableable,
    component::{
        Icon, Sizable,
        button::{Button, ButtonVariants},
    },
    div,
    prelude::*,
};

/// The panels that work in a checkout.
pub(super) fn launch_kinds() -> impl Iterator<Item = SpawnKind> {
    toolbar_spawns().filter(|kind| kind.definition().in_worktree)
}

pub(super) fn launch_icon(kind: SpawnKind) -> &'static str {
    match kind {
        SpawnKind::Files => "icons/file-text.svg",
        SpawnKind::Terminal => "icons/square-terminal.svg",
        SpawnKind::Review => Glyph::GitCompare.path(),
        SpawnKind::Browser => "icons/globe.svg",
    }
}

pub(super) fn launch_label(row: &MenuRow, kind: SpawnKind) -> String {
    format!("New {} in {}", kind.definition().label, row.name)
}

impl WorkspaceCanvas {
    pub(super) fn launch_buttons(
        &self,
        index: usize,
        row: &MenuRow,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        launch_kinds()
            .map(|kind| self.launch_button(index, row, kind, cx))
            .collect()
    }

    fn launch_button(
        &self,
        index: usize,
        row: &MenuRow,
        kind: SpawnKind,
        cx: &Context<Self>,
    ) -> AnyElement {
        let label = kind.definition().label;
        let editable = match kind {
            SpawnKind::Review => self.review.layout_editable,
            _ => self.editable_epoch().is_some(),
        };
        let enabled = editable && !self.dock_state.worktree_menu.lifecycle.discarding;
        let (pressed, dragged) = (row.key.clone(), row.key.clone());
        let button = bind_button_action(
            Button::new(format!("canvas-worktree-launch-{label}-{index}"))
                .ghost()
                .xsmall()
                .icon(Icon::default().path(launch_icon(kind)))
                .tip(label)
                .accessibility_label(launch_label(row, kind))
                .disabled(!enabled),
            cx,
            move |view, window, cx| {
                cx.stop_propagation();
                if std::mem::take(&mut view.dock_state.suppress_spawn_click) {
                    return;
                }
                view.close_flyout(window, cx);
                view.in_checkout(Some(pressed.clone()), |view| view.spawn(kind, window, cx));
                cx.notify();
            },
        );
        div()
            .flex_none()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, event: &MouseDownEvent, _, cx| {
                    view.dock_state.suppress_spawn_click = false;
                    if enabled {
                        let spawn = (kind, Some(dragged.clone()));
                        view.begin_toolbar_drag(Some(spawn), event, cx);
                    }
                }),
            )
            .child(button)
            .into_any_element()
    }
}
